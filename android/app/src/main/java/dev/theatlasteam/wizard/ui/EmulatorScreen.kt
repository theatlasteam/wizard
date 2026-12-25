package dev.theatlasteam.wizard.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Home
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.filled.KeyboardArrowUp
import androidx.compose.material.icons.filled.Menu
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.theatlasteam.wizard.model.CachedRomInfo
import dev.theatlasteam.wizard.model.DevicePresetInfo
import dev.theatlasteam.wizard.model.DisplayMode
import dev.theatlasteam.wizard.model.FirmwareInfo
import dev.theatlasteam.wizard.model.formatBytes
import dev.theatlasteam.wizard.model.formatRamMb
import dev.theatlasteam.wizard.ui.theme.WizardColors
import dev.theatlasteam.wizard.ui.theme.WizardMono
import java.util.Locale

@Composable
fun EmulatorScreen(
    uiState: WizardUiState,
    frameState: FrameRenderState,
    viewModel: WizardViewModel,
    onImportClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val snapshot = uiState.snapshot
    val vm = snapshot.vm
    val preparing = snapshot.preparing
    val cachedRoms = snapshot.cachedRoms
    val bootableFirmwares = remember(snapshot.firmwares) {
        snapshot.firmwares.filter { it.hasBootableSystem }
    }

    val selectedRom = remember(cachedRoms, uiState.selectedRomDir) {
        uiState.selectedRomDir?.let { dir ->
            cachedRoms.firstOrNull { it.outputDir == dir }
        }
    }
    val runningRom = remember(cachedRoms, vm.running, vm.activeRomDir) {
        if (vm.running && vm.activeRomDir != null) {
            cachedRoms.firstOrNull { it.outputDir == vm.activeRomDir }
        } else {
            null
        }
    }
    val displayedRom = runningRom ?: if (uiState.romFocused) selectedRom else null
    val activeModelCode = displayedRom?.modelCode ?: vm.activePresetModel
    val activePreset = remember(snapshot.presets, activeModelCode) {
        snapshot.presets.firstOrNull { it.model.equals(activeModelCode, ignoreCase = true) }
            ?: snapshot.presets.firstOrNull()
    }

    LazyColumn(
        modifier = modifier
            .fillMaxSize()
            .background(WizardColors.Page),
        contentPadding = PaddingValues(horizontal = 14.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        // 1. Hardware Phone Stage Card
        item(key = "phone_stage") {
            PhoneStage(
                activeModelCode = activeModelCode,
                activePreset = activePreset,
                activeRom = displayedRom,
                frameState = frameState,
                isLive = vm.running,
                bootCompleted = vm.bootCompleted,
                bootStage = vm.bootStage,
                fps = vm.fps,
                displayMode = vm.displayMode,
                onTouch = { nx, ny, pressed -> viewModel.sendTouch(nx, ny, pressed) },
                onTapKey = { key -> viewModel.tapKey(key) },
                onEnterFullscreen = { viewModel.setFullscreen(true) },
            )
        }

        // 2. TouchWiz ROMs & Bootable Odin Firmwares Card
        item(key = "roms_card") {
            RomsAndFirmwaresCard(
                cachedRoms = cachedRoms,
                bootableFirmwares = bootableFirmwares,
                romFocused = uiState.romFocused,
                selectedRomDir = uiState.selectedRomDir,
                selectedBootableFirmwarePath = uiState.selectedBootableFirmwarePath,
                runningRomDir = if (vm.running) vm.activeRomDir else null,
                importing = uiState.importing,
                importStatus = uiState.importStatus,
                onSelectRom = { viewModel.selectRom(it) },
                onSelectFirmware = { viewModel.selectBootableFirmware(it) },
                onImportClick = onImportClick,
                onRescanClick = { viewModel.rescanLibrary() },
            )
        }

        // 3. Hardware Profile / Presets Card
        item(key = "profile_card") {
            HardwareProfileCard(
                romFocused = uiState.romFocused && displayedRom != null,
                displayedRom = displayedRom,
                presets = snapshot.presets,
                activePresetModel = vm.activePresetModel,
                displayMode = vm.displayMode,
                gpuMode = vm.gpuMode,
                onSelectPreset = { viewModel.selectPreset(it) },
                onSelectDisplayMode = { viewModel.setDisplayMode(it) },
            )
        }

        // 4. Session Telemetry & Runtime Command Card
        item(key = "telemetry_card") {
            SessionTelemetryCard(
                uiState = uiState,
                selectedRom = selectedRom,
                onDismissError = { viewModel.dismissError() },
            )
        }

        // 5. Hardware Keys Dock Card
        item(key = "hardware_keys_card") {
            HardwareKeysCard(
                lastKeyNote = uiState.lastKeyNote,
                onTapKey = { viewModel.tapKey(it) },
            )
        }
    }
}

@Composable
private fun StudioCard(
    modifier: Modifier = Modifier,
    content: @Composable () -> Unit,
) {
    Surface(
        modifier = modifier.fillMaxWidth(),
        shape = RoundedCornerShape(14.dp),
        color = WizardColors.Surface,
        border = BorderStroke(1.dp, WizardColors.Border),
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(14.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            content()
        }
    }
}

@Composable
private fun PillBadge(
    text: String,
    textColor: Color,
    backgroundColor: Color,
    borderColor: Color = Color.Transparent,
    mono: Boolean = false,
) {
    Box(
        modifier = Modifier
            .clip(RoundedCornerShape(999.dp))
            .background(backgroundColor)
            .then(
                if (borderColor != Color.Transparent) {
                    Modifier.border(1.dp, borderColor, RoundedCornerShape(999.dp))
                } else {
                    Modifier
                },
            )
            .padding(horizontal = 8.dp, vertical = 3.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text = text,
            style = MaterialTheme.typography.labelSmall.copy(
                color = textColor,
                fontWeight = FontWeight.SemiBold,
                fontFamily = if (mono) WizardMono else MaterialTheme.typography.labelSmall.fontFamily,
            ),
            maxLines = 1,
        )
    }
}

@Composable
private fun RomsAndFirmwaresCard(
    cachedRoms: List<CachedRomInfo>,
    bootableFirmwares: List<FirmwareInfo>,
    romFocused: Boolean,
    selectedRomDir: String?,
    selectedBootableFirmwarePath: String?,
    runningRomDir: String?,
    importing: Boolean,
    importStatus: String?,
    onSelectRom: (String) -> Unit,
    onSelectFirmware: (String) -> Unit,
    onImportClick: () -> Unit,
    onRescanClick: () -> Unit,
) {
    val totalCount = cachedRoms.size + bootableFirmwares.size
    StudioCard {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier.weight(1f),
            ) {
                Text(
                    text = "ROMs & Firmwares",
                    style = MaterialTheme.typography.titleMedium,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                PillBadge(
                    text = totalCount.toString(),
                    textColor = WizardColors.TextMuted,
                    backgroundColor = WizardColors.SurfaceVariant,
                    borderColor = WizardColors.Border,
                    mono = true,
                )
            }

            Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                SmallActionButton(
                    label = "Import",
                    enabled = !importing,
                    accent = true,
                    icon = {
                        Icon(
                            imageVector = Icons.Default.Add,
                            contentDescription = null,
                            tint = if (importing) WizardColors.TextFaint else Color.White,
                            modifier = Modifier.size(14.dp),
                        )
                    },
                    onClick = onImportClick,
                )
                SmallActionButton(
                    label = "Rescan",
                    enabled = !importing,
                    accent = false,
                    icon = {
                        Icon(
                            imageVector = Icons.Default.Refresh,
                            contentDescription = null,
                            tint = WizardColors.TextMuted,
                            modifier = Modifier.size(14.dp),
                        )
                    },
                    onClick = onRescanClick,
                )
            }
        }

        if (importing || !importStatus.isNullOrBlank()) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(10.dp))
                    .background(WizardColors.SurfaceVariant)
                    .border(1.dp, WizardColors.Border, RoundedCornerShape(10.dp))
                    .padding(horizontal = 10.dp, vertical = 8.dp),
                verticalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Text(
                    text = importStatus ?: "Importing firmware archive…",
                    style = MaterialTheme.typography.bodySmall.copy(color = WizardColors.TextPrimary),
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
                if (importing) {
                    LinearProgressIndicator(
                        modifier = Modifier
                            .fillMaxWidth()
                            .height(3.dp)
                            .clip(RoundedCornerShape(999.dp)),
                        color = WizardColors.Accent,
                        trackColor = WizardColors.Border,
                    )
                }
            }
        }

        if (cachedRoms.isEmpty() && bootableFirmwares.isEmpty()) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(10.dp))
                    .background(WizardColors.SurfaceVariant)
                    .border(1.dp, WizardColors.BorderSubtle, RoundedCornerShape(10.dp))
                    .clickable(enabled = !importing, onClick = onImportClick)
                    .padding(horizontal = 14.dp, vertical = 18.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                Text(
                    text = "No TouchWiz ROMs or bootable packages yet",
                    style = MaterialTheme.typography.titleSmall,
                )
                Text(
                    text = "Tap Import to select a Samsung Odin .tar, .tar.md5, or .zip archive.",
                    style = MaterialTheme.typography.bodySmall,
                )
            }
        } else {
            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                cachedRoms.forEach { rom ->
                    val selected = romFocused && selectedRomDir == rom.outputDir
                    val isRunning = runningRomDir == rom.outputDir
                    LibraryRow(
                        title = rom.modelName.ifBlank { rom.modelCode },
                        subtitle = "${rom.modelCode} • ${rom.touchwizVersion?.takeIf { it.isNotBlank() } ?: "TouchWiz"}",
                        badgeText = rom.androidVersion.ifBlank { "API ${rom.apiLevel}" },
                        selected = selected,
                        liveDot = isRunning,
                        onClick = { onSelectRom(rom.outputDir) },
                    )
                }

                bootableFirmwares.forEach { fw ->
                    val selected = !romFocused && selectedBootableFirmwarePath == fw.path
                    val subParts = buildList {
                        add(fw.modelCode?.takeIf { it.isNotBlank() } ?: "Samsung")
                        fw.csc?.takeIf { it.isNotBlank() }?.let { add(it) }
                        add(formatBytes(fw.fileSize))
                    }
                    LibraryRow(
                        title = fw.modelName?.takeIf { it.isNotBlank() } ?: fw.fileName,
                        subtitle = subParts.joinToString(" • "),
                        badgeText = "ODIN",
                        selected = selected,
                        liveDot = false,
                        onClick = { onSelectFirmware(fw.path) },
                    )
                }
            }
        }
    }
}

@Composable
private fun LibraryRow(
    title: String,
    subtitle: String,
    badgeText: String,
    selected: Boolean,
    liveDot: Boolean,
    onClick: () -> Unit,
) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(10.dp))
            .background(if (selected) WizardColors.AccentTint else WizardColors.SurfaceVariant)
            .border(
                width = 1.dp,
                color = if (selected) WizardColors.Accent.copy(alpha = 0.7f) else WizardColors.BorderSubtle,
                shape = RoundedCornerShape(10.dp),
            )
            .clickable(role = Role.Button, onClick = onClick)
            .padding(horizontal = 11.dp, vertical = 9.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        if (liveDot) {
            Box(
                modifier = Modifier
                    .size(7.dp)
                    .clip(CircleShape)
                    .background(WizardColors.Success),
            )
        }
        Column(
            modifier = Modifier.weight(1f),
            verticalArrangement = Arrangement.spacedBy(2.dp),
        ) {
            Text(
                text = title,
                style = MaterialTheme.typography.titleSmall.copy(
                    color = if (selected) Color.White else WizardColors.TextPrimary,
                ),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                text = subtitle,
                style = MaterialTheme.typography.bodySmall.copy(
                    fontFamily = WizardMono,
                    fontSize = 11.sp,
                ),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        PillBadge(
            text = badgeText,
            textColor = if (selected) WizardColors.Accent else WizardColors.TextMuted,
            backgroundColor = if (selected) {
                WizardColors.AccentFill.copy(alpha = 0.25f)
            } else {
                WizardColors.SurfaceElevated
            },
            borderColor = if (selected) {
                WizardColors.Accent.copy(alpha = 0.55f)
            } else {
                WizardColors.Border
            },
        )
    }
}

@Composable
private fun SmallActionButton(
    label: String,
    enabled: Boolean,
    accent: Boolean,
    icon: @Composable () -> Unit,
    onClick: () -> Unit,
) {
    Row(
        modifier = Modifier
            .height(30.dp)
            .clip(RoundedCornerShape(8.dp))
            .background(
                when {
                    !enabled -> WizardColors.SurfaceVariant
                    accent -> WizardColors.AccentFill
                    else -> WizardColors.SurfaceVariant
                },
            )
            .border(
                width = 1.dp,
                color = if (accent && enabled) WizardColors.Accent else WizardColors.Border,
                shape = RoundedCornerShape(8.dp),
            )
            .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
            .padding(horizontal = 9.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        icon()
        Text(
            text = label,
            style = MaterialTheme.typography.labelMedium.copy(
                color = when {
                    !enabled -> WizardColors.TextFaint
                    accent -> Color.White
                    else -> WizardColors.TextPrimary
                },
                fontWeight = FontWeight.SemiBold,
            ),
            maxLines = 1,
        )
    }
}

@Composable
private fun HardwareProfileCard(
    romFocused: Boolean,
    displayedRom: CachedRomInfo?,
    presets: List<DevicePresetInfo>,
    activePresetModel: String,
    displayMode: Int,
    gpuMode: String?,
    onSelectPreset: (String) -> Unit,
    onSelectDisplayMode: (Int) -> Unit,
) {
    val matchingPreset = remember(presets, displayedRom, activePresetModel) {
        val code = displayedRom?.modelCode ?: activePresetModel
        presets.firstOrNull { it.model.equals(code, ignoreCase = true) }
    }

    StudioCard {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Text(
                text = if (romFocused && displayedRom != null) "Hardware Profile" else "Device Presets",
                style = MaterialTheme.typography.titleMedium,
            )
            val rightLabel = if (romFocused && displayedRom != null) {
                displayedRom.modelCode
            } else {
                matchingPreset?.codename ?: activePresetModel
            }
            Text(
                text = rightLabel,
                style = MaterialTheme.typography.labelMedium.copy(
                    fontFamily = WizardMono,
                    color = WizardColors.TextFaint,
                ),
            )
        }

        if (romFocused && displayedRom != null) {
            val soc = inferSoc(displayedRom.modelCode, matchingPreset)
            val apiDisplay = inferDisplayApi(displayedRom.apiLevel, gpuMode)
            Column(verticalArrangement = Arrangement.spacedBy(0.dp)) {
                SpecRow("Chipset / SoC", soc)
                RowDivider()
                SpecRow("Memory", formatRamMb(displayedRom.ramMb), mono = true)
                RowDivider()
                SpecRow("Android / API", "${displayedRom.androidVersion} (API ${displayedRom.apiLevel})", mono = true)
                RowDivider()
                SpecRow("Interface", displayedRom.touchwizVersion?.takeIf { it.isNotBlank() } ?: "Samsung TouchWiz")
                RowDivider()
                SpecRow(
                    "Resolution / DPI",
                    "${displayedRom.lcdWidth}×${displayedRom.lcdHeight} @ ${displayedRom.lcdDensity} dpi",
                    mono = true,
                )
                RowDivider()
                SpecRow("Display API", apiDisplay, mono = true)
            }
        } else {
            if (presets.isEmpty()) {
                Text(
                    text = "Preset profiles load once native bridge initializes.",
                    style = MaterialTheme.typography.bodySmall,
                )
            } else {
                val rows = presets.chunked(2)
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    rows.forEach { pair ->
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            pair.forEach { preset ->
                                PresetChip(
                                    preset = preset,
                                    selected = preset.model.equals(activePresetModel, ignoreCase = true),
                                    onClick = { onSelectPreset(preset.model) },
                                    modifier = Modifier.weight(1f),
                                )
                            }
                            if (pair.size == 1) {
                                Spacer(modifier = Modifier.weight(1f))
                            }
                        }
                    }
                }
            }

            Spacer(modifier = Modifier.height(2.dp))

            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Text(
                    text = "Screen",
                    style = MaterialTheme.typography.labelMedium.copy(color = WizardColors.TextMuted),
                )
                Row(
                    modifier = Modifier
                        .weight(1f)
                        .clip(RoundedCornerShape(10.dp))
                        .background(WizardColors.SurfaceVariant)
                        .border(1.dp, WizardColors.Border, RoundedCornerShape(10.dp))
                        .padding(3.dp),
                    horizontalArrangement = Arrangement.spacedBy(3.dp),
                ) {
                    DisplayModeSegment(
                        label = "Odin",
                        selected = displayMode == DisplayMode.ODIN,
                        onClick = { onSelectDisplayMode(DisplayMode.ODIN) },
                        modifier = Modifier.weight(1f),
                    )
                    DisplayModeSegment(
                        label = "Off",
                        selected = displayMode == DisplayMode.POWERED_OFF,
                        onClick = { onSelectDisplayMode(DisplayMode.POWERED_OFF) },
                        modifier = Modifier.weight(1f),
                    )
                }
            }
        }
    }
}

@Composable
private fun PresetChip(
    preset: DevicePresetInfo,
    selected: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val dotColor = remember(preset.accentHex) { parsePresetHex(preset.accentHex) }
    val shortName = remember(preset.name) {
        preset.name.removePrefix("Samsung ").trim().ifEmpty { preset.model }
    }
    Column(
        modifier = modifier
            .clip(RoundedCornerShape(10.dp))
            .background(if (selected) WizardColors.AccentTint else WizardColors.SurfaceVariant)
            .border(
                width = 1.dp,
                color = if (selected) WizardColors.Accent else WizardColors.BorderSubtle,
                shape = RoundedCornerShape(10.dp),
            )
            .clickable(role = Role.Button, onClick = onClick)
            .padding(horizontal = 10.dp, vertical = 9.dp),
        verticalArrangement = Arrangement.spacedBy(3.dp),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            Box(
                modifier = Modifier
                    .size(7.dp)
                    .clip(CircleShape)
                    .background(dotColor),
            )
            Text(
                text = shortName,
                style = MaterialTheme.typography.titleSmall.copy(
                    color = if (selected) Color.White else WizardColors.TextPrimary,
                    fontSize = 12.sp,
                ),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        Text(
            text = "${preset.model} • ${preset.androidVersion}",
            style = MaterialTheme.typography.labelSmall.copy(
                fontFamily = WizardMono,
                color = if (selected) WizardColors.Accent else WizardColors.TextFaint,
            ),
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@Composable
private fun DisplayModeSegment(
    label: String,
    selected: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    Box(
        modifier = modifier
            .height(30.dp)
            .clip(RoundedCornerShape(8.dp))
            .background(if (selected) WizardColors.SurfaceElevated else Color.Transparent)
            .border(
                width = 1.dp,
                color = if (selected) WizardColors.Accent.copy(alpha = 0.5f) else Color.Transparent,
                shape = RoundedCornerShape(8.dp),
            )
            .clickable(role = Role.Tab, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text = label,
            style = MaterialTheme.typography.labelLarge.copy(
                color = if (selected) Color.White else WizardColors.TextMuted,
                fontSize = 12.sp,
                fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
            ),
            maxLines = 1,
        )
    }
}

@Composable
private fun SessionTelemetryCard(
    uiState: WizardUiState,
    selectedRom: CachedRomInfo?,
    onDismissError: () -> Unit,
) {
    val vm = uiState.snapshot.vm
    val preparing = uiState.snapshot.preparing

    val (badgeText, badgeColor, badgeBg) = when {
        vm.running -> Triple(
            "LIVE",
            WizardColors.Success,
            WizardColors.Success.copy(alpha = 0.14f),
        )

        preparing.active -> Triple(
            "PREPARING",
            WizardColors.Accent,
            WizardColors.AccentTint,
        )

        else -> Triple(
            "READY",
            WizardColors.TextMuted,
            WizardColors.SurfaceVariant,
        )
    }

    val errorLines = remember(uiState.actionError, vm.errorMessage, preparing.error) {
        listOfNotNull(
            uiState.actionError?.takeIf { it.isNotBlank() },
            vm.errorMessage?.takeIf { it.isNotBlank() },
            preparing.error?.takeIf { it.isNotBlank() },
        ).distinct()
    }

    val commandPreview = remember(vm.commandLine, selectedRom) {
        when {
            !vm.commandLine.isNullOrBlank() -> vm.commandLine
            selectedRom != null ->
                "libqemu_exec.so -M ranchu -cpu cortex-a15 -m ${selectedRom.ramMb} " +
                    "-lcd ${selectedRom.lcdWidth}x${selectedRom.lcdHeight}@${selectedRom.lcdDensity} " +
                    "-kernel ${selectedRom.outputDir}/kernel-ranchu " +
                    "-system ${selectedRom.outputDir}/system.img"

            else -> "Select a cached TouchWiz ROM or bootable Odin firmware to preview the QEMU runtime command."
        }
    }

    StudioCard {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Text(
                text = "Session Telemetry",
                style = MaterialTheme.typography.titleMedium,
            )
            PillBadge(
                text = badgeText,
                textColor = badgeColor,
                backgroundColor = badgeBg,
                borderColor = badgeColor.copy(alpha = 0.35f),
            )
        }

        if (errorLines.isNotEmpty()) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(10.dp))
                    .background(WizardColors.Danger.copy(alpha = 0.12f))
                    .border(1.dp, WizardColors.Danger.copy(alpha = 0.45f), RoundedCornerShape(10.dp))
                    .padding(horizontal = 10.dp, vertical = 9.dp),
                verticalAlignment = Alignment.Top,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Icon(
                    imageVector = Icons.Default.Warning,
                    contentDescription = "Error",
                    tint = WizardColors.Danger,
                    modifier = Modifier
                        .padding(top = 1.dp)
                        .size(16.dp),
                )
                Text(
                    text = errorLines.joinToString("\n"),
                    style = MaterialTheme.typography.bodySmall.copy(
                        color = Color(0xFFFFB8BD),
                        lineHeight = 16.sp,
                    ),
                    modifier = Modifier.weight(1f),
                )
                if (uiState.actionError != null) {
                    Box(
                        modifier = Modifier
                            .size(22.dp)
                            .clip(CircleShape)
                            .clickable(role = Role.Button, onClick = onDismissError),
                        contentAlignment = Alignment.Center,
                    ) {
                        Icon(
                            imageVector = Icons.Default.Close,
                            contentDescription = "Dismiss error",
                            tint = WizardColors.Danger,
                            modifier = Modifier.size(14.dp),
                        )
                    }
                }
            }
        }

        if (preparing.active) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(10.dp))
                    .background(WizardColors.AccentTint)
                    .border(1.dp, WizardColors.Accent.copy(alpha = 0.4f), RoundedCornerShape(10.dp))
                    .padding(horizontal = 11.dp, vertical = 9.dp),
                verticalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        text = preparing.stage.ifBlank { "Preparing ROM…" },
                        style = MaterialTheme.typography.titleSmall.copy(color = Color.White),
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f),
                    )
                    if (preparing.modelCode.isNotBlank()) {
                        Spacer(Modifier.width(8.dp))
                        Text(
                            text = preparing.modelCode,
                            style = MaterialTheme.typography.labelSmall.copy(
                                fontFamily = WizardMono,
                                color = WizardColors.Accent,
                            ),
                        )
                    }
                }
                if (preparing.label.isNotBlank()) {
                    Text(
                        text = preparing.label,
                        style = MaterialTheme.typography.bodySmall.copy(color = WizardColors.TextMuted),
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                LinearProgressIndicator(
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(3.dp)
                        .clip(RoundedCornerShape(999.dp)),
                    color = WizardColors.Accent,
                    trackColor = WizardColors.Border,
                )
            }
        }

        Column(verticalArrangement = Arrangement.spacedBy(0.dp)) {
            SpecRow(
                label = "Transport",
                value = if (vm.running) vm.transportLabel else "Standby",
            )
            if (vm.running) {
                RowDivider()
                SpecRow(
                    label = "FPS",
                    value = if (vm.fps > 0f) String.format(Locale.US, "%.1f fps", vm.fps) else "Syncing…",
                    mono = true,
                )
            }
            RowDivider()
            SpecRow(
                label = "Boot Stage",
                value = when {
                    vm.running && !vm.bootStage.isNullOrBlank() -> vm.bootStage
                    vm.running && vm.bootCompleted -> "Boot completed"
                    vm.running -> "Starting init…"
                    else -> DisplayMode.label(vm.displayMode)
                },
            )
            RowDivider()
            SpecRow(
                label = "Serial",
                value = vm.serial?.takeIf { it.isNotBlank() } ?: "—",
                mono = true,
            )
            RowDivider()
            SpecRow(
                label = "Frames",
                value = vm.frameCount.toString(),
                mono = true,
            )
            RowDivider()
            SpecRow(
                label = "GPU Mode",
                value = vm.gpuMode?.takeIf { it.isNotBlank() } ?: "—",
                mono = true,
            )
        }

        Column(verticalArrangement = Arrangement.spacedBy(5.dp)) {
            Text(
                text = "RUNTIME COMMAND",
                style = MaterialTheme.typography.labelSmall.copy(
                    fontFamily = WizardMono,
                    letterSpacing = 0.8.sp,
                    color = WizardColors.TextFaint,
                ),
            )
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(10.dp))
                    .background(WizardColors.Page)
                    .border(1.dp, WizardColors.BorderSubtle, RoundedCornerShape(10.dp))
                    .padding(horizontal = 11.dp, vertical = 9.dp),
            ) {
                Text(
                    text = commandPreview,
                    style = MaterialTheme.typography.bodySmall.copy(
                        fontFamily = WizardMono,
                        fontSize = 11.sp,
                        lineHeight = 16.sp,
                        color = if (!vm.commandLine.isNullOrBlank()) {
                            WizardColors.TextPrimary
                        } else {
                            WizardColors.TextMuted
                        },
                    ),
                )
            }
        }
    }
}

@Composable
private fun HardwareKeysCard(
    lastKeyNote: String,
    onTapKey: (String) -> Unit,
) {
    StudioCard {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Text(
                text = "Hardware Keys",
                style = MaterialTheme.typography.titleMedium,
            )
            Text(
                text = lastKeyNote,
                style = MaterialTheme.typography.labelMedium.copy(
                    fontFamily = WizardMono,
                    color = WizardColors.TextFaint,
                ),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.padding(start = 12.dp),
            )
        }

        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                TactileKeyButton(
                    label = "Menu",
                    icon = {
                        Icon(
                            imageVector = Icons.Default.Menu,
                            contentDescription = null,
                            tint = WizardColors.TextMuted,
                            modifier = Modifier.size(16.dp),
                        )
                    },
                    onClick = { onTapKey("MENU") },
                    modifier = Modifier.weight(1f),
                )
                TactileKeyButton(
                    label = "Home",
                    icon = {
                        Icon(
                            imageVector = Icons.Default.Home,
                            contentDescription = null,
                            tint = WizardColors.TextPrimary,
                            modifier = Modifier.size(16.dp),
                        )
                    },
                    onClick = { onTapKey("HOME") },
                    modifier = Modifier.weight(1f),
                )
                TactileKeyButton(
                    label = "Back",
                    icon = {
                        Icon(
                            imageVector = Icons.AutoMirrored.Filled.ArrowBack,
                            contentDescription = null,
                            tint = WizardColors.TextMuted,
                            modifier = Modifier.size(16.dp),
                        )
                    },
                    onClick = { onTapKey("BACK") },
                    modifier = Modifier.weight(1f),
                )
            }

            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                TactileKeyButton(
                    label = "Vol+",
                    icon = {
                        Icon(
                            imageVector = Icons.Default.KeyboardArrowUp,
                            contentDescription = null,
                            tint = WizardColors.TextMuted,
                            modifier = Modifier.size(17.dp),
                        )
                    },
                    onClick = { onTapKey("VOL+") },
                    modifier = Modifier.weight(1f),
                )
                TactileKeyButton(
                    label = "Vol−",
                    icon = {
                        Icon(
                            imageVector = Icons.Default.KeyboardArrowDown,
                            contentDescription = null,
                            tint = WizardColors.TextMuted,
                            modifier = Modifier.size(17.dp),
                        )
                    },
                    onClick = { onTapKey("VOL-") },
                    modifier = Modifier.weight(1f),
                )
                TactileKeyButton(
                    label = "Power",
                    icon = {
                        PowerGlyph(
                            color = WizardColors.Danger.copy(alpha = 0.9f),
                            modifier = Modifier.size(15.dp),
                        )
                    },
                    onClick = { onTapKey("POWER") },
                    modifier = Modifier.weight(1f),
                )
            }
        }
    }
}

@Composable
private fun TactileKeyButton(
    label: String,
    icon: @Composable () -> Unit,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    Surface(
        modifier = modifier
            .height(44.dp)
            .clip(RoundedCornerShape(10.dp))
            .clickable(role = Role.Button, onClick = onClick),
        shape = RoundedCornerShape(10.dp),
        color = WizardColors.SurfaceVariant,
        border = BorderStroke(1.dp, WizardColors.Border),
    ) {
        Row(
            modifier = Modifier
                .fillMaxSize()
                .padding(horizontal = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.Center,
        ) {
            icon()
            Spacer(Modifier.width(6.dp))
            Text(
                text = label,
                style = MaterialTheme.typography.labelLarge.copy(
                    fontWeight = FontWeight.SemiBold,
                    fontSize = 12.sp,
                ),
                maxLines = 1,
            )
        }
    }
}

@Composable
private fun PowerGlyph(color: Color, modifier: Modifier = Modifier) {
    Canvas(modifier = modifier) {
        val stroke = Stroke(width = 1.7.dp.toPx(), cap = StrokeCap.Round)
        val inset = size.width * 0.14f
        drawArc(
            color = color,
            startAngle = -55f,
            sweepAngle = 290f,
            useCenter = false,
            topLeft = Offset(inset, inset),
            size = Size(size.width - inset * 2f, size.height - inset * 2f),
            style = stroke,
        )
        drawLine(
            color = color,
            start = Offset(size.width * 0.5f, size.height * 0.08f),
            end = Offset(size.width * 0.5f, size.height * 0.48f),
            strokeWidth = stroke.width,
            cap = StrokeCap.Round,
        )
    }
}

@Composable
private fun SpecRow(label: String, value: String, mono: Boolean = false) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.SpaceBetween,
    ) {
        Text(
            text = label,
            style = MaterialTheme.typography.bodySmall.copy(color = WizardColors.TextFaint),
            maxLines = 1,
        )
        Spacer(Modifier.width(12.dp))
        Text(
            text = value,
            style = MaterialTheme.typography.bodySmall.copy(
                color = WizardColors.TextPrimary,
                fontFamily = if (mono) WizardMono else MaterialTheme.typography.bodySmall.fontFamily,
                fontWeight = FontWeight.Medium,
            ),
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@Composable
private fun RowDivider() {
    HorizontalDivider(thickness = 1.dp, color = WizardColors.BorderSubtle)
}

private fun inferSoc(modelCode: String, preset: DevicePresetInfo?): String {
    if (preset != null && preset.soc.isNotBlank()) return preset.soc
    return when (modelCode.trim().uppercase(Locale.US)) {
        "GT-S5360" -> "Broadcom BCM21553"
        "GT-I9300" -> "Exynos 4412 Quad"
        "GT-I9301I" -> "Snapdragon 400"
        "SM-G355H" -> "Spreadtrum SC8830"
        "GT-I9500" -> "Exynos 5410 Octa"
        "SM-G900F" -> "Snapdragon 801"
        "SM-G930F" -> "Exynos 8890 Octa"
        else -> "ARMv7 Virtual (Ranchu)"
    }
}

private fun inferDisplayApi(apiLevel: Int, gpuMode: String?): String {
    val gles = when {
        apiLevel >= 21 -> "GLES 3.0"
        apiLevel >= 14 -> "GLES 2.0"
        apiLevel > 0 -> "GLES 1.1"
        else -> "GLES 2.0"
    }
    return if (!gpuMode.isNullOrBlank()) "$gles • $gpuMode" else gles
}

private fun parsePresetHex(hex: String): Color {
    val clean = hex.trim().removePrefix("#")
    return try {
        when (clean.length) {
            6 -> Color(0xFF000000L or clean.toLong(16))
            8 -> Color(clean.toLong(16))
            else -> WizardColors.Accent
        }
    } catch (_: NumberFormatException) {
        WizardColors.Accent
    }
}
