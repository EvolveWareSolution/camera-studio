package app.camerastudio

import android.graphics.SurfaceTexture
import android.opengl.EGL14
import android.opengl.EGLConfig
import android.opengl.EGLExt
import android.opengl.GLES11Ext
import android.opengl.GLES20
import android.os.Handler
import android.os.HandlerThread
import android.view.Surface
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.CountDownLatch

/**
 * Sits between the camera and the encoder and flips each picture on the phone's GPU,
 * so the computer does not have to. The camera draws into [input].
 */
class FrameFlipper(
    private val output: Surface,
    private val width: Int,
    private val height: Int,
    /** Whether to flip horizontally and vertically, asked for every frame. */
    private val flips: () -> Pair<Boolean, Boolean>,
) {
    private val thread = HandlerThread("flipper").apply { start() }
    private val handler = Handler(thread.looper)
    private var display = EGL14.EGL_NO_DISPLAY
    private var context = EGL14.EGL_NO_CONTEXT
    private var window = EGL14.EGL_NO_SURFACE
    private var texture: SurfaceTexture? = null
    lateinit var input: Surface
        private set

    private val matrix = FloatArray(16)
    private val positions = floats(-1f, -1f, 1f, -1f, -1f, 1f, 1f, 1f)
    private val coords = floats(0f, 0f, 0f, 0f, 0f, 0f, 0f, 0f)

    init {
        val ready = CountDownLatch(1)
        var failure: Exception? = null
        handler.post {
            try {
                setUp()
            } catch (e: Exception) {
                failure = e
            }
            ready.countDown()
        }
        ready.await()
        failure?.let {
            release()
            throw it
        }
    }

    private fun setUp() {
        display = EGL14.eglGetDisplay(EGL14.EGL_DEFAULT_DISPLAY)
        val version = IntArray(2)
        check(EGL14.eglInitialize(display, version, 0, version, 1)) { "eglInitialize" }
        val wanted = intArrayOf(
            EGL14.EGL_RED_SIZE, 8, EGL14.EGL_GREEN_SIZE, 8, EGL14.EGL_BLUE_SIZE, 8,
            EGL14.EGL_RENDERABLE_TYPE, EGL14.EGL_OPENGL_ES2_BIT,
            // EGL_RECORDABLE_ANDROID: the surface feeds a video encoder.
            0x3142, 1,
            EGL14.EGL_NONE,
        )
        val configs = arrayOfNulls<EGLConfig>(1)
        val count = IntArray(1)
        check(EGL14.eglChooseConfig(display, wanted, 0, configs, 0, 1, count, 0) && count[0] > 0) { "eglChooseConfig" }
        context = EGL14.eglCreateContext(display, configs[0], EGL14.EGL_NO_CONTEXT, intArrayOf(EGL14.EGL_CONTEXT_CLIENT_VERSION, 2, EGL14.EGL_NONE), 0)
        window = EGL14.eglCreateWindowSurface(display, configs[0], output, intArrayOf(EGL14.EGL_NONE), 0)
        check(EGL14.eglMakeCurrent(display, window, window, context)) { "eglMakeCurrent" }

        val program = GLES20.glCreateProgram()
        GLES20.glAttachShader(program, shader(GLES20.GL_VERTEX_SHADER, """
            attribute vec2 position;
            attribute vec2 coord;
            varying vec2 at;
            void main() {
                at = coord;
                gl_Position = vec4(position, 0.0, 1.0);
            }
        """))
        GLES20.glAttachShader(program, shader(GLES20.GL_FRAGMENT_SHADER, """
            #extension GL_OES_EGL_image_external : require
            precision mediump float;
            varying vec2 at;
            uniform samplerExternalOES picture;
            void main() {
                gl_FragColor = texture2D(picture, at);
            }
        """))
        GLES20.glLinkProgram(program)
        val linked = IntArray(1)
        GLES20.glGetProgramiv(program, GLES20.GL_LINK_STATUS, linked, 0)
        check(linked[0] != 0) { "glLinkProgram: " + GLES20.glGetProgramInfoLog(program) }
        GLES20.glUseProgram(program)

        val names = IntArray(1)
        GLES20.glGenTextures(1, names, 0)
        val external = GLES11Ext.GL_TEXTURE_EXTERNAL_OES
        GLES20.glBindTexture(external, names[0])
        GLES20.glTexParameteri(external, GLES20.GL_TEXTURE_MIN_FILTER, GLES20.GL_LINEAR)
        GLES20.glTexParameteri(external, GLES20.GL_TEXTURE_MAG_FILTER, GLES20.GL_LINEAR)
        GLES20.glTexParameteri(external, GLES20.GL_TEXTURE_WRAP_S, GLES20.GL_CLAMP_TO_EDGE)
        GLES20.glTexParameteri(external, GLES20.GL_TEXTURE_WRAP_T, GLES20.GL_CLAMP_TO_EDGE)

        val position = GLES20.glGetAttribLocation(program, "position")
        val coord = GLES20.glGetAttribLocation(program, "coord")
        GLES20.glEnableVertexAttribArray(position)
        GLES20.glEnableVertexAttribArray(coord)
        GLES20.glVertexAttribPointer(position, 2, GLES20.GL_FLOAT, false, 0, positions)
        GLES20.glVertexAttribPointer(coord, 2, GLES20.GL_FLOAT, false, 0, coords)
        GLES20.glViewport(0, 0, width, height)

        val source = SurfaceTexture(names[0])
        source.setDefaultBufferSize(width, height)
        source.setOnFrameAvailableListener({ draw() }, handler)
        texture = source
        input = Surface(source)
    }

    private fun draw() {
        val source = texture ?: return
        try {
            source.updateTexImage()
            source.getTransformMatrix(matrix)
            // The matrix also turns the picture upright for a portrait screen, which the
            // encoder must not get. Keep only the area it selects inside the buffer.
            var left = 1f
            var right = 0f
            var top = 1f
            var bottom = 0f
            for (corner in 0..3) {
                val x = (corner and 1).toFloat()
                val y = (corner shr 1).toFloat()
                val s = matrix[0] * x + matrix[4] * y + matrix[12]
                val t = matrix[1] * x + matrix[5] * y + matrix[13]
                left = minOf(left, s)
                right = maxOf(right, s)
                top = minOf(top, t)
                bottom = maxOf(bottom, t)
            }
            val (flipX, flipY) = flips()
            val s0 = if (flipX) right else left
            val s1 = if (flipX) left else right
            // The first row of the buffer, the top of the picture, is at the smallest t.
            val t0 = if (flipY) bottom else top
            val t1 = if (flipY) top else bottom
            coords.position(0)
            coords.put(floatArrayOf(s0, t1, s1, t1, s0, t0, s1, t0)).position(0)
            GLES20.glDrawArrays(GLES20.GL_TRIANGLE_STRIP, 0, 4)
            EGLExt.eglPresentationTimeANDROID(display, window, source.timestamp)
            EGL14.eglSwapBuffers(display, window)
        } catch (e: Exception) {
            android.util.Log.e("CameraStudio", "flip frame", e)
        }
    }

    fun release() {
        handler.post {
            texture?.release()
            texture = null
            if (::input.isInitialized) input.release()
            if (display != EGL14.EGL_NO_DISPLAY) {
                EGL14.eglMakeCurrent(display, EGL14.EGL_NO_SURFACE, EGL14.EGL_NO_SURFACE, EGL14.EGL_NO_CONTEXT)
                if (window != EGL14.EGL_NO_SURFACE) EGL14.eglDestroySurface(display, window)
                if (context != EGL14.EGL_NO_CONTEXT) EGL14.eglDestroyContext(display, context)
                EGL14.eglTerminate(display)
                display = EGL14.EGL_NO_DISPLAY
            }
        }
        thread.quitSafely()
        thread.join(1000)
    }

    private fun shader(kind: Int, code: String): Int {
        val id = GLES20.glCreateShader(kind)
        // #extension has to start its own line.
        GLES20.glShaderSource(id, code.trimIndent())
        GLES20.glCompileShader(id)
        val ok = IntArray(1)
        GLES20.glGetShaderiv(id, GLES20.GL_COMPILE_STATUS, ok, 0)
        check(ok[0] != 0) { "glCompileShader: " + GLES20.glGetShaderInfoLog(id) }
        return id
    }

    private fun floats(vararg values: Float) =
        ByteBuffer.allocateDirect(values.size * 4).order(ByteOrder.nativeOrder()).asFloatBuffer().apply { put(values).position(0) }
}
