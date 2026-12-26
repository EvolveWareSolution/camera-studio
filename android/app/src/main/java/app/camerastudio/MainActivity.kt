package app.camerastudio

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.media.projection.MediaProjectionManager
import android.os.Bundle
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import com.journeyapps.barcodescanner.ScanContract
import com.journeyapps.barcodescanner.ScanOptions

class MainActivity : ComponentActivity() {
    /** A code received from a link, waiting for the user to agree. */
    private var offered by mutableStateOf<String?>(null)
    private var afterPermission: String? = null

    private val scanner = registerForActivityResult(ScanContract()) { it.contents?.let(::connect) }
    private val permissions = registerForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) {
        if (granted(Manifest.permission.CAMERA)) afterPermission?.let(::start)
    }
    private val projection = registerForActivityResult(ActivityResultContracts.StartActivityForResult()) {
        val data = it.data
        if (it.resultCode == RESULT_OK && data != null) StreamService.instance?.startScreen(it.resultCode, data)
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        handle(intent)
        getPreferences(MODE_PRIVATE).getString("theme", null)?.let { Session.values.putIfAbsent("general.theme", it) }
        setContent {
            val light = Session.text("general.theme") == "Light"
            androidx.compose.runtime.SideEffect {
                androidx.core.view.WindowCompat.getInsetsController(window, window.decorView).isAppearanceLightStatusBars = light
            }
            App(
                offered = offered?.let(Pairing.Companion::parse),
                onAnswer = { yes -> val url = offered; offered = null; if (yes && url != null) connect(url) },
                onScan = { scanner.launch(ScanOptions().setDesiredBarcodeFormats(ScanOptions.QR_CODE).setBeepEnabled(false).setOrientationLocked(true)) },
                onDisconnect = {
                    StreamService.instance?.disconnect()
                    stopService(Intent(this, StreamService::class.java))
                },
                onShareScreen = { on ->
                    if (on) projection.launch(getSystemService(MediaProjectionManager::class.java).createScreenCaptureIntent())
                    else StreamService.instance?.setSetting("phone.screen", false)
                },
                onKeepAwake = { on ->
                    if (on) window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                    else window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                },
                onDim = { dim ->
                    window.attributes = window.attributes.apply { screenBrightness = if (dim) 0.01f else -1f }
                },
            )
        }
    }

    override fun onStop() {
        getPreferences(MODE_PRIVATE).edit().putString("theme", Session.text("general.theme")).apply()
        super.onStop()
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handle(intent)
    }

    private fun handle(intent: Intent?) {
        val url = intent?.dataString ?: return
        // Any app or web page can send this link, so never connect without asking.
        if (Pairing.parse(url) != null) offered = url
    }

    private fun granted(p: String) = checkSelfPermission(p) == PackageManager.PERMISSION_GRANTED

    private fun connect(url: String) {
        if (Pairing.parse(url) == null) return
        if (granted(Manifest.permission.CAMERA) && granted(Manifest.permission.RECORD_AUDIO)) return start(url)
        afterPermission = url
        val wanted = mutableListOf(Manifest.permission.CAMERA, Manifest.permission.RECORD_AUDIO)
        if (android.os.Build.VERSION.SDK_INT >= 33) wanted += Manifest.permission.POST_NOTIFICATIONS
        permissions.launch(wanted.toTypedArray())
    }

    private fun start(url: String) {
        startForegroundService(Intent(this, StreamService::class.java).putExtra("pair", url))
    }
}
