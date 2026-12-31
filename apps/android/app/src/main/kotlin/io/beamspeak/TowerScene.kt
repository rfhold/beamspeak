package io.beamspeak

import android.graphics.Paint
import android.opengl.GLES20
import android.opengl.GLSurfaceView
import android.opengl.Matrix
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import io.beamspeak.core.Phone
import io.beamspeak.core.TowerFrame
import io.beamspeak.core.TowerLabel
import io.beamspeak.core.TowerShape
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.nio.FloatBuffer
import javax.microedition.khronos.egl.EGLConfig
import javax.microedition.khronos.opengles.GL10
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.min
import kotlin.math.sin

private fun TowerFrame.camera(aspect: Float): FloatArray {
    val view = FloatArray(16)
    val lens = FloatArray(16)
    Matrix.setLookAtM(view, 0, eye.x, eye.y, eye.z, focus.x, focus.y, focus.z, 0f, 1f, 0f)
    Matrix.perspectiveM(lens, 0, verticalFovDegrees, aspect, 0.1f, 400f)
    return FloatArray(16).also { Matrix.multiplyMM(it, 0, lens, 0, view, 0) }
}

@Composable
internal fun TowerScene(frame: TowerFrame, shares: Shares, phone: Phone, modifier: Modifier) {
    val renderer = remember { TowerRenderer() }
    val rooms = remember { mutableListOf<Pair<Rect, TowerLabel>>() }
    val paint = remember { Paint(Paint.ANTI_ALIAS_FLAG).apply { textAlign = Paint.Align.CENTER } }
    Box(modifier) {
        AndroidView(
            factory = { context ->
                GLSurfaceView(context).apply {
                    setEGLContextClientVersion(2)
                    setEGLConfigChooser(8, 8, 8, 0, 16, 0)
                    setRenderer(renderer)
                    renderMode = GLSurfaceView.RENDERMODE_WHEN_DIRTY
                }
            },
            modifier = Modifier.fillMaxSize(),
            onReset = null,
            update = { renderer.frame = frame; it.requestRender() },
            onRelease = { it.onPause() },
        )
        Canvas(Modifier.fillMaxSize().semantics {
            contentDescription = frame.labels.joinToString(", ") { it.text }
        }.pointerInput(phone) {
            detectTapGestures { tap ->
                rooms.lastOrNull { tap in it.first }?.second?.let { phone.walkToRoom(it.server, it.channel) }
            }
        }) {
            rooms.clear()
            if (size.isEmpty()) return@Canvas
            val camera = frame.camera(size.width / size.height)
            val clip = FloatArray(4)
            val canvas = drawContext.canvas.nativeCanvas
            val pad = 5.dp.toPx()
            paint.textSize = 12.sp.toPx()
            for (label in frame.labels) {
                val p = label.at
                Matrix.multiplyMV(clip, 0, camera, 0, floatArrayOf(p.x, p.y, p.z, 1f), 0)
                if (clip[3] <= 0f) continue
                val x = (1f + clip[0] / clip[3]) * size.width / 2f
                val y = (1f - clip[1] / clip[3]) * size.height / 2f
                if (x !in 0f..size.width || y !in 0f..size.height) continue
                val picture = label.share?.let { shares.picture(it) }
                if (picture != null) {
                    val scale = min(108.dp.toPx() / picture.width, 64.dp.toPx() / picture.height)
                    val w = (picture.width * scale).toInt().coerceAtLeast(1)
                    val h = (picture.height * scale).toInt().coerceAtLeast(1)
                    drawImage(picture, dstOffset = IntOffset(x.toInt() - w / 2, y.toInt() - h), dstSize = IntSize(w, h))
                    continue
                }
                val text = label.text.replace('\n', ' ') + when {
                    label.speaking -> " · talking"
                    label.muted -> " · muted"
                    else -> ""
                }
                val length = paint.breakText(text, true, size.width * 0.6f, null)
                val shown = if (length == text.length) text else text.take(length) + "…"
                val half = paint.measureText(shown) / 2f + pad
                val top = y + paint.ascent() - pad
                val bottom = y + paint.descent() + pad
                paint.color = 0xdc09090b.toInt()
                canvas.drawRoundRect(x - half, top, x + half, bottom, pad, pad, paint)
                paint.color = label.rgb.toInt() or 0xff000000.toInt()
                canvas.drawText(shown, x, y, paint)
                if (label.channel.isNotEmpty()) rooms.add(Rect(x - half, top, x + half, bottom).inflate(pad) to label)
            }
        }
    }
}

private class TowerRenderer : GLSurfaceView.Renderer {
    @Volatile var frame: TowerFrame? = null
    private val meshes = TowerShape.entries.associateWith { mesh(it) }
    private var aspect = 1f
    private var camera = 0
    private var center = 0
    private var extent = 0
    private var color = 0

    override fun onSurfaceCreated(gl: GL10, config: EGLConfig) {
        GLES20.glClearColor(0.045f, 0.06f, 0.09f, 1f)
        GLES20.glEnable(GLES20.GL_DEPTH_TEST)
        val program = GLES20.glCreateProgram()
        fun shader(kind: Int, source: String) {
            val id = GLES20.glCreateShader(kind)
            GLES20.glShaderSource(id, source)
            GLES20.glCompileShader(id)
            GLES20.glAttachShader(program, id)
            GLES20.glDeleteShader(id)
        }
        shader(GLES20.GL_VERTEX_SHADER, """
            attribute vec4 vertex;
            uniform mat4 camera;
            uniform vec3 center, extent, color;
            varying lowp vec3 tint;
            void main() {
                gl_Position = camera * vec4(center + vertex.xyz * extent, 1.0);
                tint = color * vertex.w;
            }
        """)
        shader(GLES20.GL_FRAGMENT_SHADER, """
            varying lowp vec3 tint;
            void main() { gl_FragColor = vec4(tint, 1.0); }
        """)
        GLES20.glBindAttribLocation(program, 0, "vertex")
        GLES20.glLinkProgram(program)
        GLES20.glUseProgram(program)
        GLES20.glEnableVertexAttribArray(0)
        camera = GLES20.glGetUniformLocation(program, "camera")
        center = GLES20.glGetUniformLocation(program, "center")
        extent = GLES20.glGetUniformLocation(program, "extent")
        color = GLES20.glGetUniformLocation(program, "color")
    }

    override fun onSurfaceChanged(gl: GL10, width: Int, height: Int) {
        GLES20.glViewport(0, 0, width, height)
        aspect = width.toFloat() / height.coerceAtLeast(1)
    }

    override fun onDrawFrame(gl: GL10) {
        GLES20.glClear(GLES20.GL_COLOR_BUFFER_BIT or GLES20.GL_DEPTH_BUFFER_BIT)
        val scene = frame ?: return
        GLES20.glUniformMatrix4fv(camera, 1, false, scene.camera(aspect), 0)
        for (part in scene.parts) {
            val mesh = meshes.getValue(part.shape)
            val rgb = part.rgb.toInt()
            GLES20.glVertexAttribPointer(0, 4, GLES20.GL_FLOAT, false, 0, mesh)
            GLES20.glUniform3f(center, part.center.x, part.center.y, part.center.z)
            GLES20.glUniform3f(extent, part.size.x, part.size.y, part.size.z)
            GLES20.glUniform3f(color, (rgb shr 16 and 255) / 255f, (rgb shr 8 and 255) / 255f, (rgb and 255) / 255f)
            GLES20.glDrawArrays(GLES20.GL_TRIANGLES, 0, mesh.limit() / 4)
        }
    }
}

/** A unit mesh with fixed directional lighting. */
private fun mesh(shape: TowerShape): FloatBuffer {
    val data = ArrayList<Float>()
    fun quad(a: FloatArray, b: FloatArray, c: FloatArray, d: FloatArray) {
        for (v in listOf(a, b, c, a, c, d)) for (f in v) data.add(f)
    }
    if (shape == TowerShape.BOX) {
        for (axis in 0..2) for (side in listOf(-0.5f, 0.5f)) {
            fun point(a: Float, b: Float) = FloatArray(4).apply {
                this[axis] = side
                this[(axis + 1) % 3] = a
                this[(axis + 2) % 3] = b
                this[3] = when (axis) { 0 -> 0.72f - side * 0.25f; 1 -> 0.8f + side * 0.4f; else -> 0.9f }
            }
            quad(point(-0.5f, -0.5f), point(0.5f, -0.5f), point(0.5f, 0.5f), point(-0.5f, 0.5f))
        }
    } else {
        val sphere = shape == TowerShape.SPHERE
        val bands = if (sphere) 10 else 3
        fun point(lon: Int, lat: Int): FloatArray {
            val angle = lon * PI / 10
            val arc = lat * PI / bands - PI / 2
            val r = if (sphere) cos(arc) else if (lat in 1..2) 1.0 else 0.0
            val x = r * cos(angle)
            val y = if (sphere) sin(arc) else if (lat < 2) -1.0 else 1.0
            val z = r * sin(angle)
            return floatArrayOf(x.toFloat() / 2, y.toFloat() / 2, z.toFloat() / 2, (0.8 - x * 0.13 + y * 0.15 + z * 0.1).toFloat())
        }
        for (i in 0 until 20) for (j in 0 until bands) {
            quad(point(i, j), point(i + 1, j), point(i + 1, j + 1), point(i, j + 1))
        }
    }
    return ByteBuffer.allocateDirect(data.size * 4).order(ByteOrder.nativeOrder()).asFloatBuffer().apply {
        put(data.toFloatArray())
        position(0)
    }
}
