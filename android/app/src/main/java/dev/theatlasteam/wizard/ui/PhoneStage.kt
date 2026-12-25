package dev.theatlasteam.wizard.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.displayCutoutPadding
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.filled.KeyboardArrowUp
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.theatlasteam.wizard.model.CachedRomInfo
import dev.theatlasteam.wizard.model.DevicePresetInfo
import dev.theatlasteam.wizard.model.DisplayMode
import dev.theatlasteam.wizard.model.MockupSpec
import dev.theatlasteam.wizard.model.mockupForModel
import dev.theatlasteam.wizard.ui.theme.WizardColors
import dev.theatlasteam.wizard.ui.theme.WizardMono
import java.util.Locale
import kotlin.math.min
import kotlin.math.roundToInt

private data class RectF(
    val x: Float,
    val y: Float,
    val w: Float,
    val h: Float,
)

private data class PhoneLayout(
    val phoneW: Float,
    val phoneH: Float,
    val cutout: RectF,
    val home: RectF,
    val mockup: MockupSpec?,
)

private fun parseAccentHex(hex: String?, fallback: Color = WizardColors.Accent): Color {
    if (hex.isNullOrBlank()) return fallback
    val clean = hex.trim().removePrefix("#")
    return try {
        when (clean.length) {
            6 -> Color(0xFF000000L or clean.toLong(16))
            8 -> Color(clean.toLong(16))
            else -> fallback
        }
    } catch (_: NumberFormatException) {
        fallback
    }
}

private fun blendColor(base: Color, tint: Color, tintWeight: Float): Color {
    val w = tintWeight.coerceIn(0f, 1f)
    val inv = 1f - w
    return Color(
        red = (base.red * inv + tint.red * w).coerceIn(0f, 1f),
        green = (base.green * inv + tint.green * w).coerceIn(0f, 1f),
        blue = (base.blue * inv + tint.blue * w).coerceIn(0f, 1f),
        alpha = 1f,
    )
}

private fun computePhoneLayout(
    mockup: MockupSpec?,
    fbAspect: Float,
    maxW: Float,
    maxH: Float,
): PhoneLayout {
    val safeMaxW = maxW.coerceAtLeast(160f)
    val safeMaxH = maxH.coerceAtLeast(240f)
    return if (mockup != null) {
        val ratio = mockup.width.toFloat() / mockup.height.toFloat()
        val phoneH: Float
        val phoneW: Float
        if (safeMaxW / safeMaxH > ratio) {
            phoneH = safeMaxH
            phoneW = phoneH * ratio
        } else {
            phoneW = safeMaxW
            phoneH = phoneW / ratio
        }
        val sx = phoneW / mockup.width.toFloat()
        val sy = phoneH / mockup.height.toFloat()
        PhoneLayout(
            phoneW = phoneW,
            phoneH = phoneH,
            cutout = RectF(
                x = mockup.screenX * sx,
                y = mockup.screenY * sy,
                w = mockup.screenWidth * sx,
                h = mockup.screenHeight * sy,
            ),
            home = RectF(
                x = mockup.homeX * sx,
                y = mockup.homeY * sy,
                w = mockup.homeWidth * sx,
                h = mockup.homeHeight * sy,
            ),
            mockup = mockup,
        )
    } else {
        // Exact proportional geometry matching the desktop fallback bezel for models without a
        // straight-on hardware photo (e.g. Galaxy Y GT-S5360, Core 2 SM-G355H, S3 Neo GT-I9301I).
        val aspect = fbAspect.coerceIn(0.45f, 0.9f)
        val unitW = 500f * aspect + 52f
        val unitH = 640f
        val scale = min(safeMaxW / unitW, safeMaxH / unitH)
        val screenH = 500f * scale
        val screenW = screenH * aspect
        val side = 26f * scale
        val top = 56f * scale
        val bottom = 84f * scale
        val phoneW = screenW + side * 2f
        val phoneH = screenH + top + bottom
        val homeW = (screenW * 0.34f).coerceIn(48f * scale, 96f * scale)
        val homeH = 24f * scale
        val homeCx = side + screenW * 0.5f
        val homeCy = top + screenH + bottom * 0.42f
        PhoneLayout(
            phoneW = phoneW,
            phoneH = phoneH,
            cutout = RectF(side, top, screenW, screenH),
            home = RectF(homeCx - homeW * 0.5f, homeCy - homeH * 0.5f, homeW, homeH),
            mockup = null,
        )
    }
}

private fun fitAspectRect(containerW: Float, containerH: Float, aspect: Float): RectF {
    val safeW = containerW.coerceAtLeast(1f)
    val safeH = containerH.coerceAtLeast(1f)
    val safeAspect = aspect.coerceIn(0.25f, 4f)
    val fitW: Float
    val fitH: Float
    if (safeAspect > safeW / safeH) {
        fitW = safeW
        fitH = safeW / safeAspect
    } else {
        fitH = safeH
        fitW = safeH * safeAspect
    }
    return RectF(
        x = (safeW - fitW) * 0.5f,
        y = (safeH - fitH) * 0.5f,
        w = fitW,
        h = fitH,
    )
}

@Composable
fun PhoneStage(
    activeModelCode: String,
    activePreset: DevicePresetInfo?,
    activeRom: CachedRomInfo?,
    frameState: FrameRenderState,
    isLive: Boolean,
    bootCompleted: Boolean,
    bootStage: String?,
    fps: Float,
    displayMode: Int,
    onTouch: (nx: Float, ny: Float, pressed: Boolean) -> Unit,
    onTapKey: (keyName: String) -> Unit,
    onEnterFullscreen: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val mockup = remember(activeModelCode) { mockupForModel(activeModelCode) }
    val currentOnTouch by rememberUpdatedState(onTouch)
    val currentOnTapKey by rememberUpdatedState(onTapKey)

    val fbAspect = remember(frameState.isLive, frameState.width, frameState.height, isLive, activeRom, activePreset) {
        when {
            frameState.width > 0 && frameState.height > 0 && (!isLive || frameState.isLive) ->
                frameState.width.toFloat() / frameState.height.toFloat()

            activeRom != null && activeRom.lcdWidth > 0 && activeRom.lcdHeight > 0 ->
                activeRom.lcdWidth.toFloat() / activeRom.lcdHeight.toFloat()

            activePreset != null && activePreset.screenWidth > 0 && activePreset.screenHeight > 0 ->
                activePreset.screenWidth.toFloat() / activePreset.screenHeight.toFloat()

            else -> 9f / 16f
        }
    }

    val badgeLabel = remember(isLive, bootCompleted, fps, displayMode) {
        when {
            isLive && bootCompleted && fps > 0f ->
                String.format(Locale.US, "LIVE • %.1f fps", fps)

            isLive && bootCompleted -> "LIVE"
            isLive -> "BOOTING"
            displayMode == DisplayMode.ODIN -> "ODIN"
            displayMode == DisplayMode.POWERED_OFF -> "OFF"
            else -> "STANDBY"
        }
    }

    val badgeColor = when {
        isLive && bootCompleted -> WizardColors.Success
        isLive -> WizardColors.Accent
        displayMode == DisplayMode.ODIN -> WizardColors.Accent
        else -> WizardColors.TextFaint
    }

    val modelTitle = activeRom?.modelName ?: activePreset?.name ?: activeModelCode

    Surface(
        modifier = modifier.fillMaxWidth(),
        shape = RoundedCornerShape(14.dp),
        color = WizardColors.Surface,
        border = androidx.compose.foundation.BorderStroke(1.dp, WizardColors.Border),
    ) {
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .background(
                    Brush.radialGradient(
                        colors = listOf(
                            Color(0xFF1B202C),
                            WizardColors.Surface,
                        ),
                    ),
                )
                .padding(horizontal = 12.dp, vertical = 14.dp),
        ) {
            // Centered hardware phone mockup / procedural bezel
            BoxWithConstraints(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(top = 26.dp, bottom = if (isLive && !bootCompleted) 26.dp else 4.dp),
                contentAlignment = Alignment.Center,
            ) {
                val targetHeight = 408.dp
                val maxWidthDp = maxWidth
                val layout = remember(mockup, fbAspect, maxWidthDp, targetHeight) {
                    computePhoneLayout(
                        mockup = mockup,
                        fbAspect = fbAspect,
                        maxW = maxWidthDp.value,
                        maxH = targetHeight.value,
                    )
                }

                val phoneWidthDp = layout.phoneW.dp
                val phoneHeightDp = layout.phoneH.dp

                val cutout = layout.cutout
                val fitted = remember(cutout, fbAspect) {
                    val inner = fitAspectRect(cutout.w, cutout.h, fbAspect)
                    RectF(
                        x = cutout.x + inner.x,
                        y = cutout.y + inner.y,
                        w = inner.w,
                        h = inner.h,
                    )
                }

                Box(
                    modifier = Modifier.size(phoneWidthDp, phoneHeightDp),
                ) {
                    // 1) Hardware chassis: authentic straight-on mockup or procedural Pebble Blue bezel
                    if (layout.mockup != null) {
                        Image(
                            painter = painterResource(id = layout.mockup.drawableRes),
                            contentDescription = "$modelTitle hardware frame",
                            contentScale = ContentScale.Fit,
                            modifier = Modifier.fillMaxSize(),
                        )
                    } else {
                        val bezelTint = if (activeModelCode.equals("SM-G355H", ignoreCase = true)) {
                            Color(0xFF4D6786)
                        } else {
                            parseAccentHex(activePreset?.accentHex)
                        }
                        val bodyColor = blendColor(WizardColors.BezelPebble, bezelTint, 0.28f)
                        ProceduralSamsungBezel(
                            bodyColor = bodyColor,
                            cutout = layout.cutout,
                            home = layout.home,
                            cornerRadius = (layout.phoneH * 0.075f).dp,
                            modifier = Modifier.fillMaxSize(),
                        )
                    }

                    // 2) Obsidian screen glass cutout (blank when frameState.imageBitmap == null)
                    Box(
                        modifier = Modifier
                            .offset(x = cutout.x.dp, y = cutout.y.dp)
                            .size(cutout.w.dp, cutout.h.dp)
                            .clip(RoundedCornerShape(3.dp))
                            .background(Color(0xFF040507)),
                    )

                    // 3) Double-buffered live/static framebuffer with exact aspect ratio & touch forwarding
                    val bmp = frameState.imageBitmap?.takeIf { !isLive || frameState.isLive }
                    Box(
                        modifier = Modifier
                            .offset(x = fitted.x.dp, y = fitted.y.dp)
                            .size(fitted.w.dp, fitted.h.dp)
                            .clip(RoundedCornerShape(2.dp))
                            .then(
                                if (isLive) {
                                    Modifier.pointerInput(isLive) {
                                        awaitEachGesture {
                                            val down = awaitFirstDown(requireUnconsumed = false)
                                            down.consume()
                                            val wPx = size.width.coerceAtLeast(1).toFloat()
                                            val hPx = size.height.coerceAtLeast(1).toFloat()
                                            var lastX = (down.position.x / wPx).coerceIn(0f, 1f)
                                            var lastY = (down.position.y / hPx).coerceIn(0f, 1f)
                                            currentOnTouch(lastX, lastY, true)
                                            try {
                                                while (true) {
                                                    val event = awaitPointerEvent()
                                                    val active = event.changes.firstOrNull { it.id == down.id }
                                                        ?: event.changes.firstOrNull { it.pressed }
                                                    if (active == null || !active.pressed) {
                                                        active?.consume()
                                                        break
                                                    }
                                                    active.consume()
                                                    val nx = (active.position.x / wPx).coerceIn(0f, 1f)
                                                    val ny = (active.position.y / hPx).coerceIn(0f, 1f)
                                                    if (nx != lastX || ny != lastY) {
                                                        lastX = nx
                                                        lastY = ny
                                                        currentOnTouch(lastX, lastY, true)
                                                    }
                                                }
                                            } finally {
                                                currentOnTouch(lastX, lastY, false)
                                            }
                                        }
                                    }
                                } else {
                                    Modifier
                                },
                            ),
                    ) {
                        if (bmp != null) {
                            Canvas(modifier = Modifier.fillMaxSize()) {
                                val dstW = size.width.roundToInt().coerceAtLeast(1)
                                val dstH = size.height.roundToInt().coerceAtLeast(1)
                                drawImage(
                                    image = bmp,
                                    dstOffset = IntOffset.Zero,
                                    dstSize = IntSize(dstW, dstH),
                                    filterQuality = FilterQuality.Low,
                                )
                            }
                        }
                    }

                    // 4) Calibrated physical Home button hitbox on mockup or procedural bezel
                    val homePadX = layout.home.w * 0.14f
                    val homePadY = (layout.home.h * 0.45f).coerceAtLeast(5f)
                    val hitHomeX = (layout.home.x - homePadX).coerceAtLeast(0f)
                    val hitHomeY = (layout.home.y - homePadY).coerceAtLeast(0f)
                    val hitHomeW = (layout.home.w + homePadX * 2f)
                        .coerceAtMost(layout.phoneW - hitHomeX)
                    val hitHomeH = (layout.home.h + homePadY * 2f)
                        .coerceAtLeast(28f)
                        .coerceAtMost(layout.phoneH - hitHomeY)

                    BezelKeyHitbox(
                        description = "Home button",
                        x = hitHomeX.dp,
                        y = hitHomeY.dp,
                        w = hitHomeW.dp,
                        h = hitHomeH.dp,
                        cornerRadius = (hitHomeH * 0.45f).dp,
                        onClick = { currentOnTapKey("HOME") },
                    )

                    // Subtle capacitive Menu / Back hitboxes flanking Home on classic Samsung bezels
                    val homeCy = layout.home.y + layout.home.h * 0.5f
                    val capH = hitHomeH
                    val capY = (homeCy - capH * 0.5f).coerceAtLeast(0f)
                        .coerceAtMost((layout.phoneH - capH).coerceAtLeast(0f))
                    val capMaxW = (cutout.w * 0.24f).coerceIn(30f, 64f)
                    val leftSpace = (hitHomeX - cutout.x).coerceAtLeast(0f)
                    val rightStart = hitHomeX + hitHomeW
                    val rightSpace = ((cutout.x + cutout.w) - rightStart).coerceAtLeast(0f)
                    if (leftSpace >= 22f) {
                        val w = min(capMaxW, leftSpace - 2f)
                        val x = (cutout.x + leftSpace * 0.5f - w * 0.5f).coerceAtLeast(0f)
                        BezelKeyHitbox(
                            description = "Menu key",
                            x = x.dp,
                            y = capY.dp,
                            w = w.dp,
                            h = capH.dp,
                            cornerRadius = 8.dp,
                            onClick = { currentOnTapKey("MENU") },
                        )
                    }
                    if (rightSpace >= 22f) {
                        val w = min(capMaxW, rightSpace - 2f)
                        val x = (rightStart + rightSpace * 0.5f - w * 0.5f)
                            .coerceAtMost((layout.phoneW - w).coerceAtLeast(0f))
                        BezelKeyHitbox(
                            description = "Back key",
                            x = x.dp,
                            y = capY.dp,
                            w = w.dp,
                            h = capH.dp,
                            cornerRadius = 8.dp,
                            onClick = { currentOnTapKey("BACK") },
                        )
                    }
                }
            }

            // Top-left subtle model & live indicator pill
            Row(
                modifier = Modifier
                    .align(Alignment.TopStart)
                    .clip(RoundedCornerShape(999.dp))
                    .background(Color(0xB80D0E12))
                    .border(1.dp, WizardColors.Border, RoundedCornerShape(999.dp))
                    .padding(horizontal = 9.dp, vertical = 4.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Box(
                    modifier = Modifier
                        .size(6.dp)
                        .clip(CircleShape)
                        .background(badgeColor),
                )
                Text(
                    text = activeModelCode,
                    style = MaterialTheme.typography.labelMedium.copy(
                        fontFamily = WizardMono,
                        color = WizardColors.TextPrimary,
                        fontWeight = FontWeight.SemiBold,
                    ),
                    maxLines = 1,
                )
                Text(
                    text = badgeLabel,
                    style = MaterialTheme.typography.labelSmall.copy(
                        color = badgeColor,
                        fontWeight = FontWeight.SemiBold,
                    ),
                    maxLines = 1,
                )
            }

            // Top-right fullscreen expand button when live
            if (isLive) {
                Box(
                    modifier = Modifier
                        .align(Alignment.TopEnd)
                        .size(32.dp)
                        .clip(RoundedCornerShape(9.dp))
                        .background(Color(0xCC13151B))
                        .border(1.dp, WizardColors.Border, RoundedCornerShape(9.dp))
                        .clickable(
                            role = Role.Button,
                            onClickLabel = "Enter fullscreen",
                            onClick = onEnterFullscreen,
                        )
                        .semantics { contentDescription = "Expand fullscreen" },
                    contentAlignment = Alignment.Center,
                ) {
                    FullscreenIcon(
                        color = WizardColors.TextPrimary,
                        exit = false,
                        modifier = Modifier.size(16.dp),
                    )
                }
            }

            // Subtle translucent boot stage pill overlay while booting live
            AnimatedVisibility(
                visible = isLive && !bootCompleted,
                enter = fadeIn(),
                exit = fadeOut(),
                modifier = Modifier
                    .align(Alignment.BottomCenter)
                    .padding(bottom = 2.dp),
            ) {
                BootStagePill(stage = bootStage)
            }
        }
    }
}

@Composable
private fun ProceduralSamsungBezel(
    bodyColor: Color,
    cutout: RectF,
    home: RectF,
    cornerRadius: Dp,
    modifier: Modifier = Modifier,
) {
    val highlight = blendColor(bodyColor, Color.White, 0.14f)
    val shadowEdge = blendColor(bodyColor, Color.Black, 0.25f)
    Box(
        modifier = modifier
            .shadow(elevation = 16.dp, shape = RoundedCornerShape(cornerRadius), clip = false)
            .clip(RoundedCornerShape(cornerRadius))
            .background(
                Brush.verticalGradient(
                    colors = listOf(highlight, bodyColor, shadowEdge),
                ),
            )
            .border(
                width = 1.5.dp,
                color = WizardColors.BezelRim.copy(alpha = 0.85f),
                shape = RoundedCornerShape(cornerRadius),
            ),
    ) {
        Canvas(modifier = Modifier.fillMaxSize()) {
            val sx = size.width / (cutout.w + cutout.x * 2f).coerceAtLeast(1f)
            // Earpiece speaker grille centered above cutout
            val speakerW = (cutout.w * 0.26f) * sx
            val speakerH = (4.5f * sx).coerceAtLeast(3.dp.toPx())
            val speakerX = (size.width - speakerW) * 0.5f
            val speakerY = (cutout.y * 0.44f) * sx - speakerH * 0.5f
            drawRoundRect(
                color = Color(0xFF0A0D12),
                topLeft = Offset(speakerX, speakerY),
                size = Size(speakerW, speakerH),
                cornerRadius = CornerRadius(speakerH * 0.5f, speakerH * 0.5f),
            )
            drawRoundRect(
                color = WizardColors.BezelRim.copy(alpha = 0.32f),
                topLeft = Offset(speakerX, speakerY),
                size = Size(speakerW, speakerH),
                cornerRadius = CornerRadius(speakerH * 0.5f, speakerH * 0.5f),
                style = Stroke(width = 0.8.dp.toPx()),
            )

            // Front camera lens & proximity sensor dots
            val sensorY = speakerY + speakerH * 0.5f
            val camR = (3.2f * sx).coerceAtLeast(2.2.dp.toPx())
            drawCircle(
                color = Color(0xFF0A0E16),
                radius = camR,
                center = Offset(speakerX + speakerW + camR * 4.2f, sensorY),
            )
            drawCircle(
                color = Color(0xFF2B4366),
                radius = camR * 0.45f,
                center = Offset(speakerX + speakerW + camR * 4.2f, sensorY),
            )
            drawCircle(
                color = Color(0xFF0B0E14),
                radius = camR * 0.65f,
                center = Offset(speakerX - camR * 3.2f, sensorY),
            )

            // Tactile physical Home button pill below cutout
            val hx = home.x * sx
            val hy = home.y * sx
            val hw = home.w * sx
            val hh = home.h * sx
            val hr = hh * 0.48f
            drawRoundRect(
                color = Color(0xFF0E131B),
                topLeft = Offset(hx, hy),
                size = Size(hw, hh),
                cornerRadius = CornerRadius(hr, hr),
            )
            drawRoundRect(
                color = WizardColors.BezelRim.copy(alpha = 0.7f),
                topLeft = Offset(hx, hy),
                size = Size(hw, hh),
                cornerRadius = CornerRadius(hr, hr),
                style = Stroke(width = 1.2.dp.toPx()),
            )

            // Subtle capacitive indicator ticks flanking Home
            val capY = hy + hh * 0.5f
            val tickColor = Color.White.copy(alpha = 0.22f)
            val tickStroke = 1.2.dp.toPx()
            val menuX = (cutout.x + cutout.w * 0.16f) * sx
            drawLine(
                color = tickColor,
                start = Offset(menuX - 6.dp.toPx(), capY - 2.dp.toPx()),
                end = Offset(menuX + 6.dp.toPx(), capY - 2.dp.toPx()),
                strokeWidth = tickStroke,
                cap = StrokeCap.Round,
            )
            drawLine(
                color = tickColor,
                start = Offset(menuX - 6.dp.toPx(), capY + 2.dp.toPx()),
                end = Offset(menuX + 6.dp.toPx(), capY + 2.dp.toPx()),
                strokeWidth = tickStroke,
                cap = StrokeCap.Round,
            )
            val backX = (cutout.x + cutout.w * 0.84f) * sx
            drawLine(
                color = tickColor,
                start = Offset(backX - 5.dp.toPx(), capY),
                end = Offset(backX + 5.dp.toPx(), capY),
                strokeWidth = tickStroke,
                cap = StrokeCap.Round,
            )
            drawLine(
                color = tickColor,
                start = Offset(backX - 5.dp.toPx(), capY),
                end = Offset(backX - 1.dp.toPx(), capY - 3.5.dp.toPx()),
                strokeWidth = tickStroke,
                cap = StrokeCap.Round,
            )
            drawLine(
                color = tickColor,
                start = Offset(backX - 5.dp.toPx(), capY),
                end = Offset(backX - 1.dp.toPx(), capY + 3.5.dp.toPx()),
                strokeWidth = tickStroke,
                cap = StrokeCap.Round,
            )

            // Recessed glass rim around screen cutout
            drawRoundRect(
                color = Color.Black.copy(alpha = 0.55f),
                topLeft = Offset(cutout.x * sx - 1f, cutout.y * sx - 1f),
                size = Size(cutout.w * sx + 2f, cutout.h * sx + 2f),
                cornerRadius = CornerRadius(3.dp.toPx(), 3.dp.toPx()),
                style = Stroke(width = 1.5.dp.toPx()),
            )
        }
    }
}

@Composable
private fun BezelKeyHitbox(
    description: String,
    x: Dp,
    y: Dp,
    w: Dp,
    h: Dp,
    cornerRadius: Dp,
    onClick: () -> Unit,
) {
    val interactionSource = remember { MutableInteractionSource() }
    val pressed by interactionSource.collectIsPressedAsState()
    Box(
        modifier = Modifier
            .offset(x = x, y = y)
            .size(w, h)
            .clip(RoundedCornerShape(cornerRadius))
            .background(if (pressed) Color.White.copy(alpha = 0.18f) else Color.Transparent)
            .clickable(
                interactionSource = interactionSource,
                indication = null,
                role = Role.Button,
                onClickLabel = description,
                onClick = onClick,
            )
            .semantics { contentDescription = description },
    )
}

@Composable
private fun BootStagePill(stage: String?, modifier: Modifier = Modifier) {
    Row(
        modifier = modifier
            .clip(RoundedCornerShape(999.dp))
            .background(Color(0xD90D0E12))
            .border(1.dp, WizardColors.Accent.copy(alpha = 0.45f), RoundedCornerShape(999.dp))
            .padding(horizontal = 10.dp, vertical = 5.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(7.dp),
    ) {
        CircularProgressIndicator(
            modifier = Modifier.size(11.dp),
            strokeWidth = 1.7.dp,
            color = WizardColors.Accent,
            trackColor = WizardColors.Border,
        )
        Text(
            text = stage?.takeIf { it.isNotBlank() } ?: "Starting Android…",
            style = MaterialTheme.typography.labelMedium.copy(color = WizardColors.TextPrimary),
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@Composable
fun FullscreenTouchWizOverlay(
    frameState: FrameRenderState,
    bootCompleted: Boolean,
    bootStage: String?,
    fps: Float,
    onTouch: (nx: Float, ny: Float, pressed: Boolean) -> Unit,
    onTapKey: (keyName: String) -> Unit,
    onExitFullscreen: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val currentOnTouch by rememberUpdatedState(onTouch)
    var controlsExpanded by rememberSaveable { mutableStateOf(true) }

    Box(
        modifier = modifier
            .fillMaxSize()
            .background(Color.Black)
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
                onClick = {},
            )
            .systemBarsPadding()
            .displayCutoutPadding(),
    ) {
        BoxWithConstraints(
            modifier = Modifier
                .fillMaxSize()
                .padding(bottom = if (controlsExpanded) 68.dp else 44.dp),
            contentAlignment = Alignment.Center,
        ) {
            val bmp = frameState.imageBitmap?.takeIf { frameState.isLive }
            val aspect = if (frameState.isLive && frameState.width > 0 && frameState.height > 0) {
                frameState.width.toFloat() / frameState.height.toFloat()
            } else if (bmp != null && bmp.width > 0 && bmp.height > 0) {
                bmp.width.toFloat() / bmp.height.toFloat()
            } else {
                9f / 16f
            }
            val fit = fitAspectRect(maxWidth.value, maxHeight.value, aspect)

            Box(
                modifier = Modifier
                    .size(fit.w.dp, fit.h.dp)
                    .background(Color.Black)
                    .pointerInput(Unit) {
                        awaitEachGesture {
                            val down = awaitFirstDown(requireUnconsumed = false)
                            down.consume()
                            val wPx = size.width.coerceAtLeast(1).toFloat()
                            val hPx = size.height.coerceAtLeast(1).toFloat()
                            var lastX = (down.position.x / wPx).coerceIn(0f, 1f)
                            var lastY = (down.position.y / hPx).coerceIn(0f, 1f)
                            currentOnTouch(lastX, lastY, true)
                            try {
                                while (true) {
                                    val event = awaitPointerEvent()
                                    val active = event.changes.firstOrNull { it.id == down.id }
                                        ?: event.changes.firstOrNull { it.pressed }
                                    if (active == null || !active.pressed) {
                                        active?.consume()
                                        break
                                    }
                                    active.consume()
                                    val nx = (active.position.x / wPx).coerceIn(0f, 1f)
                                    val ny = (active.position.y / hPx).coerceIn(0f, 1f)
                                    if (nx != lastX || ny != lastY) {
                                        lastX = nx
                                        lastY = ny
                                        currentOnTouch(lastX, lastY, true)
                                    }
                                }
                            } finally {
                                currentOnTouch(lastX, lastY, false)
                            }
                        }
                    },
            ) {
                if (bmp != null) {
                    Canvas(modifier = Modifier.fillMaxSize()) {
                        val dstW = size.width.roundToInt().coerceAtLeast(1)
                        val dstH = size.height.roundToInt().coerceAtLeast(1)
                        drawImage(
                            image = bmp,
                            dstOffset = IntOffset.Zero,
                            dstSize = IntSize(dstW, dstH),
                            filterQuality = FilterQuality.Low,
                        )
                    }
                }
            }

            if (!bootCompleted) {
                BootStagePill(
                    stage = bootStage,
                    modifier = Modifier
                        .align(Alignment.TopCenter)
                        .padding(top = 10.dp),
                )
            } else if (fps > 0f && controlsExpanded) {
                Box(
                    modifier = Modifier
                        .align(Alignment.TopEnd)
                        .padding(top = 8.dp, end = 10.dp)
                        .clip(RoundedCornerShape(999.dp))
                        .background(Color(0x990D0E12))
                        .border(1.dp, WizardColors.Border, RoundedCornerShape(999.dp))
                        .padding(horizontal = 8.dp, vertical = 3.dp),
                ) {
                    Text(
                        text = String.format(Locale.US, "%.1f fps", fps),
                        style = MaterialTheme.typography.labelSmall.copy(
                            fontFamily = WizardMono,
                            color = WizardColors.Success,
                        ),
                    )
                }
            }
        }

        // Collapsible bottom hardware-key bar
        Box(
            modifier = Modifier
                .align(Alignment.BottomCenter)
                .fillMaxWidth()
                .padding(horizontal = 10.dp, vertical = 8.dp),
            contentAlignment = Alignment.BottomCenter,
        ) {
            AnimatedVisibility(
                visible = controlsExpanded,
                enter = slideInVertically(initialOffsetY = { it / 2 }) + fadeIn(),
                exit = slideOutVertically(targetOffsetY = { it / 2 }) + fadeOut(),
            ) {
                Surface(
                    shape = RoundedCornerShape(14.dp),
                    color = Color(0xE613151B),
                    border = androidx.compose.foundation.BorderStroke(1.dp, WizardColors.Border),
                ) {
                    Row(
                        modifier = Modifier
                            .horizontalScroll(rememberScrollState())
                            .padding(horizontal = 8.dp, vertical = 6.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(5.dp),
                    ) {
                        FullscreenBarKey(label = "Menu", onClick = { onTapKey("MENU") })
                        FullscreenBarKey(label = "Home", onClick = { onTapKey("HOME") })
                        FullscreenBarKey(label = "Back", onClick = { onTapKey("BACK") })
                        FullscreenBarKey(label = "Vol+", onClick = { onTapKey("VOL+") })
                        FullscreenBarKey(label = "Vol−", onClick = { onTapKey("VOL-") })
                        FullscreenBarKey(label = "Power", onClick = { onTapKey("POWER") })
                        Spacer(
                            modifier = Modifier
                                .width(1.dp)
                                .height(22.dp)
                                .background(WizardColors.Border),
                        )
                        FullscreenBarKey(
                            label = "Exit",
                            accent = WizardColors.Danger,
                            onClick = onExitFullscreen,
                        )
                        Box(
                            modifier = Modifier
                                .size(34.dp)
                                .clip(RoundedCornerShape(8.dp))
                                .background(WizardColors.SurfaceVariant)
                                .border(1.dp, WizardColors.Border, RoundedCornerShape(8.dp))
                                .clickable(
                                    role = Role.Button,
                                    onClickLabel = "Hide controls",
                                    onClick = { controlsExpanded = false },
                                ),
                            contentAlignment = Alignment.Center,
                        ) {
                            Icon(
                                imageVector = Icons.Default.KeyboardArrowDown,
                                contentDescription = "Hide controls",
                                tint = WizardColors.TextMuted,
                                modifier = Modifier.size(18.dp),
                            )
                        }
                    }
                }
            }

            AnimatedVisibility(
                visible = !controlsExpanded,
                enter = fadeIn(),
                exit = fadeOut(),
            ) {
                Row(
                    modifier = Modifier
                        .clip(RoundedCornerShape(999.dp))
                        .background(Color(0xCC13151B))
                        .border(1.dp, WizardColors.Border, RoundedCornerShape(999.dp))
                        .padding(horizontal = 4.dp, vertical = 2.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(2.dp),
                ) {
                    Row(
                        modifier = Modifier
                            .clip(RoundedCornerShape(999.dp))
                            .clickable(onClick = { controlsExpanded = true })
                            .padding(horizontal = 10.dp, vertical = 5.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(4.dp),
                    ) {
                        Icon(
                            imageVector = Icons.Default.KeyboardArrowUp,
                            contentDescription = "Show keys",
                            tint = WizardColors.TextPrimary,
                            modifier = Modifier.size(15.dp),
                        )
                        Text(
                            text = "Keys",
                            style = MaterialTheme.typography.labelMedium.copy(
                                color = WizardColors.TextPrimary,
                            ),
                        )
                    }
                    Box(
                        modifier = Modifier
                            .size(26.dp)
                            .clip(CircleShape)
                            .clickable(onClick = onExitFullscreen),
                        contentAlignment = Alignment.Center,
                    ) {
                        Icon(
                            imageVector = Icons.Default.Close,
                            contentDescription = "Exit fullscreen",
                            tint = WizardColors.TextMuted,
                            modifier = Modifier.size(14.dp),
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun FullscreenBarKey(
    label: String,
    accent: Color = WizardColors.TextPrimary,
    onClick: () -> Unit,
) {
    Box(
        modifier = Modifier
            .height(34.dp)
            .clip(RoundedCornerShape(8.dp))
            .background(WizardColors.SurfaceVariant)
            .border(
                width = 1.dp,
                color = if (accent == WizardColors.Danger) {
                    WizardColors.Danger.copy(alpha = 0.45f)
                } else {
                    WizardColors.Border
                },
                shape = RoundedCornerShape(8.dp),
            )
            .clickable(role = Role.Button, onClick = onClick)
            .padding(horizontal = 10.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text = label,
            style = MaterialTheme.typography.labelMedium.copy(
                color = accent,
                fontWeight = FontWeight.SemiBold,
                fontSize = 11.sp,
            ),
            maxLines = 1,
        )
    }
}

@Composable
internal fun FullscreenIcon(
    color: Color,
    exit: Boolean,
    modifier: Modifier = Modifier,
) {
    Canvas(modifier = modifier) {
        val w = size.width
        val h = size.height
        val pad = w * 0.14f
        val arm = w * 0.25f
        val stroke = Stroke(width = 1.7.dp.toPx(), cap = StrokeCap.Round)
        if (!exit) {
            // Top-left
            drawLine(color, Offset(pad, pad + arm), Offset(pad, pad), stroke.width, stroke.cap)
            drawLine(color, Offset(pad, pad), Offset(pad + arm, pad), stroke.width, stroke.cap)
            // Top-right
            drawLine(color, Offset(w - pad - arm, pad), Offset(w - pad, pad), stroke.width, stroke.cap)
            drawLine(color, Offset(w - pad, pad), Offset(w - pad, pad + arm), stroke.width, stroke.cap)
            // Bottom-left
            drawLine(color, Offset(pad, h - pad - arm), Offset(pad, h - pad), stroke.width, stroke.cap)
            drawLine(color, Offset(pad, h - pad), Offset(pad + arm, h - pad), stroke.width, stroke.cap)
            // Bottom-right
            drawLine(color, Offset(w - pad - arm, h - pad), Offset(w - pad, h - pad), stroke.width, stroke.cap)
            drawLine(color, Offset(w - pad, h - pad), Offset(w - pad, h - pad - arm), stroke.width, stroke.cap)
        } else {
            val inner = w * 0.36f
            // Inward corners
            drawLine(color, Offset(pad, inner), Offset(inner, inner), stroke.width, stroke.cap)
            drawLine(color, Offset(inner, inner), Offset(inner, pad), stroke.width, stroke.cap)
            drawLine(color, Offset(w - pad, inner), Offset(w - inner, inner), stroke.width, stroke.cap)
            drawLine(color, Offset(w - inner, inner), Offset(w - inner, pad), stroke.width, stroke.cap)
            drawLine(color, Offset(pad, h - inner), Offset(inner, h - inner), stroke.width, stroke.cap)
            drawLine(color, Offset(inner, h - inner), Offset(inner, h - pad), stroke.width, stroke.cap)
            drawLine(color, Offset(w - pad, h - inner), Offset(w - inner, h - inner), stroke.width, stroke.cap)
            drawLine(color, Offset(w - inner, h - inner), Offset(w - inner, h - pad), stroke.width, stroke.cap)
        }
    }
}
