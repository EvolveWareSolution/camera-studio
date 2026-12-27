package app.camerastudio

import android.media.MediaCodec
import android.media.MediaCodecInfo.CodecCapabilities
import android.media.MediaFormat
import android.os.Bundle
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
    private val rotation: () -> Int,
) {
    private val codec: MediaCodec
    val surface: Surface
    @Volatile private var running = true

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
                height >= 2160 -> 160_000_000
                height >= 1080 -> 60_000_000
                else -> 40_000_000
            }
            format.setInteger(MediaFormat.KEY_BIT_RATE, video.bitrateRange.clamp(bitrate))
            codec.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
            surface = codec.createInputSurface()
            codec.start()
        } catch (e: Exception) {
            // Free the hardware encoder, or the next attempt finds none left.
            codec.release()
            throw e
        }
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
                link.video(stream, hevc, rotation(), key, data)
            }
        } catch (e: Exception) {
            // An encoder error must not take the whole app down.
            android.util.Log.e("CameraStudio", "encoder $stream", e)
        }
    }

    fun release() {
        running = false
        drain.join(2000)
        runCatching { codec.stop() }
        codec.release()
        surface.release()
    }
}
