package app.camerastudio

import android.media.MediaCodec
import android.media.MediaCodecInfo.CodecCapabilities
import android.media.MediaFormat
import android.os.Bundle
import android.os.SystemClock
import android.view.Surface
import kotlin.concurrent.thread

/** Surface-input H.264 / HEVC encoder producing Annex-B access units for one stream. */
class VideoEncoder(
    private val link: Link,
    private val stream: Int,
    val width: Int,
    val height: Int,
    fps: Int,
    private val hevc: Boolean,
    /** Set for the main camera: flip on the phone, mirroring when this says so. */
    mirror: (() -> Boolean)? = null,
    private val rotation: () -> Int,
) {
    private val codec: MediaCodec
    /** What the camera or screen draws into. */
    val surface: Surface
    private val encoderSurface: Surface
    private val flipper: FrameFlipper?
    @Volatile private var mirrored = false
    @Volatile private var running = true
    private val rate: AdaptiveBitrate

    init {
        val mime = if (hevc) MediaFormat.MIMETYPE_VIDEO_HEVC else MediaFormat.MIMETYPE_VIDEO_AVC
        val format = MediaFormat.createVideoFormat(mime, width, height).apply {
            setInteger(MediaFormat.KEY_COLOR_FORMAT, CodecCapabilities.COLOR_FormatSurface)
            setInteger(MediaFormat.KEY_FRAME_RATE, fps)
            setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 1)
            setInteger(MediaFormat.KEY_LATENCY, 1)
            // Real-time encoding, no frame reordering.
            setInteger(MediaFormat.KEY_PRIORITY, 0)
            setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0)
            // A static screen still has to produce frames.
            setLong(MediaFormat.KEY_REPEAT_PREVIOUS_FRAME_AFTER, 100_000)
        }
        codec = MediaCodec.createEncoderByType(mime)
        try {
            val video = codec.codecInfo.getCapabilitiesForType(mime).videoCapabilities
            require(video.areSizeAndRateSupported(width, height, fps.toDouble())) { "${width}x$height at $fps fps is not supported" }
            // The main camera gets a fixed rate per resolution; extra streams stay small.
            val bitrate = when {
                stream != 0 -> width * height * fps / 6
                height >= 2160 -> 60_000_000
                height >= 1080 -> if (fps > 30) 30_000_000 else 20_000_000
                else -> 12_000_000
            }
            val best = video.bitrateRange.clamp(bitrate)
            rate = AdaptiveBitrate(best, maxOf(best / 4, video.bitrateRange.lower), link.drops)
            format.setInteger(MediaFormat.KEY_BIT_RATE, best)
            // Ask the encoder to run at full clock speed, so each picture leaves sooner.
            format.setInteger(MediaFormat.KEY_OPERATING_RATE, Short.MAX_VALUE.toInt())
            try {
                codec.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
            } catch (e: Exception) {
                // Some encoders refuse it; they work at their own pace.
                android.util.Log.w("CameraStudio", "no operating rate", e)
                codec.reset()
                format.removeKey(MediaFormat.KEY_OPERATING_RATE)
                codec.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
            }
            encoderSurface = codec.createInputSurface()
            codec.start()
        } catch (e: Exception) {
            // Free the hardware encoder, or the next attempt finds none left.
            codec.release()
            throw e
        }
        // Without OpenGL the camera feeds the encoder directly and the computer does the work.
        flipper = mirror?.let { wanted ->
            runCatching {
                FrameFlipper(encoderSurface, width, height) {
                    val turn = rotation()
                    val mirrorNow = wanted()
                    mirrored = mirrorNow
                    // Mirroring the upright picture flips the sensor's other axis when held in portrait.
                    val upsideDown = turn == 180
                    (upsideDown != (mirrorNow && turn % 180 == 0)) to (upsideDown != (mirrorNow && turn % 180 != 0))
                }
            }.onFailure { android.util.Log.e("CameraStudio", "flipper", it) }.getOrNull()
        }
        surface = flipper?.input ?: encoderSurface
    }

    private val drain = thread(name = "encoder-$stream") {
        val info = MediaCodec.BufferInfo()
        var header = ByteArray(0)
        try {
            while (running) {
                if (link.needsKeyFrame) {
                    link.needsKeyFrame = false
                    codec.setParameters(Bundle().apply { putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0) })
                }
                rate.update(link.drops, SystemClock.elapsedRealtime())?.let {
                    codec.setParameters(Bundle().apply { putInt(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, it) })
                }
                val index = codec.dequeueOutputBuffer(info, 20_000)
                if (index < 0) continue
                val buffer = codec.getOutputBuffer(index)!!
                buffer.position(info.offset)
                buffer.limit(info.offset + info.size)
                var data = ByteArray(info.size).also { buffer.get(it) }
                codec.releaseOutputBuffer(index, false)
                if (info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG != 0) {
                    header = data
                    continue
                }
                val key = info.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME != 0
                if (key) data = header + data
                val turn = rotation()
                // A half turn is already done by the flipper.
                link.video(stream, hevc, if (flipper != null && turn == 180) 0 else turn, mirrored, key, capturedAt(info.presentationTimeUs), data)
            }
        } catch (e: Exception) {
            // An encoder error must not take the whole app down.
            android.util.Log.e("CameraStudio", "encoder $stream", e)
        }
    }

    /**
     * When the picture stamped [pts] was taken, on the System.nanoTime clock, or -1.
     * Cameras stamp with either that clock or the one that also counts time asleep.
     */
    private fun capturedAt(pts: Long): Long {
        val age = Stages.age(pts)
        if (age < 0) return -1
        if (stream == 0) Stages.add(Stages.ENCODED, age)
        return System.nanoTime() / 1000 - age
    }

    fun release() {
        running = false
        drain.join(2000)
        flipper?.release()
        runCatching { codec.stop() }
        codec.release()
        encoderSurface.release()
    }
}

/**
 * Lowers the bitrate quickly when the link cannot keep up and raises it slowly
 * after a quiet spell, between [lowest] and [highest] bits per second.
 */
private class AdaptiveBitrate(private val highest: Int, private val lowest: Int, private var seen: Int) {
    private var current = highest
    private var changedAt = 0L

    /** The new bitrate, or null when it stays as it is. */
    fun update(drops: Int, now: Long): Int? {
        val next = when {
            // One cut a second at most: a single stall drops several times.
            drops != seen && now - changedAt >= 1000 -> (current * 0.75).toInt()
            drops == seen && now - changedAt >= 5000 -> (current * 1.1).toInt()
            else -> return null
        }.coerceIn(lowest, highest)
        seen = drops
        // Drops at the lowest rate also restart the quiet spell.
        changedAt = now
        if (next == current) return null
        current = next
        return next
    }
}
