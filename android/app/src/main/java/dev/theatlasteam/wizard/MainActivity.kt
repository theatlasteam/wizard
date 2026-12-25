package dev.theatlasteam.wizard

import android.graphics.Color as AndroidColor
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.NavigationBarItemDefaults
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import dev.theatlasteam.wizard.model.WizardTab
import dev.theatlasteam.wizard.ui.ConsoleScreen
import dev.theatlasteam.wizard.ui.EmulatorScreen
import dev.theatlasteam.wizard.ui.FullscreenTouchWizOverlay
import dev.theatlasteam.wizard.ui.InspectorScreen
import dev.theatlasteam.wizard.ui.WizardUiState
import dev.theatlasteam.wizard.ui.WizardViewModel
import dev.theatlasteam.wizard.ui.theme.WizardColors
import dev.theatlasteam.wizard.ui.theme.WizardMono
import dev.theatlasteam.wizard.ui.theme.WizardTheme
import java.util.Locale

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge(
            statusBarStyle = SystemBarStyle.dark(AndroidColor.TRANSPARENT),
            navigationBarStyle = SystemBarStyle.dark(AndroidColor.TRANSPARENT),
        )

        setContent {
            WizardTheme {
                val wizardViewModel: WizardViewModel = viewModel()
                val uiState by wizardViewModel.uiState.collectAsStateWithLifecycle()
                val logs by wizardViewModel.logs.collectAsStateWithLifecycle()
                val frameState by wizardViewModel.frameState.collectAsStateWithLifecycle()

                LaunchedEffect(Unit) {
                    wizardViewModel.initialize(applicationContext)
                }

                LaunchedEffect(uiState.snapshot.vm.running, uiState.fullscreen) {
                    if (!uiState.snapshot.vm.running && uiState.fullscreen) {
                        wizardViewModel.setFullscreen(false)
                    }
                }

                val importLauncher = rememberLauncherForActivityResult(
                    contract = ActivityResultContracts.OpenDocument(),
                ) { uri ->
                    if (uri != null) {
                        wizardViewModel.importFirmwareUri(this@MainActivity, uri)
                    }
                }

                val launchImport = {
                    importLauncher.launch(arrayOf("*/*"))
                }

                val showFullscreen = uiState.fullscreen && uiState.snapshot.vm.running

                BackHandler(enabled = showFullscreen) {
                    wizardViewModel.setFullscreen(false)
                }

                Box(
                    modifier = Modifier
                        .fillMaxSize()
                        .background(WizardColors.Page),
                ) {
                    Scaffold(
                        modifier = Modifier.fillMaxSize(),
                        containerColor = WizardColors.Page,
                        topBar = {
                            WizardStudioTopBar(
                                uiState = uiState,
                                onPrimaryAction = {
                                    when {
                                        uiState.snapshot.vm.running -> wizardViewModel.stopVm()
                                        uiState.snapshot.preparing.active -> Unit
                                        else -> wizardViewModel.bootActive()
                                    }
                                },
                            )
                        },
                        bottomBar = {
                            WizardNavigationBar(
                                activeTab = uiState.activeTab,
                                onSelectTab = { wizardViewModel.selectTab(it) },
                            )
                        },
                    ) { innerPadding ->
                        AnimatedContent(
                            targetState = uiState.activeTab,
                            transitionSpec = {
                                fadeIn(animationSpec = tween(140)) togetherWith
                                    fadeOut(animationSpec = tween(110))
                            },
                            label = "wizard_tab_content",
                            modifier = Modifier
                                .fillMaxSize()
                                .padding(innerPadding),
                        ) { tab ->
                            when (tab) {
                                WizardTab.EMULATOR -> EmulatorScreen(
                                    uiState = uiState,
                                    frameState = frameState,
                                    viewModel = wizardViewModel,
                                    onImportClick = launchImport,
                                    modifier = Modifier.fillMaxSize(),
                                )

                                WizardTab.FIRMWARE -> InspectorScreen(
                                    uiState = uiState,
                                    viewModel = wizardViewModel,
                                    onImportClick = launchImport,
                                    modifier = Modifier.fillMaxSize(),
                                )

                                WizardTab.CONSOLE -> ConsoleScreen(
                                    uiState = uiState,
                                    logs = logs,
                                    viewModel = wizardViewModel,
                                    modifier = Modifier.fillMaxSize(),
                                )
                            }
                        }
                    }

                    if (showFullscreen) {
                        FullscreenTouchWizOverlay(
                            frameState = frameState,
                            bootCompleted = uiState.snapshot.vm.bootCompleted,
                            bootStage = uiState.snapshot.vm.bootStage,
                            fps = uiState.snapshot.vm.fps,
                            onTouch = { nx, ny, pressed ->
                                wizardViewModel.sendTouch(nx, ny, pressed)
                            },
                            onTapKey = { key -> wizardViewModel.tapKey(key) },
                            onExitFullscreen = { wizardViewModel.setFullscreen(false) },
                            modifier = Modifier.fillMaxSize(),
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun WizardStudioTopBar(
    uiState: WizardUiState,
    onPrimaryAction: () -> Unit,
) {
    val vm = uiState.snapshot.vm
    val preparing = uiState.snapshot.preparing

    val statusDotColor = when {
        vm.running && vm.bootCompleted -> WizardColors.Success
        vm.running || preparing.active -> WizardColors.Accent
        !uiState.actionError.isNullOrBlank() || !vm.errorMessage.isNullOrBlank() -> WizardColors.Danger
        else -> WizardColors.TextFaint
    }

    val statusText = when {
        vm.running && vm.bootCompleted && vm.fps > 0f ->
            String.format(Locale.US, "LIVE • %.1f fps", vm.fps)

        vm.running && vm.bootCompleted -> "LIVE"
        vm.running -> vm.bootStage?.takeIf { it.isNotBlank() } ?: "Booting…"
        preparing.active -> preparing.stage.ifBlank { "Preparing…" }
        !uiState.snapshot.qemuAvailable && uiState.initialized -> "QEMU unavailable"
        else -> vm.statusLabel.ifBlank { "Ready" }
    }

    val fwSelected = !uiState.romFocused && (
        uiState.selectedBootableFirmwarePath != null ||
            (uiState.selectedRomDir == null && uiState.snapshot.firmwares.any { it.hasBootableSystem })
        )

    val buttonLabel = when {
        vm.running -> "Stop"
        preparing.active -> "Preparing…"
        fwSelected -> "Prepare & Boot"
        else -> "Boot"
    }
    val buttonEnabled = !preparing.active

    Column(
        modifier = Modifier
            .fillMaxWidth()
            .background(WizardColors.Surface)
            .statusBarsPadding(),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .height(60.dp)
                .padding(horizontal = 14.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.weight(1f),
            ) {
                Image(
                    painter = painterResource(id = R.mipmap.ic_launcher),
                    contentDescription = "WIZard icon",
                    modifier = Modifier
                        .size(32.dp)
                        .clip(RoundedCornerShape(8.dp)),
                )
                Spacer(Modifier.width(10.dp))
                Column(verticalArrangement = Arrangement.spacedBy(1.dp)) {
                    Text(
                        text = "WIZard",
                        style = MaterialTheme.typography.titleMedium.copy(
                            fontSize = 16.sp,
                            fontWeight = FontWeight.SemiBold,
                            letterSpacing = (-0.2).sp,
                        ),
                        maxLines = 1,
                    )
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(5.dp),
                    ) {
                        Box(
                            modifier = Modifier
                                .size(6.dp)
                                .clip(CircleShape)
                                .background(statusDotColor),
                        )
                        Text(
                            text = statusText,
                            style = MaterialTheme.typography.labelSmall.copy(
                                fontFamily = WizardMono,
                                color = WizardColors.TextMuted,
                            ),
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
            }

            Spacer(Modifier.width(10.dp))

            val bgColor = when {
                vm.running -> WizardColors.Danger.copy(alpha = 0.2f)
                preparing.active -> WizardColors.SurfaceVariant
                else -> WizardColors.AccentFill
            }
            val borderColor = when {
                vm.running -> WizardColors.Danger.copy(alpha = 0.6f)
                preparing.active -> WizardColors.Border
                else -> WizardColors.Accent
            }
            val inkColor = when {
                vm.running -> Color(0xFFFF8F97)
                preparing.active -> WizardColors.TextMuted
                else -> Color.White
            }

            Row(
                modifier = Modifier
                    .height(34.dp)
                    .clip(RoundedCornerShape(9.dp))
                    .background(bgColor)
                    .border(1.dp, borderColor, RoundedCornerShape(9.dp))
                    .clickable(enabled = buttonEnabled, role = Role.Button, onClick = onPrimaryAction)
                    .padding(horizontal = 12.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(5.dp),
            ) {
                when {
                    preparing.active -> {
                        CircularProgressIndicator(
                            modifier = Modifier.size(13.dp),
                            strokeWidth = 1.8.dp,
                            color = WizardColors.Accent,
                            trackColor = WizardColors.Border,
                        )
                    }

                    vm.running -> {
                        Icon(
                            imageVector = Icons.Default.Close,
                            contentDescription = null,
                            tint = inkColor,
                            modifier = Modifier.size(15.dp),
                        )
                    }

                    else -> {
                        Icon(
                            imageVector = Icons.Default.PlayArrow,
                            contentDescription = null,
                            tint = inkColor,
                            modifier = Modifier.size(16.dp),
                        )
                    }
                }
                Text(
                    text = buttonLabel,
                    style = MaterialTheme.typography.labelLarge.copy(
                        color = inkColor,
                        fontWeight = FontWeight.SemiBold,
                        fontSize = 12.sp,
                    ),
                    maxLines = 1,
                )
            }
        }
        HorizontalDivider(thickness = 1.dp, color = WizardColors.Border)
    }
}

@Composable
private fun WizardNavigationBar(
    activeTab: WizardTab,
    onSelectTab: (WizardTab) -> Unit,
) {
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .background(WizardColors.Surface),
    ) {
        HorizontalDivider(thickness = 1.dp, color = WizardColors.Border)
        NavigationBar(
            containerColor = WizardColors.Surface,
            tonalElevation = 0.dp,
        ) {
            WizardTab.entries.forEach { tab ->
                val selected = tab == activeTab
                val iconTint = if (selected) WizardColors.Accent else WizardColors.TextMuted
                NavigationBarItem(
                    selected = selected,
                    onClick = { onSelectTab(tab) },
                    icon = {
                        when (tab) {
                            WizardTab.EMULATOR -> PhoneTabIcon(
                                color = iconTint,
                                modifier = Modifier.size(20.dp),
                            )

                            WizardTab.FIRMWARE -> FirmwareTabIcon(
                                color = iconTint,
                                modifier = Modifier.size(20.dp),
                            )

                            WizardTab.CONSOLE -> ConsoleTabIcon(
                                color = iconTint,
                                modifier = Modifier.size(20.dp),
                            )
                        }
                    },
                    label = {
                        Text(
                            text = tab.label,
                            style = MaterialTheme.typography.labelMedium.copy(
                                fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
                            ),
                            maxLines = 1,
                        )
                    },
                    colors = NavigationBarItemDefaults.colors(
                        selectedIconColor = WizardColors.Accent,
                        selectedTextColor = WizardColors.Accent,
                        indicatorColor = WizardColors.AccentTint,
                        unselectedIconColor = WizardColors.TextMuted,
                        unselectedTextColor = WizardColors.TextMuted,
                    ),
                )
            }
        }
    }
}

@Composable
private fun PhoneTabIcon(color: Color, modifier: Modifier = Modifier) {
    Canvas(modifier = modifier) {
        val stroke = Stroke(width = 1.7.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round)
        val w = size.width * 0.62f
        val h = size.height * 0.86f
        val left = (size.width - w) * 0.5f
        val top = (size.height - h) * 0.5f
        drawRoundRect(
            color = color,
            topLeft = Offset(left, top),
            size = Size(w, h),
            cornerRadius = CornerRadius(3.dp.toPx(), 3.dp.toPx()),
            style = stroke,
        )
        drawLine(
            color = color,
            start = Offset(size.width * 0.42f, top + h * 0.84f),
            end = Offset(size.width * 0.58f, top + h * 0.84f),
            strokeWidth = 1.7.dp.toPx(),
            cap = StrokeCap.Round,
        )
    }
}

@Composable
private fun FirmwareTabIcon(color: Color, modifier: Modifier = Modifier) {
    Canvas(modifier = modifier) {
        val stroke = Stroke(width = 1.65.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round)
        val cx = size.width * 0.5f
        val halfW = size.width * 0.4f
        val topPath = Path().apply {
            moveTo(cx, size.height * 0.16f)
            lineTo(cx + halfW, size.height * 0.36f)
            lineTo(cx, size.height * 0.56f)
            lineTo(cx - halfW, size.height * 0.36f)
            close()
        }
        drawPath(topPath, color = color, style = stroke)
        val midPath = Path().apply {
            moveTo(cx - halfW, size.height * 0.55f)
            lineTo(cx, size.height * 0.74f)
            lineTo(cx + halfW, size.height * 0.55f)
        }
        drawPath(midPath, color = color, style = stroke)
        val botPath = Path().apply {
            moveTo(cx - halfW, size.height * 0.72f)
            lineTo(cx, size.height * 0.90f)
            lineTo(cx + halfW, size.height * 0.72f)
        }
        drawPath(botPath, color = color, style = stroke)
    }
}

@Composable
private fun ConsoleTabIcon(color: Color, modifier: Modifier = Modifier) {
    Canvas(modifier = modifier) {
        val stroke = Stroke(width = 1.7.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round)
        val pad = size.width * 0.12f
        drawRoundRect(
            color = color,
            topLeft = Offset(pad, pad),
            size = Size(size.width - pad * 2f, size.height - pad * 2f),
            cornerRadius = CornerRadius(3.dp.toPx(), 3.dp.toPx()),
            style = stroke,
        )
        val chevron = Path().apply {
            moveTo(size.width * 0.3f, size.height * 0.36f)
            lineTo(size.width * 0.46f, size.height * 0.5f)
            lineTo(size.width * 0.3f, size.height * 0.64f)
        }
        drawPath(chevron, color = color, style = stroke)
        drawLine(
            color = color,
            start = Offset(size.width * 0.53f, size.height * 0.64f),
            end = Offset(size.width * 0.71f, size.height * 0.64f),
            strokeWidth = stroke.width,
            cap = StrokeCap.Round,
        )
    }
}
