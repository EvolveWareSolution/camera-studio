package app.camerastudio

import android.annotation.SuppressLint
import android.content.Context
import android.hardware.camera2.CameraCaptureSession
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CaptureRequest
import android.hardware.camera2.CaptureResult
import android.hardware.camera2.TotalCaptureResult
import android.hardware.camera2.params.OutputConfiguration
import android.hardware.camera2.params.SessionConfiguration
import android.os.Handler
import android.os.HandlerThread
import android.util.Range
import android.view.Surface

data class CameraSettings(
    val lens: String = "Main 1×",
    val zoom: Float = 1f,
    val autoFocus: Boolean = true,
    val focus: Float = 0.5f,
    val exposure: Float = 0f,
    val torch: Boolean = false,
    val stabilization: Boolean = false,
    val fps: Int = 30,
) {
    val front get() = lens == "Front"
}

/** One open camera feeding the encoder and, optionally, the on-screen preview. */
class CameraStreamer(context: Context) {
    /** Set for the camera whose delay is reported. */
    var timed = false

    private val arrivals = object : CameraCaptureSession.CaptureCallback() {
        override fun onCaptureCompleted(session: CameraCaptureSession, request: CaptureRequest, result: TotalCaptureResult) {
            if (!timed) return
            val taken = result.get(CaptureResult.SENSOR_TIMESTAMP) ?: return
            val age = Stages.age(taken / 1000)
            if (age >= 0) Stages.add(Stages.CAMERA, age)
        }
    }
    private val manager = context.getSystemService(CameraManager::class.java)
    private val thread = HandlerThread("camera").apply { start() }
    private val handler = Handler(thread.looper)
    private var device: CameraDevice? = null
    private var session: CameraCaptureSession? = null
    private var openId: String? = null
    private var targets: List<Surface> = emptyList()
    private var settings = CameraSettings()

    var sensorOrientation = 90
        private set

    fun cameraId(front: Boolean): String? {
        val facing = if (front) CameraCharacteristics.LENS_FACING_FRONT else CameraCharacteristics.LENS_FACING_BACK
        return manager.cameraIdList.firstOrNull { manager.getCameraCharacteristics(it).get(CameraCharacteristics.LENS_FACING) == facing }
    }

    /** Whether this phone can run a back and a front camera at the same time. */
    fun supportsDual(): Boolean {
        val back = cameraId(false) ?: return false
        val front = cameraId(true) ?: return false
        return manager.concurrentCameraIds.any { back in it && front in it }
    }

    fun update(newSettings: CameraSettings) = handler.post {
        val reopen = newSettings.front != settings.front
        settings = newSettings
        if (reopen && openId != null) open() else repeat()
    }.let {}

    fun setTargets(surfaces: List<Surface>) = handler.post {
        targets = surfaces.filter { it.isValid }
        if (targets.isEmpty()) close() else open()
    }.let {}

    @SuppressLint("MissingPermission")
    private fun open() {
        val id = cameraId(settings.front) ?: return
        sensorOrientation = manager.getCameraCharacteristics(id).get(CameraCharacteristics.SENSOR_ORIENTATION) ?: 90
        val current = device
        if (current != null && openId == id) return configure(current)
        close()
        openId = id
        try {
            manager.openCamera(id, object : CameraDevice.StateCallback() {
                override fun onOpened(camera: CameraDevice) {
                    if (openId != camera.id) return camera.close()
                    device = camera
                    configure(camera)
                }
                override fun onDisconnected(camera: CameraDevice) = camera.close()
                override fun onError(camera: CameraDevice, error: Int) = camera.close()
            }, handler)
        } catch (e: Exception) {
            android.util.Log.e("CameraStudio", "open camera", e)
            openId = null
        }
    }

    private fun configure(camera: CameraDevice) {
        session?.close()
        session = null
        if (targets.isEmpty()) return
        try {
            camera.createCaptureSession(SessionConfiguration(
                SessionConfiguration.SESSION_REGULAR,
                targets.map { OutputConfiguration(it) },
                { handler.post(it) },
                object : CameraCaptureSession.StateCallback() {
                    override fun onConfigured(s: CameraCaptureSession) {
                        session = s
                        repeat()
                    }
                    override fun onConfigureFailed(s: CameraCaptureSession) {}
                },
            ))
        } catch (e: Exception) {
            android.util.Log.e("CameraStudio", "configure camera", e)
        }
    }

    private fun repeat() {
        val camera = device ?: return
        val s = session ?: return
        try {
            val info = manager.getCameraCharacteristics(camera.id)
            val request = camera.createCaptureRequest(CameraDevice.TEMPLATE_RECORD)
            targets.forEach(request::addTarget)

            info.get(CameraCharacteristics.CONTROL_ZOOM_RATIO_RANGE)?.let { range ->
                val base = when {
                    settings.lens.startsWith("Ultra") -> range.lower
                    settings.lens.startsWith("Tele") -> 3f
                    else -> 1f
                }
                request.set(CaptureRequest.CONTROL_ZOOM_RATIO, (base * settings.zoom).coerceIn(range.lower, range.upper))
            }
            val step = info.get(CameraCharacteristics.CONTROL_AE_COMPENSATION_STEP)?.toFloat() ?: 0f
            val evRange = info.get(CameraCharacteristics.CONTROL_AE_COMPENSATION_RANGE)
            if (step > 0 && evRange != null) {
                request.set(CaptureRequest.CONTROL_AE_EXPOSURE_COMPENSATION, evRange.clamp(Math.round(settings.exposure / step)))
            }
            val nearest = info.get(CameraCharacteristics.LENS_INFO_MINIMUM_FOCUS_DISTANCE) ?: 0f
            if (!settings.autoFocus && nearest > 0) {
                request.set(CaptureRequest.CONTROL_AF_MODE, CaptureRequest.CONTROL_AF_MODE_OFF)
                request.set(CaptureRequest.LENS_FOCUS_DISTANCE, nearest * settings.focus)
            } else {
                request.set(CaptureRequest.CONTROL_AF_MODE, CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_VIDEO)
            }
            // Only ask for a frame rate the sensor offers.
            val rates = info.get(CameraCharacteristics.CONTROL_AE_AVAILABLE_TARGET_FPS_RANGES).orEmpty()
            rates.filter { it.upper == settings.fps }.maxByOrNull { it.lower }?.let {
                request.set(CaptureRequest.CONTROL_AE_TARGET_FPS_RANGE, Range(it.lower, it.upper))
            }
            request.set(
                CaptureRequest.CONTROL_VIDEO_STABILIZATION_MODE,
                if (settings.stabilization) CaptureRequest.CONTROL_VIDEO_STABILIZATION_MODE_ON
                else CaptureRequest.CONTROL_VIDEO_STABILIZATION_MODE_OFF,
            )
            // The quick kinds of picture clean-up: the thorough ones hold each frame back.
            if (info.get(CameraCharacteristics.NOISE_REDUCTION_AVAILABLE_NOISE_REDUCTION_MODES)?.contains(CaptureRequest.NOISE_REDUCTION_MODE_FAST) == true) {
                request.set(CaptureRequest.NOISE_REDUCTION_MODE, CaptureRequest.NOISE_REDUCTION_MODE_FAST)
            }
            if (info.get(CameraCharacteristics.EDGE_AVAILABLE_EDGE_MODES)?.contains(CaptureRequest.EDGE_MODE_FAST) == true) {
                request.set(CaptureRequest.EDGE_MODE, CaptureRequest.EDGE_MODE_FAST)
            }
            request.set(CaptureRequest.FLASH_MODE, if (settings.torch) CaptureRequest.FLASH_MODE_TORCH else CaptureRequest.FLASH_MODE_OFF)
            s.setRepeatingRequest(request.build(), arrivals, handler)
        } catch (e: Exception) {
            android.util.Log.e("CameraStudio", "capture request", e)
        }
    }

    private fun close() {
        openId = null
        session?.close()
        session = null
        device?.close()
        device = null
    }

    fun release() {
        handler.post { close() }
        thread.quitSafely()
    }
}
