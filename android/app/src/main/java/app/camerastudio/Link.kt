package app.camerastudio

import android.os.SystemClock
import android.util.Base64
import org.json.JSONObject
import java.io.DataInputStream
import java.io.DataOutputStream
import java.net.InetSocketAddress
import java.security.MessageDigest
import java.security.cert.CertificateException
import java.security.cert.X509Certificate
import java.nio.ByteBuffer
import java.util.concurrent.LinkedBlockingDeque
import java.util.concurrent.TimeUnit
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLSocket
import javax.net.ssl.X509TrustManager
import kotlin.concurrent.thread

/** What the pairing QR code carries. */
data class Pairing(val host: String, val port: Int, val token: String, val fingerprint: String) {
    companion object {
        fun parse(url: String): Pairing? {
            if (!url.startsWith("camerastudio://pair?")) return null
            val q = url.substringAfter('?').split('&').associate { it.substringBefore('=') to it.substringAfter('=', "") }
            return Pairing(
                q["h"]?.ifEmpty { null } ?: return null,
                q["p"]?.toIntOrNull() ?: return null,
                q["t"]?.ifEmpty { null } ?: return null,
                q["f"]?.ifEmpty { null } ?: return null,
            )
        }
    }
}

/** [capturedUs] is the picture's capture time on the System.nanoTime clock, or -1. */
private class Packet(val kind: Int, val body: ByteArray, val capturedUs: Long = -1) {
    val queuedUs = System.nanoTime() / 1000
}

/**
 * Where the main picture's time goes on the phone. Averages of the age at which the
 * camera delivered it and the encoder finished it, and of its wait to be sent.
 */
object Stages {
    const val CAMERA = 0
    const val ENCODED = 1
    const val QUEUE = 2
    private val sum = LongArray(3)
    private val count = IntArray(3)

    @Synchronized fun add(stage: Int, us: Long) {
        sum[stage] += us
        count[stage]++
    }

    /** The averages in microseconds since the last call, or null without a full set. */
    @Synchronized fun take(): JSONObject? {
        val result = if (count.all { it > 0 }) {
            JSONObject().put("camera", sum[CAMERA] / count[CAMERA]).put("encoded", sum[ENCODED] / count[ENCODED]).put("queue", sum[QUEUE] / count[QUEUE])
        } else {
            null
        }
        sum.fill(0)
        count.fill(0)
        return result
    }

    /** How old a picture stamped [pts] is, on whichever of the two clocks fits, or -1. */
    fun age(pts: Long): Long = listOf(System.nanoTime() / 1000 - pts, SystemClock.elapsedRealtimeNanos() / 1000 - pts)
        .filter { it in 0L..2_000_000L }
        .minOrNull() ?: -1
}

/**
 * TLS connection to the desktop app. The server's certificate is self-signed, so it is
 * accepted only if its SHA-256 matches the fingerprint from the pairing code.
 * Reconnects until [close] is called.
 */
class Link(
    private val pairing: Pairing,
    private val deviceName: String,
    private val onConnected: (Boolean) -> Unit,
    private val onMessage: (JSONObject) -> Unit,
) {
    private val queue = LinkedBlockingDeque<Packet>()
    /** The computer understands capture times in video packets. */
    @Volatile private var timing = false
    /** The computer also understands capture times on audio. */
    @Volatile private var timedAudio = false
    @Volatile private var closed = false
    @Volatile private var socket: SSLSocket? = null
    @Volatile var connected = false
        private set
    /** Set after video was dropped: the decoder needs a key frame to recover. */
    @Volatile var needsKeyFrame = false
    /** Per stream: pictures were dropped, so send nothing until the next key frame. */
    private val waiting = BooleanArray(2)
    /** How many times waiting video had to be thrown away: the link is too slow. */
    @Volatile var drops = 0
        private set

    private val trust = object : X509TrustManager {
        override fun checkClientTrusted(chain: Array<X509Certificate>, authType: String) = throw CertificateException()
        override fun getAcceptedIssuers() = arrayOf<X509Certificate>()
        override fun checkServerTrusted(chain: Array<X509Certificate>, authType: String) {
            val hash = MessageDigest.getInstance("SHA-256").digest(chain[0].encoded)
            val got = Base64.encodeToString(hash, Base64.URL_SAFE or Base64.NO_PADDING or Base64.NO_WRAP)
            if (got != pairing.fingerprint) throw CertificateException("certificate does not match the pairing code")
        }
    }

    private val worker = thread(name = "link") {
        while (!closed) {
            try {
                session()
            } catch (e: Exception) {
                android.util.Log.w("CameraStudio", "link: $e")
            }
            connected = false
            onConnected(false)
            if (!closed) Thread.sleep(1500)
        }
    }

    private fun session() {
        val context = SSLContext.getInstance("TLS").apply { init(null, arrayOf(trust), null) }
        val s = context.socketFactory.createSocket() as SSLSocket
        socket = s
        s.use {
            s.connect(InetSocketAddress(pairing.host, pairing.port), 4000)
            s.tcpNoDelay = true
            s.startHandshake()
            val out = DataOutputStream(s.outputStream.buffered(64 * 1024))
            val input = DataInputStream(s.inputStream.buffered())
            fun write(p: Packet) {
                out.writeByte(p.kind)
                if (p.kind != 2 || !timing || p.capturedUs < 0) {
                    out.writeInt(p.body.size)
                    out.write(p.body)
                    return
                }
                // Stream and flags, then the capture time and how long the picture stayed here.
                out.writeInt(p.body.size + 12)
                out.writeByte(p.body[0].toInt())
                out.writeByte(p.body[1].toInt() or 16)
                out.writeLong(p.capturedUs)
                val now = System.nanoTime() / 1000
                out.writeInt((now - p.capturedUs).coerceIn(0, 60_000_000).toInt())
                if (p.body[0].toInt() == 0) Stages.add(Stages.QUEUE, now - p.queuedUs)
                out.write(p.body, 2, p.body.size - 2)
            }
            val hello = JSONObject().put("token", pairing.token).put("name", deviceName)
            queue.clear()
            timing = false
            timedAudio = false
            write(Packet(1, JSONObject().put("hello", hello).toString().toByteArray()))
            out.flush()
            val reader = thread(name = "link-read") {
                try {
                    while (true) {
                        val kind = input.readUnsignedByte()
                        val size = input.readInt()
                        require(size in 0..1_000_000)
                        val body = ByteArray(size).also { input.readFully(it) }
                        if (kind != 1) continue
                        val json = JSONObject(String(body))
                        if (json.has("ping")) {
                            // Ahead of any waiting video, so the round trip stays short.
                            val pong = JSONObject().put("pong", json.getLong("ping")).put("t", System.nanoTime() / 1000)
                            queue.offerFirst(Packet(1, pong.toString().toByteArray()))
                            continue
                        }
                        if (json.has("welcome")) {
                            timing = json.optBoolean("timing")
                            timedAudio = json.optBoolean("timedAudio")
                            connected = true
                            needsKeyFrame = true
                            onConnected(true)
                        }
                        onMessage(json)
                    }
                } catch (_: Exception) {
                    runCatching { s.close() }
                }
            }
            var reportedAt = 0L
            while (!closed && reader.isAlive) {
                if (timing && SystemClock.elapsedRealtime() - reportedAt >= 1000) {
                    reportedAt = SystemClock.elapsedRealtime()
                    Stages.take()?.let { write(Packet(1, JSONObject().put("stages", it).toString().toByteArray())) }
                }
                val p = queue.poll(2, TimeUnit.SECONDS)
                write(p ?: Packet(1, "{}".toByteArray()))
                if (queue.isEmpty()) out.flush()
            }
        }
    }

    fun set(key: String, value: Any) = send(1, JSONObject().put("set", JSONObject().put(key, value)).toString().toByteArray())

    fun video(stream: Int, hevc: Boolean, rotation: Int, mirrored: Boolean, keyFrame: Boolean, capturedUs: Long, data: ByteArray) {
        if (!connected) return
        // A slow network must not build up delay: drop until the next key frame.
        // Keep only a few pictures waiting.
        if (queue.count { it.kind == 2 } > 10) {
            queue.removeIf { it.kind == 2 }
            waiting.fill(true)
            drops++
            needsKeyFrame = true
        }
        // The pictures in between build on the dropped ones and would look broken.
        if (waiting[stream]) {
            if (!keyFrame) return
            waiting[stream] = false
        }
        val flags = (if (hevc) 1 else 0) or ((rotation / 90 and 3) shl 1) or (if (mirrored) 8 else 0)
        val body = ByteArray(data.size + 2)
        body[0] = stream.toByte()
        body[1] = flags.toByte()
        data.copyInto(body, 2)
        send(2, body, capturedUs)
    }

    /** [capturedUs] is when the first sample was recorded, on the System.nanoTime clock. */
    fun audio(pcm: ByteArray, capturedUs: Long) {
        if (queue.size >= 200) return
        if (!timedAudio) return send(3, pcm)
        send(4, ByteBuffer.allocate(8 + pcm.size).putLong(capturedUs).put(pcm).array())
    }

    private fun send(kind: Int, body: ByteArray, capturedUs: Long = -1) {
        if (connected) queue.offer(Packet(kind, body, capturedUs))
    }

    fun close() {
        closed = true
        runCatching { socket?.close() }
        worker.interrupt()
    }
}
