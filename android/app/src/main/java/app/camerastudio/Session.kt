package app.camerastudio

import android.view.Surface
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue

/** State shared by the service and the screens. The computer's settings win on connect. */
object Session {
    var wanted by mutableStateOf(false)
    var connected by mutableStateOf(false)
    val values = mutableStateMapOf<String, Any>()
    var preview: Surface? = null

    fun text(key: String) = values[key] as? String ?: ""
    fun flag(key: String, fallback: Boolean = false) = values[key] as? Boolean ?: fallback
    fun number(key: String, fallback: Float) = (values[key] as? Number)?.toFloat() ?: fallback
}
