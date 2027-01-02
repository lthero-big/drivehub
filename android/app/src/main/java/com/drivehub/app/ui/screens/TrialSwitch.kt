/*
 * Adapted from the Folio Kit switch (Glisse).
 * https://github.com/0kzh/glisse/blob/main/LICENSE
 *
 * MIT License
 *
 * Copyright (c) 2026 Kelvin Zhang
 *
 * Permission is hereby granted, free of charge, to any person obtaining a copy
 * of this software and associated documentation files (the "Software"), to deal
 * in the Software without restriction, including without limitation the rights
 * to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
 * copies of the Software, and to permit persons to whom the Software is
 * furnished to do so, subject to the following conditions:
 *
 * The above copyright notice and this permission notice shall be included in all
 * copies or substantial portions of the Software.
 *
 * THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
 * IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
 * FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
 * AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
 * LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
 * OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
 * SOFTWARE.
 */
package com.drivehub.app.ui.screens

import android.graphics.Bitmap
import android.graphics.BlurMaskFilter
import android.graphics.Canvas
import android.graphics.ColorMatrix
import android.graphics.ColorMatrixColorFilter
import android.graphics.Path
import android.graphics.RectF
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.Shader
import android.graphics.SweepGradient
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.compositeOver
import androidx.core.graphics.ColorUtils
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.unit.dp
import com.drivehub.app.ui.theme.Dh
import kotlin.math.abs
import kotlin.math.sqrt

private fun motion(k: Float, damping: Float) =
    spring<Float>(damping / (2 * sqrt(k)), k, visibilityThreshold = .0005f)

private val travelSpring = motion(860f, 58f)
private val liftSpring = motion(1450f, 64f)

internal fun resistedPosition(raw: Float): Float {
    val bounded = raw.coerceIn(0f, 1f)
    return bounded + (raw - bounded) / 18f
}

// The enclosing toggleable owns keyboard, accessibility and taps outside the track.
@Composable
internal fun TrialSwitch(
    style: SwitchStyle,
    checked: Boolean,
    enabled: Boolean,
    focused: Boolean,
    onChange: (Boolean) -> Unit,
) {
    val change by rememberUpdatedState(onChange)
    var pressed by remember(checked, enabled, style) { mutableStateOf(false) }
    var drag by remember(checked, enabled, style) { mutableStateOf<Float?>(null) }
    val raw = drag ?: if (checked) 1f else 0f
    val position by animateFloatAsState(resistedPosition(raw), travelSpring, label = "travel")
    val fill by animateFloatAsState(if (raw > .5f) 1f else 0f, travelSpring, label = "fill")
    val lift by animateFloatAsState(if (pressed) 1f else 0f, liftSpring, label = "lift")
    val mono = style == SwitchStyle.Mono
    val dark = Dh.c.isDark
    val surface = Dh.c.surface
    val painter = remember(mono, dark, enabled, surface) { SwitchPainter(mono, dark, enabled, surface) }
    Canvas(Modifier.size(56.dp, 48.dp)
        .alpha(if (!enabled && !mono) .35f else 1f)
        .pointerInput(checked, enabled, style) {
            if (!enabled) return@pointerInput
            awaitEachGesture {
                val down = awaitFirstDown()
                down.consume()
                pressed = true
                try {
                    while (true) {
                        val p = awaitPointerEvent().changes.firstOrNull { it.id == down.id } ?: break
                        if (p.isConsumed) break
                        val delta = p.position - down.position
                        val dx = delta.x / density
                        val value = (if (checked) 1f else 0f) + dx / 24f
                        if (drag == null && abs(delta.y) > abs(delta.x) &&
                            abs(delta.y) >= viewConfiguration.touchSlop) break
                        if (drag != null || (abs(dx) >= 4 && abs(delta.x) >= abs(delta.y))) {
                            drag = value
                            p.consume()
                        }
                        if (!p.pressed) {
                            p.consume()
                            val inside = abs(p.position.x - size.width / 2f) <= 46.dp.toPx() &&
                                abs(p.position.y - size.height / 2f) <= 32.dp.toPx()
                            val next = if (drag != null) value > .5f else if (inside) !checked else checked
                            if (next != checked) change(next)
                            break
                        }
                    }
                } finally {
                    pressed = false
                    drag = null
                }
            }
        }) {
        painter.draw(drawContext.canvas.nativeCanvas, density, position, fill.coerceIn(0f, 1f), lift, focused)
    }
}

/** Draw in dp around the center of the 56 × 28 track. */
private class SwitchPainter(val mono: Boolean, val dark: Boolean, val enabled: Boolean, val surface: Color) {
    // CSS color-mix uses sRGB. Compose's color lerp interpolates in Oklab.
    private fun mix(a: Color, b: Color, fraction: Float) =
        Color(ColorUtils.blendARGB(a.toArgb(), b.toArgb(), fraction))

    private val paint = Paint(Paint.ANTI_ALIAS_FLAG)
    private fun tone(light: Long, night: Long) = Color(if (dark) night else light)
    private val accent = if (mono) tone(0xff111111, 0xfff3f3f3) else tone(0xff007aff, 0xff3ea6ff)
    private val off = tone(0xfff3f3f3, 0xff232323)
    private val line = tone(0xffebebeb, 0xff2e2e2e)
    private val base = tone(0x47787880, 0x70787880)
    private val green = tone(0xff34c759, 0xff30d158)
    private val rim = LinearGradient(-17.5f, -17.5f, 17.5f, 17.5f,
        intArrayOf(0xfaffffff.toInt(), 0x29ffffff, 0x0fffffff, 0xd6ffffff.toInt()),
        floatArrayOf(0f, .42f, .62f, 1f), Shader.TileMode.CLAMP)
    private val spectrum = SweepGradient(0f, 0f, intArrayOf(0x80ff4455.toInt(), 0x6bffcc00,
        0x8034c759.toInt(), 0x8c007aff.toInt(), 0x7aaf52de, 0x80ff4455.toInt()), null)
        .apply { setLocalMatrix(android.graphics.Matrix().apply { setRotate(20f) }) }

    private val thumb = Path().apply {
        addRoundRect(-19f, -16f, 19f, 16f, 16f, 16f, Path.Direction.CW)
    }

    // Cache the two blurred track endpoints on a software canvas (also works on API 26).
    // Only the flat card and track are behind this lens. No screen readback per frame.
    private val lensOff by lazy { backdrop(base.compositeOver(surface)) }
    private val lensOn by lazy { backdrop(green) }
    private val lensPaint = Paint(Paint.FILTER_BITMAP_FLAG).apply {
        colorFilter = ColorMatrixColorFilter(ColorMatrix().apply {
            setSaturation(1.9f)
            postConcat(ColorMatrix().apply { setScale(1.08f, 1.08f, 1.08f, 1f) })
        })
    }
    private val bounds = RectF(-48f, -30f, 48f, 30f)

    private fun backdrop(track: Color): Bitmap {
        val bitmap = Bitmap.createBitmap(288, 180, Bitmap.Config.ARGB_8888)
        val blur = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            color = track.toArgb()
            maskFilter = BlurMaskFilter(3f * 3f, BlurMaskFilter.Blur.NORMAL)
        }
        Canvas(bitmap).apply {
            drawColor(surface.toArgb())
            drawRoundRect(60f, 48f, 228f, 132f, 42f, 42f, blur)
        }
        return bitmap
    }

    private fun Canvas.pill(w: Float, h: Float, color: Color, stroke: Float = 0f, gradient: Shader? = null) {
        paint.color = color.toArgb()
        paint.shader = gradient
        paint.style = if (stroke > 0) Paint.Style.STROKE else Paint.Style.FILL
        paint.strokeWidth = stroke
        drawRoundRect(-w / 2, -h / 2, w / 2, h / 2, h / 2, h / 2, paint)
    }

    fun draw(canvas: Canvas, density: Float, x: Float, fill: Float, lift: Float, focused: Boolean) = with(canvas) {
        save()
        scale(density, density)
        translate(28f, 24f)
        if (enabled && focused) pill(64f, 36f, accent, 2f)
        if (mono) {
            pill(56f, 28f, if (enabled) mix(tone(0xffe4e4e4, 0xff3a3a3a), accent, fill) else off)
            pill(55f, 27f, if (enabled) mix(tone(0xffd6d6d6, 0xff4a4a4a), accent, fill) else line, 1f)
        } else {
            pill(56f, 28f, base)
            pill(55f, 27f, Color.Black.copy(alpha = .07f), 1f)
            pill(56f, 28f, green.copy(alpha = fill))
        }
        translate(24f * x - 12f, 0f)
        val scale = .68f + .27f * lift
        scale(scale, scale)
        val amount = lift.coerceIn(0f, 1f)
        if (mono) monoThumb(fill, amount) else glassThumb(fill, amount, scale, 24f * x - 12f)
        restore()
    }

    private fun Canvas.monoThumb(fill: Float, lift: Float) {
        val face = if (!enabled) tone(0xffffffff, 0xff1b1b1b)
            else mix(tone(0xffffffff, 0xfff3f3f3), tone(0xffffffff, 0xff111111), fill)
        if (enabled) paint.setShadowLayer(1.5f, 0f, 1f, if (dark) 0x66000000 else 0x3d000000)
        pill(38f, 32f, face)
        paint.clearShadowLayer()
        if (!dark && enabled) pill(38.5f, 32.5f, Color(0x14000000), .5f)
        if (!enabled) pill(39f, 33f, line, 1f)
        else if (lift > 0) pill(38f + lift, 32f + lift, tone(0xffcfcfcf, 0xff7a7a7a), lift)
    }

    private fun Canvas.glassThumb(fill: Float, lift: Float, scale: Float, offset: Float) {
        val white = Color.White
        save()
        clipOutPath(thumb)
        paint.setShadowLayer(6f, 0f, 4f, 0x3d0f172a)
        pill(38f, 32f, white)
        paint.setShadowLayer(1.5f, 0f, 1f, 0x1f0f172a)
        pill(38f, 32f, white)
        paint.clearShadowLayer()
        restore()
        if (lift > 0) {
            save()
            clipPath(thumb)
            scale(1 / scale, 1 / scale)
            translate(-offset, 0f)
            lensPaint.alpha = (255 * lift).toInt()
            if (fill < 1) drawBitmap(lensOff, null, bounds, lensPaint)
            lensPaint.alpha = (255 * lift * fill).toInt()
            if (fill > 0) drawBitmap(lensOn, null, bounds, lensPaint)
            restore()
            pill(38f, 32f, white.copy(alpha = .16f * lift))
            val band = mix(base, green, fill)
            pill(28f, 20f, band.copy(alpha = band.alpha * .52f * lift))
        }
        pill(38f, 32f, tone(0xffffffff, 0xfff8fafc).copy(alpha = 1 - .86f * lift))
        pill(36.7f, 30.7f, white.copy(alpha = .4f + .6f * lift), 1.3f, rim)
        pill(37.8f, 31.8f, white.copy(alpha = .6f * lift), .2f, spectrum)
    }
}
