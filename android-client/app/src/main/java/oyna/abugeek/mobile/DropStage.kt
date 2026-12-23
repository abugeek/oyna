package oyna.abugeek.mobile

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapShader
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.RectF
import android.graphics.RenderNode
import android.graphics.RuntimeShader
import android.graphics.Shader
import android.os.Build
import android.os.SystemClock
import android.view.Choreographer
import android.view.MotionEvent
import android.view.View
import androidx.annotation.RequiresApi
import uniffi.oyna_core_ffi.DropFrame
import uniffi.oyna_core_ffi.DropScene
import uniffi.oyna_core_ffi.dropAgslShader
import uniffi.oyna_core_ffi.dropUnitMm

/** Draws one device's half of the moment and passes the finger on. */
@SuppressLint("ViewConstructor") // Never from a layout file.
internal class DropStage(context: Context, private val scene: DropScene, private val onFrame: (DropFrame) -> Unit) :
    View(context), Choreographer.FrameCallback {
    private val density = resources.displayMetrics.density
    private val light = if (Build.VERSION.SDK_INT >= 33) Light(density) else null
    private var photo: Bitmap? = null
    private var uniforms: FloatArray? = null
    private var running = false
    /**
     * How finely the light is drawn. An Honor X8 needs 69 ms for a frame at full
     * size and 15 ms at half, and the light is soft anyway. Phones that Android
     * itself calls fast draw every pixel.
     */
    private val detail = if (Build.VERSION.SDK_INT >= 31 && Build.VERSION.MEDIA_PERFORMANCE_CLASS >= 31) 1f else 0.5f
    private var before = 0L
    private val began = SystemClock.uptimeMillis()
    private val paint = Paint(Paint.ANTI_ALIAS_FLAG or Paint.FILTER_BITMAP_FLAG)

    /**
     * A phone's width, in dp. The screen says its true size in xdpi; one that
     * says nonsense is held near its density.
     */
    val unit: Float = dropUnitMm() / 25.4f / density *
        resources.displayMetrics.run { xdpi.coerceIn(densityDpi * 0.75f, densityDpi * 1.35f) }

    init {
        importantForAccessibility = IMPORTANT_FOR_ACCESSIBILITY_NO
    }

    fun show(photo: Bitmap) {
        this.photo = photo
        if (Build.VERSION.SDK_INT >= 33) light?.picture("photo", photo)
        // Sixteen colours say nothing about the shape.
        if (photo.width > DropPicture.GRID_SIDE) scene.setAspect(photo.width.toFloat() / photo.height)
        wake()
    }

    fun showBackdrop(image: Bitmap) {
        if (Build.VERSION.SDK_INT >= 33) light?.picture("backdrop", image)
        wake()
    }

    /** Something changed, so a still picture has to move again. */
    fun wake() {
        if (running || !isAttachedToWindow || width == 0) return
        running = true
        before = 0
        Choreographer.getInstance().postFrameCallback(this)
    }

    fun stop() {
        running = false
        Choreographer.getInstance().removeFrameCallback(this)
    }

    override fun onSizeChanged(width: Int, height: Int, oldWidth: Int, oldHeight: Int) {
        if (width == 0 || height == 0) return
        scene.resize(width / density, height / density, unit)
        post(::wake)
    }

    override fun onDetachedFromWindow() {
        stop()
        super.onDetachedFromWindow()
    }

    override fun doFrame(now: Long) {
        if (!running) return
        val frame = scene.frame(if (before == 0L) 1 / 120f else (now - before) / 1e9f)
        before = now
        uniforms = frame.uniforms.toFloatArray()
        invalidate()
        running = !frame.still
        if (running) Choreographer.getInstance().postFrameCallback(this)
        // Last: it may close this stage.
        onFrame(frame)
    }

    override fun onDraw(canvas: Canvas) {
        val u = uniforms ?: return
        if (Build.VERSION.SDK_INT >= 33 && light != null) light.draw(canvas, u, width, height, detail) else drawPlain(canvas, u)
    }

    /** Before Android 13 there is no shader: the same movement, with a plain ring. */
    private fun drawPlain(canvas: Canvas, u: FloatArray) {
        canvas.drawColor(Color.argb((u[9] * 0.8f * 255).toInt().coerceIn(0, 255), 12, 20, 29))
        canvas.save()
        canvas.scale(density, density)
        for ((width, alpha) in listOf(26f to 0.12f, 12f to 0.25f, 3f to 0.95f)) {
            paint.style = Paint.Style.STROKE
            paint.strokeWidth = width
            paint.color = Color.argb((alpha * u[7] * 255).toInt().coerceIn(0, 255), 85, 198, 190)
            canvas.drawCircle(u[4], u[5], u[6], paint)
        }
        paint.style = Paint.Style.FILL
        paint.color = Color.BLACK
        fun card(x: Float, y: Float, halfWidth: Float, halfHeight: Float, tilt: Float, alpha: Float) {
            val photo = photo ?: return
            if (alpha < 0.004f) return
            paint.alpha = (alpha * 255).toInt().coerceIn(0, 255)
            canvas.save()
            canvas.translate(x, y)
            canvas.rotate(Math.toDegrees(tilt.toDouble()).toFloat())
            canvas.drawBitmap(photo, null, RectF(-halfWidth, -halfHeight, halfWidth, halfHeight), paint)
            canvas.restore()
        }
        card(u[20], u[21], u[22], u[23], 0f, u[19])
        card(u[12], u[13], u[14], u[15], u[16], u[18])
        canvas.restore()
    }

    @SuppressLint("ClickableViewAccessibility") // The button beside it does the same.
    override fun onTouchEvent(event: MotionEvent): Boolean {
        val x = event.x / density
        val y = event.y / density
        // A clock that starts with the stage: the phone's own is too long for 32-bit numbers.
        val time = (event.eventTime - began) / 1000f
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> if (scene.touchDown(x, y, time)) wake() else return false
            MotionEvent.ACTION_MOVE -> scene.touchMove(x, y, time)
            MotionEvent.ACTION_UP -> scene.touchUp(time, false)
            MotionEvent.ACTION_CANCEL -> scene.touchUp(time, true)
        }
        return true
    }

    @RequiresApi(33)
    private class Light(private val density: Float) {
        private val shader = RuntimeShader(dropAgslShader())
        private val paint = Paint()
        private val layer = RenderNode("drop").apply { setUseCompositingLayer(true, null) }

        init {
            val clear = Bitmap.createBitmap(1, 1, Bitmap.Config.ARGB_8888)
            for (name in listOf("backdrop", "photo")) for (kind in listOf(name, name + "Soft")) input(kind, clear)
        }

        fun picture(name: String, image: Bitmap) {
            input(name, image)
            input(name + "Soft", DropPicture.soften(image))
        }

        private fun input(name: String, image: Bitmap) {
            val bitmap = BitmapShader(image, Shader.TileMode.CLAMP, Shader.TileMode.CLAMP)
            bitmap.filterMode = BitmapShader.FILTER_MODE_LINEAR
            shader.setInputShader(name, bitmap)
            shader.setFloatUniform(name + "Size", image.width.toFloat(), image.height.toFloat())
        }

        /** Draws on a smaller sheet, [detail] of the full size, and stretches that. */
        fun draw(canvas: Canvas, uniforms: FloatArray, width: Int, height: Int, detail: Float) {
            shader.setFloatUniform("u", uniforms)
            shader.setFloatUniform("density", density * detail)
            paint.shader = shader
            if (!canvas.isHardwareAccelerated || detail == 1f) return canvas.drawPaint(paint)
            layer.setPosition(0, 0, (width * detail).toInt() + 1, (height * detail).toInt() + 1)
            layer.beginRecording().drawPaint(paint)
            layer.endRecording()
            canvas.save()
            canvas.scale(1 / detail, 1 / detail)
            canvas.drawRenderNode(layer)
            canvas.restore()
        }
    }
}
