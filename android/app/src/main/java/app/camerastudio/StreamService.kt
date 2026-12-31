package app.camerastudio

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.Service
import android.content.Intent
import android.content.pm.ServiceInfo
import android.hardware.display.DisplayManager
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.view.OrientationEventListener
import android.view.Surface
import org.json.JSONObject

/** Keeps the camera, microphone and connection alive while the screen is off. */
class StreamService : Service() {
    private val main = Handler(Looper.getMainLooper())
    private var link: Link? = null
    private var camera: CameraStreamer? = null
    private var second: CameraStreamer? = null
    private var mic: Microphone? = null
    private var encoder: VideoEncoder? = null
    private var secondEncoder: VideoEncoder? = null
    private var screenEncoder: VideoEncoder? = null
    private var projection: MediaProjection? = null
    private var deviceRotation = 0
    private lateinit var orientation: OrientationEventListener

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        instance = this
        orientation = object : OrientationEventListener(this) {
            override fun onOrientationChanged(degrees: Int) {
                if (degrees != ORIENTATION_UNKNOWN) deviceRotation = (degrees + 45) / 90 * 90 % 360
            }
        }
        orientation.enable()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        foreground(projecting = projection != null)
        val pairing = intent?.getStringExtra("pair")?.let(Pairing.Companion::parse)
        if (pairing != null) connect(pairing)
        return START_NOT_STICKY
    }

    private fun foreground(projecting: Boolean) {
        val manager = getSystemService(NotificationManager::class.java)
        manager.createNotificationChannel(NotificationChannel("stream", "Camera Studio", NotificationManager.IMPORTANCE_LOW))
        val notification = Notification.Builder(this, "stream")
            .setSmallIcon(android.R.drawable.ic_menu_camera)
            .setContentTitle("Camera Studio is using the camera")
            .build()
        var type = ServiceInfo.FOREGROUND_SERVICE_TYPE_CAMERA
        if (checkSelfPermission(android.Manifest.permission.RECORD_AUDIO) == android.content.pm.PackageManager.PERMISSION_GRANTED) {
            type = type or ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE
        }
        if (projecting) type = type or ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION
        startForeground(1, notification, type)
    }

    private fun connect(pairing: Pairing) {
        disconnect()
        camera = CameraStreamer(this).apply { timed = true }
        val l = Link(
            pairing, "${Build.MANUFACTURER} ${Build.MODEL}",
            onConnected = { up -> main.post { Session.connected = up; if (up) apply() } },
            onMessage = { m -> main.post { m.optJSONObject("state")?.let { received(it) } } },
        )
        link = l
        mic = Microphone(this, l)
        Session.wanted = true
        Session.values["connection"] = if (pairing.host == "127.0.0.1") "USB" else "Wi-Fi"
        apply()
    }

    private fun received(state: JSONObject) {
        for (key in state.keys()) Session.values[key] = state.get(key)
        apply()
    }

    /** Bring camera, encoders and microphone in line with the current settings. */
    fun apply() {
        val l = link ?: return
        val cam = camera ?: return
        val (w, h) = when (Session.text("video.resolution").substringBefore(' ')) {
            "1080p" -> 1920 to 1080
            "4K" -> 3840 to 2160
            else -> 1280 to 720
        }
        val fps = Session.text("video.fps").substringBefore(' ').toIntOrNull() ?: 30
        val hevc = Session.text("video.codec") == "HEVC"
        val config = "$w $h $fps $hevc"
        if (config != encoderConfig || encoder == null) {
            encoderConfig = config
            cam.setTargets(emptyList())
            encoder?.release()
            encoder = openEncoder(l, cam, w, h, fps, hevc)
        }
        val settings = CameraSettings(
            lens = Session.text("image.lens").ifEmpty { "Main 1×" },
            zoom = Session.number("image.zoom", 1f),
            autoFocus = Session.flag("image.autoFocus", true),
            focus = Session.number("image.focus", 0.5f),
            exposure = Session.number("image.exposure", 0f),
            torch = Session.flag("phone.light"),
            stabilization = Session.flag("phone.stabilization", false),
            fps = fps,
        )
        cam.update(settings)
        val targets = listOfNotNull(encoder?.surface, Session.preview)
        if (targets != currentTargets) {
            currentTargets = targets
            cam.setTargets(targets)
        }
        applySecond(l, cam, settings, hevc)
        mic?.muted = Session.flag("muted")
        mic?.start(Session.text("phone.mic").ifEmpty { "Phone" })
    }

    /** The requested format, or the closest smaller one this phone can encode. */
    private fun openEncoder(l: Link, cam: CameraStreamer, w: Int, h: Int, fps: Int, hevc: Boolean): VideoEncoder? {
        val choices = listOf(Triple(w, h, fps), Triple(w, h, 30), Triple(1920, 1080, 30), Triple(1280, 720, 30))
        for ((width, height, rate) in choices.filter { it.first <= w }.distinct()) {
            try {
                // A quarter turn set on the computer comes after mirroring there, so leave both to it.
                val mirror = { Session.flag("image.mirror") && Session.number("image.rotate", 0f).toInt() % 180 == 0 }
                return VideoEncoder(l, 0, width, height, rate, hevc, mirror) { rotation(cam, Session.text("image.lens") == "Front") }
            } catch (e: Exception) {
                android.util.Log.e("CameraStudio", "encoder ${width}x$height $rate fps", e)
            }
        }
        return null
    }

    private var encoderConfig = ""
    private var currentTargets: List<Surface> = emptyList()

    /** The second stream is the screen if shared, otherwise the front camera if asked for. */
    private fun applySecond(l: Link, cam: CameraStreamer, settings: CameraSettings, hevc: Boolean) {
        val dual = Session.flag("phone.dual") && projection == null && !settings.front && cam.supportsDual()
        if (dual && second == null) {
            val extra = CameraStreamer(this)
            val enc = runCatching { VideoEncoder(l, 1, 1280, 720, 30, hevc) { rotation(extra, true) } }.getOrElse {
                // No encoder left for a second picture, common while the first one runs at 4K.
                extra.release()
                return
            }
            extra.update(CameraSettings(lens = "Front"))
            extra.setTargets(listOf(enc.surface))
            second = extra
            secondEncoder = enc
        } else if (!dual && second != null) {
            second?.release()
            second = null
            secondEncoder?.release()
            secondEncoder = null
        }
        if (!Session.flag("phone.screen") && projection != null) stopScreen()
    }

    private fun rotation(cam: CameraStreamer, front: Boolean) =
        (cam.sensorOrientation + (if (front) -deviceRotation else deviceRotation) + 360) % 360

    fun startScreen(code: Int, data: Intent) {
        val l = link ?: return
        second?.release()
        second = null
        secondEncoder?.release()
        secondEncoder = null
        foreground(projecting = true)
        val p = getSystemService(MediaProjectionManager::class.java).getMediaProjection(code, data) ?: return
        p.registerCallback(object : MediaProjection.Callback() {
            override fun onStop() = setSetting("phone.screen", false)
        }, main)
        val metrics = resources.displayMetrics
        val height = 1280
        val width = (height * metrics.widthPixels / metrics.heightPixels) / 16 * 16
        val enc = VideoEncoder(l, 1, width, height, 30, false) { 0 }
        p.createVirtualDisplay("screen", width, height, metrics.densityDpi, DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR, enc.surface, null, null)
        projection = p
        screenEncoder = enc
        setSetting("phone.screen", true)
    }

    private fun stopScreen() {
        val p = projection ?: return
        projection = null
        p.stop()
        screenEncoder?.release()
        screenEncoder = null
        foreground(projecting = false)
    }

    /** A change made on the phone: apply it here and tell the computer. */
    fun setSetting(key: String, value: Any) {
        Session.values[key] = value
        link?.set(key, value)
        apply()
    }

    fun disconnect() {
        stopScreen()
        link?.close()
        link = null
        mic?.stop()
        mic = null
        camera?.release()
        camera = null
        second?.release()
        second = null
        encoder?.release()
        encoder = null
        secondEncoder?.release()
        secondEncoder = null
        currentTargets = emptyList()
        Session.wanted = false
        Session.connected = false
    }

    override fun onDestroy() {
        disconnect()
        orientation.disable()
        instance = null
        super.onDestroy()
    }

    companion object {
        var instance: StreamService? = null
            private set
    }
}
