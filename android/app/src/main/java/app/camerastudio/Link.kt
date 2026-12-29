package app.camerastudio

import android.util.Base64
import org.json.JSONObject
import java.io.DataInputStream
import java.io.DataOutputStream
import java.net.InetSocketAddress
import java.security.MessageDigest
import java.security.cert.CertificateException
import java.security.cert.X509Certificate
import java.util.concurrent.LinkedBlockingQueue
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

private class Packet(val kind: Int, val body: ByteArray)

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
    private val queue = LinkedBlockingQueue<Packet>()
    @Volatile private var closed = false
    @Volatile private var socket: SSLSocket? = null
    @Volatile var connected = false
        private set
    /** Set after video was dropped: the decoder needs a key frame to recover. */
    @Volatile var needsKeyFrame = false
    /** Per stream: pictures were dropped, so send nothing until the next key frame. */
    private val waiting = BooleanArray(2)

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
                out.writeInt(p.body.size)
                out.write(p.body)
            }
            val hello = JSONObject().put("token", pairing.token).put("name", deviceName)
            queue.clear()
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
                        if (json.has("welcome")) {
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
            while (!closed && reader.isAlive) {
                val p = queue.poll(2, TimeUnit.SECONDS)
                write(p ?: Packet(1, "{}".toByteArray()))
                if (queue.isEmpty()) out.flush()
            }
        }
    }

    fun set(key: String, value: Any) = send(1, JSONObject().put("set", JSONObject().put(key, value)).toString().toByteArray())

    fun video(stream: Int, hevc: Boolean, rotation: Int, mirrored: Boolean, keyFrame: Boolean, data: ByteArray) {
        if (!connected) return
        // A slow network must not build up delay: drop until the next key frame.
        // Keep only a few pictures waiting.
        if (queue.count { it.kind == 2 } > 10) {
            queue.removeIf { it.kind == 2 }
            waiting.fill(true)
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
        send(2, body)
    }

    fun audio(pcm: ByteArray) {
        if (queue.size < 200) send(3, pcm)
    }

    private fun send(kind: Int, body: ByteArray) {
        if (connected) queue.offer(Packet(kind, body))
    }

    fun close() {
        closed = true
        runCatching { socket?.close() }
        worker.interrupt()
    }
}
