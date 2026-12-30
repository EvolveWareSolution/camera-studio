package app.camerastudio

import android.annotation.SuppressLint
import android.content.Context
import android.media.AudioDeviceInfo
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioRecord
import android.media.AudioTimestamp
import android.media.MediaRecorder
import kotlin.concurrent.thread

/** 48 kHz mono PCM from the built-in, USB or Bluetooth microphone. */
class Microphone(context: Context, private val link: Link) {
    private val audio = context.getSystemService(AudioManager::class.java)
    @Volatile var muted = false
    private var running: Thread? = null
    private var source = ""

    @SuppressLint("MissingPermission")
    fun start(kind: String) {
        if (kind == source && running != null) return
        stop()
        source = kind
        val types = when (kind) {
            "USB" -> listOf(AudioDeviceInfo.TYPE_USB_DEVICE, AudioDeviceInfo.TYPE_USB_HEADSET)
            "Bluetooth" -> listOf(AudioDeviceInfo.TYPE_BLUETOOTH_SCO, 26 /* TYPE_BLE_HEADSET */)
            else -> listOf(AudioDeviceInfo.TYPE_BUILTIN_MIC)
        }
        // Bluetooth microphones only deliver audio once routed as the communication device.
        if (kind == "Bluetooth" && android.os.Build.VERSION.SDK_INT >= 31) {
            audio.availableCommunicationDevices.firstOrNull { it.type in types }?.let { audio.setCommunicationDevice(it) }
        }
        val min = AudioRecord.getMinBufferSize(48_000, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT)
        val record = try {
            AudioRecord(MediaRecorder.AudioSource.CAMCORDER, 48_000, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT, maxOf(min, 9600))
        } catch (e: Exception) {
            return
        }
        if (record.state != AudioRecord.STATE_INITIALIZED) return record.release()
        audio.getDevices(AudioManager.GET_DEVICES_INPUTS).firstOrNull { it.type in types }?.let { record.preferredDevice = it }
        record.startRecording()
        running = thread(name = "mic") {
            val chunk = ByteArray(1920) // 20 ms
            val stamp = AudioTimestamp()
            var frames = 0L // samples read so far
            while (!Thread.currentThread().isInterrupted) {
                val n = record.read(chunk, 0, chunk.size)
                if (n <= 0) break
                // When the first sample of this chunk reached the microphone.
                val captured = if (record.getTimestamp(stamp, AudioTimestamp.TIMEBASE_MONOTONIC) == AudioRecord.SUCCESS) {
                    stamp.nanoTime / 1000 - (stamp.framePosition - frames) * 1_000_000 / 48_000
                } else {
                    System.nanoTime() / 1000 - (n / 2) * 1_000_000L / 48_000
                }
                frames += n / 2
                link.audio(if (muted) ByteArray(n) else chunk.copyOf(n), captured)
            }
            record.stop()
            record.release()
        }
    }

    fun stop() {
        running?.interrupt()
        running?.join(500)
        running = null
        if (source == "Bluetooth" && android.os.Build.VERSION.SDK_INT >= 31) audio.clearCommunicationDevice()
    }
}
