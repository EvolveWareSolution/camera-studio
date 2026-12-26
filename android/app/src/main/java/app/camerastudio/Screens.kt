package app.camerastudio

import android.graphics.Matrix
import android.graphics.SurfaceTexture
import android.view.Surface as CameraSurface
import android.view.TextureView
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.graphics.vector.PathParser
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView

// Same themes as the desktop's Theme.qml; the computer chooses
private data class Palette(
    val bg: Color, val panel: Color, val high: Color, val border: Color,
    val ink: Color, val muted: Color, val primary: Color, val onPrimary: Color,
)
private val themes = mapOf(
    "Graphite" to Palette(Color(0xFF111213), Color(0xFF191B1C), Color(0xFF242728), Color(0xFF303435), Color(0xFFECEEEE), Color(0xFFA2A8A9), Color(0xFF4DB6AC), Color(0xFF06211E)),
    "Midnight" to Palette(Color(0xFF0D1117), Color(0xFF151B26), Color(0xFF202838), Color(0xFF2C364A), Color(0xFFE8EDF7), Color(0xFF9DA9C0), Color(0xFF6EA8FE), Color(0xFF06152E)),
    "Forest" to Palette(Color(0xFF0F1410), Color(0xFF171E18), Color(0xFF222C23), Color(0xFF2E3A2F), Color(0xFFEAF0EA), Color(0xFF9FB0A0), Color(0xFF7BC67E), Color(0xFF08210A)),
    "Violet" to Palette(Color(0xFF121017), Color(0xFF1B1823), Color(0xFF272234), Color(0xFF342E45), Color(0xFFEEEBF6), Color(0xFFABA4C0), Color(0xFFB39DFF), Color(0xFF1C0F45)),
    "Rose" to Palette(Color(0xFF161012), Color(0xFF20181B), Color(0xFF2E2226), Color(0xFF3D2E33), Color(0xFFF6ECEE), Color(0xFFC0A6AC), Color(0xFFF48FB1), Color(0xFF3A0A1C)),
    "Amber" to Palette(Color(0xFF14120E), Color(0xFF1D1A14), Color(0xFF2A251C), Color(0xFF383125), Color(0xFFF2EEE4), Color(0xFFB5AC97), Color(0xFFF2B84B), Color(0xFF2A1C00)),
    "Light" to Palette(Color(0xFFF2F4F4), Color(0xFFFFFFFF), Color(0xFFE6EAEA), Color(0xFFD3D9D9), Color(0xFF16191A), Color(0xFF535B5C), Color(0xFF00695F), Color(0xFFFFFFFF)),
    "Neon" to Palette(Color(0xFF110C1F), Color(0xFF1B1430), Color(0xFF281E46), Color(0xFF362A5C), Color(0xFFF6F2FF), Color(0xFFB7ABD8), Color(0xFFC8F53C), Color(0xFF17210A)),
)
private val palette get() = themes[Session.text("general.theme")] ?: themes.getValue("Graphite")
private val Bg: Color get() = palette.bg
private val Panel: Color get() = palette.panel
private val High: Color get() = palette.high
private val Border: Color get() = palette.border
private val Ink: Color get() = palette.ink
private val Muted: Color get() = palette.muted
private val Primary: Color get() = palette.primary
private val OnPrimary: Color get() = palette.onPrimary
private val Danger: Color get() = if (Session.text("general.theme") == "Neon") Color(0xFFD81B60) else Color(0xFFC9404A)
private val Ok: Color get() = if (Session.text("general.theme") == "Neon") Color(0xFF2EE6C5) else Color(0xFF6FBF73)

private val persian = mapOf(
    "Connect to your computer" to "اتصال به رایانه",
    "Open Camera Studio on your computer, choose Pair a phone, then scan the code." to
        "برنامه را روی رایانه باز کنید، جفت کردن گوشی را بزنید و کد را اسکن کنید.",
    "Scan code" to "اسکن کد", "Connected" to "متصل", "Connecting…" to "در حال اتصال…", "You're live" to "در حال پخش زنده",
    "Settings" to "تنظیمات", "Camera preview" to "پیش‌نمایش دوربین", "Flip" to "چرخاندن", "Light" to "چراغ",
    "Mute" to "بی‌صدا", "Muted" to "قطع صدا", "Dim screen" to "کم‌نور", "Camera is still on. Tap to wake." to "دوربین روشن است. برای بیدار شدن لمس کنید.",
    "Connection" to "نوع اتصال", "Lens" to "لنز", "Resolution" to "وضوح", "Frame rate" to "نرخ فریم", "Microphone" to "میکروفون",
    "Exposure" to "نوردهی", "Focus" to "فوکوس", "White balance" to "تعادل سفیدی", "Stabilization" to "لرزش‌گیر",
    "Grid lines" to "خطوط راهنما", "Front and rear together" to "دوربین جلو و عقب با هم", "Share phone screen" to "اشتراک صفحه‌ی گوشی",
    "Keep screen awake" to "روشن ماندن صفحه", "Disconnect" to "قطع اتصال", "Done" to "تمام", "Cancel" to "لغو", "Connect" to "اتصال",
    "Phone" to "گوشی", "Main" to "اصلی", "Ultra wide" to "فوق عریض", "Telephoto" to "تله", "Front" to "جلو", "Bluetooth" to "بلوتوث",
)

@Composable
private fun tr(s: String) = if (Session.text("general.language") == "فارسی") persian[s] ?: s else s

private fun set(key: String, value: Any) {
    StreamService.instance?.setSetting(key, value)
}

private const val FLIP = "M4 9a8 8 0 0 1 14-3l2 2M20 4v4h-4M20 15a8 8 0 0 1-14 3l-2-2M4 20v-4h4"
private const val LIGHT = "M13 2L5 13h6l-1 9l9-12h-6z"
private const val MIC = "M12 3a3 3 0 0 1 3 3v5a3 3 0 0 1-6 0V6a3 3 0 0 1 3-3zM5 11a7 7 0 0 0 14 0M12 18v3"
private const val MOON = "M20 14A8 8 0 0 1 10 4a8 8 0 1 0 10 10z"

@Composable
fun App(
    offered: Pairing?,
    onAnswer: (Boolean) -> Unit,
    onScan: () -> Unit,
    onDisconnect: () -> Unit,
    onShareScreen: (Boolean) -> Unit,
    onKeepAwake: (Boolean) -> Unit,
    onDim: (Boolean) -> Unit,
) {
    val rtl = Session.text("general.language") == "فارسی"
    CompositionLocalProvider(LocalLayoutDirection provides if (rtl) LayoutDirection.Rtl else LayoutDirection.Ltr) {
        val scheme = if (Session.text("general.theme") == "Light") lightColorScheme() else darkColorScheme()
        MaterialTheme(scheme.copy(primary = Primary, onPrimary = OnPrimary, background = Bg, surface = Panel, onSurface = Ink, surfaceVariant = High, outline = Border)) {
            Surface(Modifier.fillMaxSize(), color = Bg, contentColor = Ink) {
                Box(Modifier.systemBarsPadding()) {
                    if (Session.wanted) CameraScreen(onDisconnect, onShareScreen, onKeepAwake, onDim) else PairingScreen(onScan)
                }
                if (offered != null) {
                    AlertDialog(
                        onDismissRequest = { onAnswer(false) },
                        title = { Text(tr("Connect to your computer")) },
                        text = { Text("${offered.host}:${offered.port}\nCamera and microphone will be sent to this computer.") },
                        confirmButton = { TextButton({ onAnswer(true) }) { Text(tr("Connect")) } },
                        dismissButton = { TextButton({ onAnswer(false) }) { Text(tr("Cancel")) } },
                    )
                }
            }
        }
    }
}

@Composable
private fun PairingScreen(onScan: () -> Unit) {
    Column(Modifier.fillMaxSize().padding(24.dp), verticalArrangement = Arrangement.spacedBy(16.dp)) {
        Text(tr("Connect to your computer"), fontSize = 26.sp, fontWeight = FontWeight.Bold)
        Text(tr("Open Camera Studio on your computer, choose Pair a phone, then scan the code."), color = Muted)
        Box(Modifier.weight(1f).fillMaxWidth().clip(RoundedCornerShape(12.dp)).background(Color.Black), Alignment.Center) {
            Text("QR", color = Color.Gray, fontSize = 40.sp)
        }
        Button(onScan, Modifier.fillMaxWidth().height(52.dp), shape = RoundedCornerShape(8.dp)) { Text(tr("Scan code")) }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun CameraScreen(onDisconnect: () -> Unit, onShareScreen: (Boolean) -> Unit, onKeepAwake: (Boolean) -> Unit, onDim: (Boolean) -> Unit) {
    var sheet by remember { mutableStateOf(false) }
    var dimmed by remember { mutableStateOf(false) }
    val live = Session.flag("live")
    val awake = Session.flag("phone.awake", true)
    LaunchedEffect(awake) { onKeepAwake(awake) }
    LaunchedEffect(dimmed) { onDim(dimmed) }
    DisposableEffect(Unit) { onDispose { onKeepAwake(false); onDim(false) } }

    Column(Modifier.fillMaxSize().padding(12.dp), verticalArrangement = Arrangement.spacedBy(14.dp), horizontalAlignment = Alignment.CenterHorizontally) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            Box(Modifier.size(10.dp).clip(CircleShape).background(if (live) Danger else if (Session.connected) Ok else Muted))
            Spacer(Modifier.width(8.dp))
            Text(tr(if (!Session.connected) "Connecting…" else if (live) "You're live" else "Connected"), Modifier.weight(1f))
            Chip(tr("Settings"), false) { sheet = true }
        }
        Box(
            Modifier.weight(1f).fillMaxWidth().clip(RoundedCornerShape(12.dp)).background(Color.Black)
                .border(if (live) 3.dp else 1.dp, if (live) Danger else Border, RoundedCornerShape(12.dp)),
        ) {
            Preview()
            if (Session.flag("phone.grid")) Canvas(Modifier.fillMaxSize()) {
                for (i in 1..2) {
                    val x = size.width * i / 3
                    val y = size.height * i / 3
                    drawLine(Color.White.copy(alpha = 0.4f), androidx.compose.ui.geometry.Offset(x, 0f), androidx.compose.ui.geometry.Offset(x, size.height))
                    drawLine(Color.White.copy(alpha = 0.4f), androidx.compose.ui.geometry.Offset(0f, y), androidx.compose.ui.geometry.Offset(size.width, y))
                }
            }
        }
        val lens = Session.text("image.lens").ifEmpty { "Main 1×" }
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Chip("0.5×", lens.startsWith("Ultra")) { set("image.lens", "Ultra wide 0.5×") }
            Chip("1×", lens.startsWith("Main")) { set("image.lens", "Main 1×") }
            Chip("3×", lens.startsWith("Tele")) { set("image.lens", "Telephoto 3×") }
        }
        Row(horizontalArrangement = Arrangement.spacedBy(14.dp)) {
            val muted = Session.flag("muted")
            val light = Session.flag("phone.light")
            Dock(tr("Flip"), FLIP, false) { set("image.lens", if (lens == "Front") "Main 1×" else "Front") }
            Dock(tr("Light"), LIGHT, light) { set("phone.light", !light) }
            Dock(tr(if (muted) "Muted" else "Mute"), MIC, muted, Danger) { set("muted", !muted) }
            Dock(tr("Dim screen"), MOON, false) { dimmed = true }
        }
    }

    if (dimmed) Box(Modifier.fillMaxSize().background(Color.Black).clickable { dimmed = false }, Alignment.Center) {
        Text(tr("Camera is still on. Tap to wake."), color = Muted, textAlign = TextAlign.Center)
    }

    if (sheet) ModalBottomSheet({ sheet = false }, containerColor = Panel) {
        Column(Modifier.verticalScroll(rememberScrollState()).padding(18.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            // The connection type follows the address in the pairing code, so it is only shown.
            Text(tr("Connection") + ": " + tr(Session.text("connection").ifEmpty { "Wi-Fi" }), color = Muted)
            Pick(tr("Lens"), "image.lens", listOf("Main 1×", "Ultra wide 0.5×", "Telephoto 3×", "Front"))
            Pick(tr("Resolution"), "video.resolution", listOf("720p", "1080p (Pro)", "4K (Pro)"))
            Pick(tr("Frame rate"), "video.fps", listOf("30 fps", "24 fps", "60 fps"))
            Pick(tr("Microphone"), "phone.mic", listOf("Phone", "USB", "Bluetooth"))
            Level(tr("Exposure"), "image.exposure", -2f..2f, 0f)
            Level(tr("Focus"), "image.focus", 0f..1f, 0.5f) { set("image.autoFocus", false) }
            Level(tr("White balance"), "image.whiteBalance", -5f..5f, 0f)
            Toggle(tr("Stabilization"), Session.flag("phone.stabilization", true)) { set("phone.stabilization", it) }
            Toggle(tr("Grid lines"), Session.flag("phone.grid")) { set("phone.grid", it) }
            Toggle(tr("Front and rear together"), Session.flag("phone.dual")) { set("phone.dual", it) }
            Toggle(tr("Share phone screen"), Session.flag("phone.screen")) { onShareScreen(it) }
            Toggle(tr("Keep screen awake"), awake) { set("phone.awake", it) }
            Button({ sheet = false; onDisconnect() }, Modifier.fillMaxWidth(), shape = RoundedCornerShape(8.dp),
                colors = ButtonDefaults.buttonColors(High, Ink)) { Text(tr("Disconnect")) }
            Button({ sheet = false }, Modifier.fillMaxWidth(), shape = RoundedCornerShape(8.dp)) { Text(tr("Done")) }
        }
    }
}

/** Camera preview, centre-cropped. The camera draws into this surface as well as the encoder's. */
@Composable
private fun Preview() {
    AndroidView(modifier = Modifier.fillMaxSize(), factory = { context ->
        TextureView(context).apply {
            fun crop(w: Int, h: Int) {
                // In portrait the 16:9 camera buffer is shown as 9:16.
                val k = maxOf(w / 720f, h / 1280f)
                setTransform(Matrix().apply { setScale(720f * k / w, 1280f * k / h, w / 2f, h / 2f) })
            }
            surfaceTextureListener = object : TextureView.SurfaceTextureListener {
                override fun onSurfaceTextureAvailable(texture: SurfaceTexture, w: Int, h: Int) {
                    texture.setDefaultBufferSize(1280, 720)
                    crop(w, h)
                    Session.preview = CameraSurface(texture)
                    StreamService.instance?.apply()
                }
                override fun onSurfaceTextureSizeChanged(texture: SurfaceTexture, w: Int, h: Int) = crop(w, h)
                override fun onSurfaceTextureDestroyed(texture: SurfaceTexture): Boolean {
                    Session.preview = null
                    StreamService.instance?.apply()
                    return true
                }
                override fun onSurfaceTextureUpdated(texture: SurfaceTexture) {}
            }
        }
    })
}

@Composable
private fun Chip(text: String, on: Boolean, click: () -> Unit) {
    Box(Modifier.clip(RoundedCornerShape(8.dp)).background(if (on) Primary else High).clickable(onClick = click).padding(horizontal = 16.dp, vertical = 9.dp)) {
        Text(text, color = if (on) OnPrimary else Ink, fontSize = 14.sp, fontWeight = FontWeight.Medium)
    }
}

/** Round icon button with a caption, drawing the same SVG paths as the desktop. */
@Composable
private fun Dock(text: String, path: String, on: Boolean, tint: Color = Primary, click: () -> Unit) {
    val shape = remember(path) { PathParser().parsePathString(path).toPath() }
    Column(Modifier.width(66.dp).clickable(onClick = click), horizontalAlignment = Alignment.CenterHorizontally) {
        Box(Modifier.size(46.dp).clip(RoundedCornerShape(12.dp)).background(if (on) tint else High), Alignment.Center) {
            val color = if (!on) Ink else if (tint == Danger) Color.White else OnPrimary
            Canvas(Modifier.size(22.dp)) {
                scale(size.width / 24f, pivot = androidx.compose.ui.geometry.Offset.Zero) { drawPath(shape, color, style = Stroke(1.8f)) }
            }
        }
        Text(text, fontSize = 11.sp, maxLines = 1)
    }
}

@Composable
private fun Toggle(text: String, on: Boolean, change: (Boolean) -> Unit) {
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        Text(text, Modifier.weight(1f))
        Switch(on, change)
    }
}

@Composable
private fun Pick(label: String, key: String, options: List<String>) {
    var open by remember { mutableStateOf(false) }
    Column {
        Text(label, color = Muted)
        Box {
            Box(Modifier.fillMaxWidth().clip(RoundedCornerShape(8.dp)).background(High).clickable { open = true }.padding(12.dp)) {
                Text(tr(Session.text(key).ifEmpty { options[0] }))
            }
            DropdownMenu(open, { open = false }) {
                options.forEach { o -> DropdownMenuItem({ Text(tr(o)) }, { open = false; set(key, o) }) }
            }
        }
    }
}

@Composable
private fun Level(label: String, key: String, range: ClosedFloatingPointRange<Float>, fallback: Float, before: () -> Unit = {}) {
    val value = Session.number(key, fallback)
    Column {
        Row {
            Text(label, Modifier.weight(1f), color = Muted)
            Text("%.1f".format(value))
        }
        Slider(value, { before(); set(key, it.toDouble()) }, valueRange = range)
    }
}
