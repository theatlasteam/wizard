package dev.theatlasteam.wizard.ui

import androidx.compose.foundation.BorderStroke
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
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.CheckCircle
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Info
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilterChip
import androidx.compose.material3.FilterChipDefaults
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.theatlasteam.wizard.model.BootImgInfo
import dev.theatlasteam.wizard.model.FirmwareInfo
import dev.theatlasteam.wizard.model.PartitionInfo
import dev.theatlasteam.wizard.model.PitInfo
import dev.theatlasteam.wizard.model.PreparingStatus
import dev.theatlasteam.wizard.model.SparseInfo
import dev.theatlasteam.wizard.model.formatBytes
import dev.theatlasteam.wizard.model.formatHexAddr
import dev.theatlasteam.wizard.model.formatMagicCompact
import dev.theatlasteam.wizard.model.formatMagicWithAscii
import dev.theatlasteam.wizard.model.partitionBadgeLabel
import dev.theatlasteam.wizard.model.partitionSegmentColor
import dev.theatlasteam.wizard.ui.theme.WizardColors
import dev.theatlasteam.wizard.ui.theme.WizardMono
import java.util.Locale

@Composable
fun InspectorScreen(
    uiState: WizardUiState,
    viewModel: WizardViewModel,
    onImportClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val snapshot = uiState.snapshot
    val firmwares = snapshot.firmwares

    if (firmwares.isEmpty()) {
        InspectorEmptyState(
            importing = uiState.importing,
            importStatus = uiState.importStatus,
            onImportClick = onImportClick,
            onRescanClick = { viewModel.rescanLibrary() },
            modifier = modifier,
        )
        return
    }

    val safeFwIdx = uiState.selectedFirmwareIndex.coerceIn(0, firmwares.lastIndex)
    val firmware = firmwares[safeFwIdx]
    val partitions = firmware.partitions
    val selectedPartIdx = if (partitions.isEmpty()) {
        -1
    } else {
        uiState.selectedPartitionIndex.coerceIn(0, partitions.lastIndex)
    }
    val selectedPartition = partitions.getOrNull(selectedPartIdx)

    LazyColumn(
        modifier = modifier
            .fillMaxSize()
            .background(WizardColors.Page),
        contentPadding = PaddingValues(
            start = 16.dp,
            end = 16.dp,
            top = 14.dp,
            bottom = 24.dp,
        ),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        item(key = "firmware-switcher") {
            LazyRow(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                itemsIndexed(firmwares, key = { idx, fw -> "${fw.path}#$idx" }) { idx, fw ->
                    val selected = idx == safeFwIdx
                    val baseLabel = fw.modelCode?.takeIf { it.isNotBlank() } ?: fw.fileName
                    val slot = fw.odinSlot?.takeIf { it.isNotBlank() }
                    val chipLabel = if (slot != null) "$baseLabel · $slot" else baseLabel

                    FilterChip(
                        selected = selected,
                        onClick = { viewModel.selectFirmware(idx) },
                        label = {
                            Text(
                                text = chipLabel,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                                fontFamily = WizardMono,
                                fontSize = 12.sp,
                                fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
                            )
                        },
                        colors = FilterChipDefaults.filterChipColors(
                            containerColor = WizardColors.Surface,
                            labelColor = WizardColors.TextMuted,
                            selectedContainerColor = WizardColors.AccentTint,
                            selectedLabelColor = WizardColors.Accent,
                        ),
                        border = FilterChipDefaults.filterChipBorder(
                            enabled = true,
                            selected = selected,
                            borderColor = WizardColors.Border,
                            selectedBorderColor = WizardColors.Accent,
                        ),
                    )
                }
            }
        }

        item(key = "actions-row") {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Button(
                    onClick = onImportClick,
                    enabled = !uiState.importing,
                    colors = ButtonDefaults.buttonColors(
                        containerColor = WizardColors.AccentFill,
                        contentColor = Color.White,
                        disabledContainerColor = WizardColors.SurfaceElevated,
                        disabledContentColor = WizardColors.TextFaint,
                    ),
                    shape = RoundedCornerShape(10.dp),
                    modifier = Modifier.weight(1f),
                ) {
                    Icon(
                        imageVector = Icons.Default.Add,
                        contentDescription = null,
                        modifier = Modifier.size(18.dp),
                    )
                    Spacer(Modifier.width(6.dp))
                    Text("Import", maxLines = 1)
                }

                OutlinedButton(
                    onClick = { viewModel.rescanLibrary() },
                    enabled = !uiState.importing,
                    border = BorderStroke(1.dp, WizardColors.Border),
                    colors = ButtonDefaults.outlinedButtonColors(
                        contentColor = WizardColors.TextPrimary,
                        disabledContentColor = WizardColors.TextFaint,
                    ),
                    shape = RoundedCornerShape(10.dp),
                    modifier = Modifier.weight(1f),
                ) {
                    Icon(
                        imageVector = Icons.Default.Refresh,
                        contentDescription = null,
                        modifier = Modifier.size(18.dp),
                    )
                    Spacer(Modifier.width(6.dp))
                    Text("Rescan", maxLines = 1)
                }
            }
        }

        if (!uiState.importStatus.isNullOrBlank()) {
            item(key = "import-status") {
                ImportStatusBanner(
                    status = uiState.importStatus,
                    importing = uiState.importing,
                )
            }
        }

        item(key = "summary-card") {
            FirmwareSummaryCard(
                firmware = firmware,
                preparing = snapshot.preparing,
                onPrepareAndBoot = { viewModel.prepareAndBootFirmware(firmware.path) },
            )
        }

        if (partitions.isNotEmpty()) {
            item(key = "partition-layout-map") {
                PartitionLayoutMapCard(
                    partitions = partitions,
                    totalBytes = firmware.totalUnpackedBytes,
                    selectedIndex = selectedPartIdx,
                    onSelect = { viewModel.selectPartition(it) },
                )
            }

            item(key = "partition-table") {
                PartitionTableCard(
                    partitions = partitions,
                    selectedIndex = selectedPartIdx,
                    onSelect = { viewModel.selectPartition(it) },
                )
            }

            if (selectedPartition != null) {
                item(key = "partition-detail") {
                    PartitionDetailCard(partition = selectedPartition)
                }
            }
        }
    }
}

@Composable
private fun InspectorEmptyState(
    importing: Boolean,
    importStatus: String?,
    onImportClick: () -> Unit,
    onRescanClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    Box(
        modifier = modifier
            .fillMaxSize()
            .background(WizardColors.Page)
            .padding(20.dp),
        contentAlignment = Alignment.Center,
    ) {
        StudioCard(modifier = Modifier.fillMaxWidth()) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 24.dp, vertical = 28.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Box(
                    modifier = Modifier
                        .size(48.dp)
                        .clip(RoundedCornerShape(12.dp))
                        .background(WizardColors.SurfaceElevated)
                        .border(1.dp, WizardColors.Border, RoundedCornerShape(12.dp)),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(
                        imageVector = Icons.Default.Info,
                        contentDescription = null,
                        tint = WizardColors.Accent,
                        modifier = Modifier.size(24.dp),
                    )
                }

                Text(
                    text = "No Firmware Package Loaded",
                    style = MaterialTheme.typography.titleMedium,
                    color = WizardColors.TextPrimary,
                )

                Text(
                    text = "Import a Samsung Odin .tar, .tar.md5, or .zip archive to inspect partitions, PIT metadata, boot headers, and prepare a bootable TouchWiz image.",
                    style = MaterialTheme.typography.bodySmall,
                    color = WizardColors.TextMuted,
                )

                Spacer(Modifier.height(4.dp))

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    Button(
                        onClick = onImportClick,
                        enabled = !importing,
                        colors = ButtonDefaults.buttonColors(
                            containerColor = WizardColors.AccentFill,
                            contentColor = Color.White,
                            disabledContainerColor = WizardColors.SurfaceElevated,
                            disabledContentColor = WizardColors.TextFaint,
                        ),
                        shape = RoundedCornerShape(10.dp),
                        modifier = Modifier.weight(1f),
                    ) {
                        Icon(
                            imageVector = Icons.Default.Add,
                            contentDescription = null,
                            modifier = Modifier.size(18.dp),
                        )
                        Spacer(Modifier.width(6.dp))
                        Text("Import")
                    }

                    OutlinedButton(
                        onClick = onRescanClick,
                        enabled = !importing,
                        border = BorderStroke(1.dp, WizardColors.Border),
                        colors = ButtonDefaults.outlinedButtonColors(
                            contentColor = WizardColors.TextPrimary,
                            disabledContentColor = WizardColors.TextFaint,
                        ),
                        shape = RoundedCornerShape(10.dp),
                        modifier = Modifier.weight(1f),
                    ) {
                        Icon(
                            imageVector = Icons.Default.Refresh,
                            contentDescription = null,
                            modifier = Modifier.size(18.dp),
                        )
                        Spacer(Modifier.width(6.dp))
                        Text("Rescan")
                    }
                }

                if (!importStatus.isNullOrBlank()) {
                    ImportStatusBanner(
                        status = importStatus,
                        importing = importing,
                    )
                }
            }
        }
    }
}

@Composable
private fun ImportStatusBanner(
    status: String,
    importing: Boolean,
) {
    Surface(
        shape = RoundedCornerShape(10.dp),
        color = WizardColors.SurfaceVariant,
        border = BorderStroke(1.dp, WizardColors.Accent.copy(alpha = 0.45f)),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 12.dp, vertical = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            if (importing) {
                CircularProgressIndicator(
                    modifier = Modifier.size(16.dp),
                    strokeWidth = 2.dp,
                    color = WizardColors.Accent,
                )
            } else {
                Icon(
                    imageVector = Icons.Default.Info,
                    contentDescription = null,
                    tint = WizardColors.Accent,
                    modifier = Modifier.size(16.dp),
                )
            }
            Text(
                text = status,
                style = MaterialTheme.typography.bodySmall,
                color = WizardColors.TextPrimary,
                fontFamily = WizardMono,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun FirmwareSummaryCard(
    firmware: FirmwareInfo,
    preparing: PreparingStatus,
    onPrepareAndBoot: () -> Unit,
) {
    val heading = buildString {
        val code = firmware.modelCode?.takeIf { it.isNotBlank() }
        val name = firmware.modelName?.takeIf { it.isNotBlank() }
        when {
            code != null && name != null -> {
                append(code)
                append(" — ")
                append(name)
            }
            code != null -> append(code)
            name != null -> append(name)
            else -> append(firmware.fileName)
        }
    }

    StudioCard(modifier = Modifier.fillMaxWidth()) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.Top,
            ) {
                Column(
                    modifier = Modifier.weight(1f),
                    verticalArrangement = Arrangement.spacedBy(2.dp),
                ) {
                    Text(
                        text = heading,
                        style = MaterialTheme.typography.titleMedium,
                        color = WizardColors.TextPrimary,
                    )
                    Text(
                        text = firmware.fileName,
                        fontFamily = WizardMono,
                        fontSize = 11.sp,
                        color = WizardColors.TextMuted,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }

                Spacer(Modifier.width(8.dp))

                Md5Badge(kind = firmware.md5Kind)
            }

            if (firmware.md5Detail.isNotBlank()) {
                Text(
                    text = firmware.md5Detail,
                    fontFamily = WizardMono,
                    fontSize = 10.5.sp,
                    color = WizardColors.TextFaint,
                    lineHeight = 14.sp,
                )
            }

            HorizontalDivider(color = WizardColors.BorderSubtle)

            MetadataGridRow(
                leftLabel = "Archive Format",
                leftValue = firmware.format.ifBlank { "Unknown" },
                rightLabel = "Architecture",
                rightValue = firmware.architecture?.takeIf { it.isNotBlank() } ?: "—",
            )

            val cscBuild = listOfNotNull(
                firmware.csc?.takeIf { it.isNotBlank() },
                firmware.buildId?.takeIf { it.isNotBlank() },
            ).joinToString(" / ").ifBlank { "—" }

            MetadataGridRow(
                leftLabel = "CSC / Build ID",
                leftValue = cscBuild,
                rightLabel = "Odin Slot",
                rightValue = firmware.odinSlot?.takeIf { it.isNotBlank() } ?: "—",
            )

            MetadataGridRow(
                leftLabel = "Archive Size",
                leftValue = formatBytes(firmware.fileSize),
                rightLabel = "Unpacked Size",
                rightValue = formatBytes(firmware.totalUnpackedBytes),
            )

            if (firmware.hasBootableSystem) {
                Spacer(Modifier.height(2.dp))
                val isPreparing = preparing.active
                val ctaLabel = if (isPreparing) {
                    val stageText = preparing.stage.ifBlank { "Preparing ROM…" }
                    stageText
                } else {
                    "Prepare & Boot"
                }

                Button(
                    onClick = onPrepareAndBoot,
                    enabled = !isPreparing,
                    colors = ButtonDefaults.buttonColors(
                        containerColor = WizardColors.AccentFill,
                        contentColor = Color.White,
                        disabledContainerColor = WizardColors.SurfaceElevated,
                        disabledContentColor = WizardColors.TextMuted,
                    ),
                    shape = RoundedCornerShape(10.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(46.dp),
                ) {
                    if (isPreparing) {
                        CircularProgressIndicator(
                            modifier = Modifier.size(16.dp),
                            strokeWidth = 2.dp,
                            color = WizardColors.Accent,
                        )
                    } else {
                        Icon(
                            imageVector = Icons.Default.PlayArrow,
                            contentDescription = null,
                            modifier = Modifier.size(20.dp),
                        )
                    }
                    Spacer(Modifier.width(8.dp))
                    Text(
                        text = ctaLabel,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        fontWeight = FontWeight.SemiBold,
                    )
                }

                if (!preparing.error.isNullOrBlank()) {
                    Text(
                        text = preparing.error,
                        fontFamily = WizardMono,
                        fontSize = 11.sp,
                        color = WizardColors.Danger,
                        lineHeight = 15.sp,
                    )
                }
            }
        }
    }
}

@Composable
private fun Md5Badge(kind: String) {
    val (label, color, icon) = when (kind) {
        "Valid" -> Triple("MD5 Valid", WizardColors.Success, Icons.Default.CheckCircle)
        "Skipped" -> Triple("MD5 Skipped", WizardColors.Warning, Icons.Default.Warning)
        "Mismatch" -> Triple("MD5 Mismatch", WizardColors.Danger, Icons.Default.Close)
        else -> Triple("No MD5", WizardColors.TextMuted, Icons.Default.Info)
    }

    Surface(
        shape = RoundedCornerShape(999.dp),
        color = color.copy(alpha = 0.14f),
        border = BorderStroke(1.dp, color.copy(alpha = 0.45f)),
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 9.dp, vertical = 4.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            Icon(
                imageVector = icon,
                contentDescription = null,
                tint = color,
                modifier = Modifier.size(12.dp),
            )
            Text(
                text = label,
                fontSize = 10.5.sp,
                fontWeight = FontWeight.SemiBold,
                color = color,
                maxLines = 1,
            )
        }
    }
}

@Composable
private fun PartitionLayoutMapCard(
    partitions: List<PartitionInfo>,
    totalBytes: Long,
    selectedIndex: Int,
    onSelect: (Int) -> Unit,
) {
    val sumSizes = partitions.sumOf { it.size.coerceAtLeast(0L) }
    val denom = maxOf(totalBytes, sumSizes, 1L)
    val minFraction = (0.06f).coerceAtMost(1f / partitions.size.coerceAtLeast(1))
    val selectedPart = partitions.getOrNull(selectedIndex)

    StudioCard(modifier = Modifier.fillMaxWidth()) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    text = "Partition Layout Map",
                    style = MaterialTheme.typography.titleSmall,
                    color = WizardColors.TextPrimary,
                )
                Text(
                    text = formatBytes(denom),
                    fontFamily = WizardMono,
                    fontSize = 11.sp,
                    color = WizardColors.TextMuted,
                )
            }

            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(34.dp)
                    .clip(RoundedCornerShape(8.dp))
                    .background(WizardColors.Page)
                    .border(1.dp, WizardColors.Border, RoundedCornerShape(8.dp))
                    .padding(2.dp),
                horizontalArrangement = Arrangement.spacedBy(2.dp),
            ) {
                partitions.forEachIndexed { idx, part ->
                    val selected = idx == selectedIndex
                    val rawFraction = part.size.coerceAtLeast(0L).toDouble() / denom.toDouble()
                    val weight = maxOf(rawFraction.toFloat(), minFraction)
                    val segColor = partitionSegmentColor(part.kind, selected)

                    Box(
                        modifier = Modifier
                            .weight(weight)
                            .fillMaxSize()
                            .clip(RoundedCornerShape(5.dp))
                            .background(segColor)
                            .then(
                                if (selected) {
                                    Modifier.border(
                                        width = 1.5.dp,
                                        color = Color.White.copy(alpha = 0.85f),
                                        shape = RoundedCornerShape(5.dp),
                                    )
                                } else {
                                    Modifier
                                },
                            )
                            .clickable { onSelect(idx) },
                    )
                }
            }

            if (selectedPart != null) {
                val pct = (selectedPart.size.coerceAtLeast(0L).toDouble() / denom.toDouble()) * 100.0
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        modifier = Modifier.weight(1f),
                    ) {
                        Box(
                            modifier = Modifier
                                .size(9.dp)
                                .clip(RoundedCornerShape(2.dp))
                                .background(partitionSegmentColor(selectedPart.kind, false)),
                        )
                        Text(
                            text = selectedPart.name,
                            fontFamily = WizardMono,
                            fontSize = 11.5.sp,
                            fontWeight = FontWeight.SemiBold,
                            color = WizardColors.TextPrimary,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    Spacer(Modifier.width(8.dp))
                    Text(
                        text = String.format(
                            Locale.US,
                            "%s (%.1f%%)",
                            formatBytes(selectedPart.size),
                            pct,
                        ),
                        fontFamily = WizardMono,
                        fontSize = 11.sp,
                        color = WizardColors.TextMuted,
                        maxLines = 1,
                    )
                }
            }
        }
    }
}

@Composable
private fun PartitionTableCard(
    partitions: List<PartitionInfo>,
    selectedIndex: Int,
    onSelect: (Int) -> Unit,
) {
    StudioCard(modifier = Modifier.fillMaxWidth()) {
        Column(modifier = Modifier.fillMaxWidth()) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 16.dp, vertical = 12.dp),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    text = "Partition Table",
                    style = MaterialTheme.typography.titleSmall,
                    color = WizardColors.TextPrimary,
                )
                Surface(
                    shape = RoundedCornerShape(999.dp),
                    color = WizardColors.SurfaceElevated,
                    border = BorderStroke(1.dp, WizardColors.Border),
                ) {
                    Text(
                        text = "${partitions.size}",
                        fontFamily = WizardMono,
                        fontSize = 10.5.sp,
                        color = WizardColors.TextMuted,
                        modifier = Modifier.padding(horizontal = 8.dp, vertical = 2.dp),
                    )
                }
            }

            HorizontalDivider(color = WizardColors.BorderSubtle)

            partitions.forEachIndexed { idx, part ->
                val selected = idx == selectedIndex
                PartitionTableRow(
                    partition = part,
                    selected = selected,
                    onClick = { onSelect(idx) },
                )
                if (idx < partitions.lastIndex) {
                    HorizontalDivider(color = WizardColors.BorderSubtle)
                }
            }
        }
    }
}

@Composable
private fun PartitionTableRow(
    partition: PartitionInfo,
    selected: Boolean,
    onClick: () -> Unit,
) {
    val rowBg = if (selected) WizardColors.AccentTint else Color.Transparent
    val badgeColor = partitionSegmentColor(partition.kind, false)
    val magicCompact = formatMagicCompact(partition.magicHex).ifBlank { "—" }

    Row(
        modifier = Modifier
            .fillMaxWidth()
            .background(rowBg)
            .clickable(onClick = onClick)
            .padding(horizontal = 14.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Box(
            modifier = Modifier
                .width(3.dp)
                .height(30.dp)
                .clip(RoundedCornerShape(2.dp))
                .background(if (selected) WizardColors.Accent else Color.Transparent),
        )

        Column(
            modifier = Modifier.weight(1f),
            verticalArrangement = Arrangement.spacedBy(3.dp),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Text(
                    text = partition.name,
                    fontFamily = WizardMono,
                    fontSize = 12.5.sp,
                    fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
                    color = if (selected) WizardColors.TextPrimary else WizardColors.TextPrimary.copy(alpha = 0.92f),
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f, fill = false),
                )
                RoleBadge(
                    label = partitionBadgeLabel(partition.kind),
                    tint = badgeColor,
                )
            }

            Text(
                text = magicCompact,
                fontFamily = WizardMono,
                fontSize = 10.sp,
                color = WizardColors.TextFaint,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }

        Text(
            text = formatBytes(partition.size),
            fontFamily = WizardMono,
            fontSize = 11.5.sp,
            color = if (selected) WizardColors.Accent else WizardColors.TextMuted,
            maxLines = 1,
        )
    }
}

@Composable
private fun PartitionDetailCard(partition: PartitionInfo) {
    val badgeColor = partitionSegmentColor(partition.kind, false)

    StudioCard(modifier = Modifier.fillMaxWidth()) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column(
                    modifier = Modifier.weight(1f),
                    verticalArrangement = Arrangement.spacedBy(2.dp),
                ) {
                    Text(
                        text = "Partition Detail",
                        style = MaterialTheme.typography.labelMedium,
                        color = WizardColors.TextFaint,
                    )
                    Text(
                        text = partition.name,
                        fontFamily = WizardMono,
                        fontSize = 14.sp,
                        fontWeight = FontWeight.SemiBold,
                        color = WizardColors.TextPrimary,
                    )
                }

                Spacer(Modifier.width(8.dp))

                RoleBadge(
                    label = partitionBadgeLabel(partition.kind),
                    tint = badgeColor,
                )
            }

            HorizontalDivider(color = WizardColors.BorderSubtle)

            MetadataGridRow(
                leftLabel = "Size (IEC)",
                leftValue = formatBytes(partition.size),
                rightLabel = "Exact Bytes",
                rightValue = String.format(Locale.US, "%,d B", partition.size),
            )

            DetailBlock(
                label = "Magic Header",
                value = formatMagicWithAscii(partition.magicHex).ifBlank { "—" },
            )

            partition.bootImg?.let { boot ->
                HorizontalDivider(color = WizardColors.BorderSubtle)
                BootImgDetailSection(boot)
            }

            partition.sparse?.let { sparse ->
                HorizontalDivider(color = WizardColors.BorderSubtle)
                SparseDetailSection(sparse)
            }

            partition.pit?.let { pit ->
                HorizontalDivider(color = WizardColors.BorderSubtle)
                PitDetailSection(pit)
            }
        }
    }
}

@Composable
private fun BootImgDetailSection(boot: BootImgInfo) {
    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Text(
            text = "Android Boot Image",
            style = MaterialTheme.typography.titleSmall,
            color = WizardColors.Accent,
        )

        MetadataGridRow(
            leftLabel = "Magic",
            leftValue = boot.magic.ifBlank { "—" },
            rightLabel = "Header Version",
            rightValue = "v${boot.headerVersion}",
        )

        MetadataGridRow(
            leftLabel = "OS Version",
            leftValue = boot.osVersionString?.takeIf { it.isNotBlank() } ?: "—",
            rightLabel = "Board Name",
            rightValue = boot.boardName.ifBlank { "—" },
        )

        MetadataGridRow(
            leftLabel = "Kernel Size",
            leftValue = formatBytes(boot.kernelSize),
            rightLabel = "Kernel Addr",
            rightValue = formatHexAddr(boot.kernelAddr),
        )

        MetadataGridRow(
            leftLabel = "Ramdisk Size",
            leftValue = formatBytes(boot.ramdiskSize),
            rightLabel = "Page Size",
            rightValue = String.format(Locale.US, "%,d B", boot.pageSize),
        )

        if (boot.cmdline.isNotBlank()) {
            DetailBlock(
                label = "Kernel Cmdline",
                value = boot.cmdline,
            )
        }
    }
}

@Composable
private fun SparseDetailSection(sparse: SparseInfo) {
    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Text(
            text = "Android Sparse Image",
            style = MaterialTheme.typography.titleSmall,
            color = WizardColors.Accent,
        )

        MetadataGridRow(
            leftLabel = "Format Version",
            leftValue = "${sparse.majorVersion}.${sparse.minorVersion}",
            rightLabel = "Block Size",
            rightValue = String.format(Locale.US, "%,d B", sparse.blkSz),
        )

        MetadataGridRow(
            leftLabel = "Total Blocks",
            leftValue = String.format(Locale.US, "%,d", sparse.totalBlks),
            rightLabel = "Total Chunks",
            rightValue = String.format(Locale.US, "%,d", sparse.totalChunks),
        )

        DetailBlock(
            label = "Uncompressed Size",
            value = "${formatBytes(sparse.uncompressedBytes)} (${String.format(Locale.US, "%,d B", sparse.uncompressedBytes)})",
        )
    }
}

@Composable
private fun PitDetailSection(pit: PitInfo) {
    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Text(
            text = "Partition Information Table (PIT)",
            style = MaterialTheme.typography.titleSmall,
            color = WizardColors.Accent,
        )

        MetadataGridRow(
            leftLabel = "Entry Count",
            leftValue = "${pit.entryCount}",
            rightLabel = "Gang Name",
            rightValue = pit.gangName.ifBlank { "—" },
        )

        DetailBlock(
            label = "Project Name",
            value = pit.projectName.ifBlank { "—" },
        )
    }
}

@Composable
private fun StudioCard(
    modifier: Modifier = Modifier,
    content: @Composable () -> Unit,
) {
    Surface(
        modifier = modifier,
        shape = RoundedCornerShape(14.dp),
        color = WizardColors.Surface,
        border = BorderStroke(1.dp, WizardColors.Border),
        content = content,
    )
}

@Composable
private fun RoleBadge(
    label: String,
    tint: Color,
) {
    Surface(
        shape = RoundedCornerShape(5.dp),
        color = tint.copy(alpha = 0.22f),
        border = BorderStroke(1.dp, tint.copy(alpha = 0.55f)),
    ) {
        Text(
            text = label,
            fontFamily = WizardMono,
            fontSize = 9.5.sp,
            fontWeight = FontWeight.SemiBold,
            color = WizardColors.TextPrimary.copy(alpha = 0.92f),
            maxLines = 1,
            modifier = Modifier.padding(horizontal = 6.dp, vertical = 2.dp),
        )
    }
}

@Composable
private fun MetadataGridRow(
    leftLabel: String,
    leftValue: String,
    rightLabel: String,
    rightValue: String,
) {
    Row(
        modifier = Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        MetadataCell(
            label = leftLabel,
            value = leftValue,
            modifier = Modifier.weight(1f),
        )
        MetadataCell(
            label = rightLabel,
            value = rightValue,
            modifier = Modifier.weight(1f),
        )
    }
}

@Composable
private fun MetadataCell(
    label: String,
    value: String,
    modifier: Modifier = Modifier,
) {
    Column(
        modifier = modifier,
        verticalArrangement = Arrangement.spacedBy(2.dp),
    ) {
        Text(
            text = label,
            style = MaterialTheme.typography.labelSmall,
            color = WizardColors.TextFaint,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        Text(
            text = value,
            fontFamily = WizardMono,
            fontSize = 12.sp,
            color = WizardColors.TextPrimary,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@Composable
private fun DetailBlock(
    label: String,
    value: String,
) {
    Column(
        modifier = Modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Text(
            text = label,
            style = MaterialTheme.typography.labelSmall,
            color = WizardColors.TextFaint,
        )
        Surface(
            shape = RoundedCornerShape(8.dp),
            color = WizardColors.Page,
            border = BorderStroke(1.dp, WizardColors.BorderSubtle),
            modifier = Modifier.fillMaxWidth(),
        ) {
            Text(
                text = value,
                fontFamily = WizardMono,
                fontSize = 11.5.sp,
                lineHeight = 16.sp,
                color = WizardColors.TextPrimary,
                modifier = Modifier.padding(horizontal = 10.dp, vertical = 8.dp),
            )
        }
    }
}
