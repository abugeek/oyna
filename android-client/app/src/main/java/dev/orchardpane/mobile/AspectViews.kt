package dev.orchardpane.mobile

import android.content.Context
import android.view.SurfaceView
import android.view.TextureView
import kotlin.math.max

/** 16:9 SurfaceView that letterboxes inside the activity. */
internal class AspectSurfaceView(context: Context) : SurfaceView(context) {
    init {
        isFocusable = true
        isFocusableInTouchMode = true
    }

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        var width = MeasureSpec.getSize(widthMeasureSpec)
        var height = MeasureSpec.getSize(heightMeasureSpec)
        if (width * 9 > height * 16) {
            width = height * 16 / 9
        } else {
            height = width * 9 / 16
        }
        setMeasuredDimension(max(1, width), max(1, height))
    }

    override fun performClick(): Boolean {
        super.performClick()
        return true
    }
}

/** 16:9 TextureView that letterboxes inside the activity. */
internal class AspectTextureView(context: Context) : TextureView(context) {
    init {
        isFocusable = true
        isFocusableInTouchMode = true
    }

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        var width = MeasureSpec.getSize(widthMeasureSpec)
        var height = MeasureSpec.getSize(heightMeasureSpec)
        if (width * 9 > height * 16) {
            width = height * 16 / 9
        } else {
            height = width * 9 / 16
        }
        setMeasuredDimension(max(1, width), max(1, height))
    }

    override fun performClick(): Boolean {
        super.performClick()
        return true
    }
}
