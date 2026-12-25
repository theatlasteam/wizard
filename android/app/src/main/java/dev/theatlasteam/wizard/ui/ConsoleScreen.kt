package dev.theatlasteam.wizard.ui

import androidx.compose.foundation.background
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
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.Done
import androidx.compose.material.icons.filled.Info
import androidx.compose.material3.FilterChip
import androidx.compose.material3.FilterChipDefaults
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.theatlasteam.wizard.model.ConsoleLogLine
import dev.theatlasteam.wizard.model.LogFilter
import dev.theatlasteam.wizard.model.formatTimestamp
import dev.theatlasteam.wizard.ui.theme.WizardColors
import dev.theatlasteam.wizard.ui.theme.WizardMono
import java.util.Locale

private val LOG_ROW_STRIPE = Color(0x06FFFFFF)

@Composable
fun ConsoleScreen(
    uiState: WizardUiState,
    logs: List<ConsoleLogLine>,
    viewModel: WizardViewModel,
    modifier: Modifier = Modifier,
) {
    val activeFilter = uiState.logFilter
    val filtered = remember(logs, activeFilter) {
        if (activeFilter == LogFilter.ALL) {
            logs
        } else {
            logs.filter { matchesFilter(it, activeFilter) }
        }
    }

    val listState = rememberLazyListState()
    LaunchedEffect(filtered.size, uiState.autoScrollLogs) {
        if (uiState.autoScrollLogs && filtered.isNotEmpty()) {
            listState.scrollToItem(filtered.lastIndex)
        }
    }

    val vm = uiState.snapshot.vm
    val activeModel = vm.activePresetModel.ifBlank { "—" }

    Column(
        modifier = modifier
            .fillMaxSize()
            .background(WizardColors.Page),
    ) {
        // Filter chip row
        LazyRow(
            modifier = Modifier
                .fillMaxWidth()
                .background(WizardColors.Surface),
            contentPadding = PaddingValues(horizontal = 14.dp, vertical = 8.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            items(LogFilter.entries, key = { it.name }) { filter ->
                val selected = filter == activeFilter
                FilterChip(
                    selected = selected,
                    onClick = { viewModel.setLogFilter(filter) },
                    label = {
                        Text(
                            text = filter.label,
                            fontSize = 12.sp,
                            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
                            maxLines = 1,
                        )
                    },
                    colors = FilterChipDefaults.filterChipColors(
                        containerColor = WizardColors.SurfaceVariant,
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

        // Compact toolbar row
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .background(WizardColors.Surface)
                .padding(start = 14.dp, end = 6.dp, bottom = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text(
                text = "${filtered.size}/${logs.size} lines • $activeModel",
                fontFamily = WizardMono,
                fontSize = 11.sp,
                color = WizardColors.TextFaint,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )

            FilterChip(
                selected = uiState.autoScrollLogs,
                onClick = { viewModel.toggleAutoScrollLogs() },
                leadingIcon = if (uiState.autoScrollLogs) {
                    {
                        Icon(
                            imageVector = Icons.Default.Done,
                            contentDescription = null,
                            modifier = Modifier.size(14.dp),
                        )
                    }
                } else {
                    null
                },
                label = {
                    Text(
                        text = "Auto-scroll",
                        fontSize = 11.sp,
                        maxLines = 1,
                    )
                },
                colors = FilterChipDefaults.filterChipColors(
                    containerColor = WizardColors.SurfaceVariant,
                    labelColor = WizardColors.TextMuted,
                    selectedContainerColor = WizardColors.AccentTint,
                    selectedLabelColor = WizardColors.Accent,
                    selectedLeadingIconColor = WizardColors.Accent,
                ),
                border = FilterChipDefaults.filterChipBorder(
                    enabled = true,
                    selected = uiState.autoScrollLogs,
                    borderColor = WizardColors.Border,
                    selectedBorderColor = WizardColors.Accent,
                ),
                modifier = Modifier.height(32.dp),
            )

            TextButton(
                onClick = { viewModel.clearLogs() },
                enabled = logs.isNotEmpty(),
                contentPadding = PaddingValues(horizontal = 8.dp, vertical = 4.dp),
            ) {
                Icon(
                    imageVector = Icons.Default.Delete,
                    contentDescription = "Clear logs",
                    modifier = Modifier.size(15.dp),
                    tint = if (logs.isNotEmpty()) WizardColors.TextMuted else WizardColors.TextFaint,
                )
                Spacer(Modifier.width(4.dp))
                Text(
                    text = "Clear",
                    fontSize = 12.sp,
                    color = if (logs.isNotEmpty()) WizardColors.TextMuted else WizardColors.TextFaint,
                )
            }
        }

        HorizontalDivider(color = WizardColors.Border)

        // Log stream
        if (filtered.isEmpty()) {
            Box(
                modifier = Modifier
                    .weight(1f)
                    .fillMaxWidth()
                    .background(WizardColors.Page)
                    .padding(24.dp),
                contentAlignment = Alignment.Center,
            ) {
                Column(
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Icon(
                        imageVector = Icons.Default.Info,
                        contentDescription = null,
                        tint = WizardColors.TextFaint,
                        modifier = Modifier.size(24.dp),
                    )
                    Text(
                        text = if (logs.isEmpty()) "No console output" else "No matching lines",
                        style = MaterialTheme.typography.titleSmall,
                        color = WizardColors.TextMuted,
                    )
                    Text(
                        text = if (logs.isEmpty()) {
                            "Import firmware or boot TouchWiz to stream logcat, kernel, and Odin telemetry."
                        } else {
                            "Switch filter from ${activeFilter.label} to view other log streams."
                        },
                        style = MaterialTheme.typography.bodySmall,
                        color = WizardColors.TextFaint,
                    )
                }
            }
        } else {
            LazyColumn(
                state = listState,
                modifier = Modifier
                    .weight(1f)
                    .fillMaxWidth()
                    .background(WizardColors.Page),
                contentPadding = PaddingValues(vertical = 6.dp),
            ) {
                itemsIndexed(
                    items = filtered,
                    key = { idx, line -> "$idx:${line.tsMs}:${line.level}:${line.source}" },
                ) { index, line ->
                    ConsoleLogRow(
                        line = line,
                        striped = (index % 2 == 1),
                    )
                }
            }
        }

        HorizontalDivider(color = WizardColors.Border)

        // Bottom status bar
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .background(WizardColors.Surface)
                .padding(horizontal = 14.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Text(
                text = "Transport: ${vm.transportLabel}",
                fontFamily = WizardMono,
                fontSize = 10.5.sp,
                color = WizardColors.TextMuted,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f, fill = false),
            )

            Spacer(Modifier.width(10.dp))

            Text(
                text = "Serial: ${vm.serial?.takeIf { it.isNotBlank() } ?: "—"}",
                fontFamily = WizardMono,
                fontSize = 10.5.sp,
                color = WizardColors.TextMuted,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )

            Spacer(Modifier.width(10.dp))

            Text(
                text = "$activeModel · ${activeFilter.label}",
                fontFamily = WizardMono,
                fontSize = 10.5.sp,
                color = WizardColors.TextFaint,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun ConsoleLogRow(
    line: ConsoleLogLine,
    striped: Boolean,
) {
    val levelUpper = line.level.uppercase(Locale.US)
    val levelColor = logLevelColor(levelUpper)
    val timestampText = formatLogTimestamp(line.tsMs)

    Row(
        modifier = Modifier
            .fillMaxWidth()
            .background(if (striped) LOG_ROW_STRIPE else Color.Transparent)
            .padding(horizontal = 12.dp, vertical = 3.dp),
        verticalAlignment = Alignment.Top,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Text(
            text = timestampText,
            fontFamily = WizardMono,
            fontSize = 10.5.sp,
            lineHeight = 15.sp,
            color = WizardColors.TextFaint,
            maxLines = 1,
        )

        Text(
            text = levelUpper.padEnd(4, ' '),
            fontFamily = WizardMono,
            fontSize = 10.5.sp,
            lineHeight = 15.sp,
            fontWeight = FontWeight.SemiBold,
            color = levelColor,
            maxLines = 1,
        )

        Column(
            modifier = Modifier.weight(1f),
            verticalArrangement = Arrangement.spacedBy(1.dp),
        ) {
            if (line.source.isNotBlank()) {
                Text(
                    text = line.source,
                    fontFamily = WizardMono,
                    fontSize = 9.5.sp,
                    lineHeight = 12.sp,
                    color = WizardColors.TextMuted,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            Text(
                text = line.message,
                fontFamily = WizardMono,
                fontSize = 11.sp,
                lineHeight = 15.sp,
                color = WizardColors.TextPrimary.copy(alpha = 0.94f),
                softWrap = true,
            )
        }
    }
}

private fun matchesFilter(line: ConsoleLogLine, filter: LogFilter): Boolean {
    return when (filter) {
        LogFilter.ALL -> true
        LogFilter.LOGCAT -> line.source.equals("logcat", ignoreCase = true)
        LogFilter.ODIN -> line.level.equals("ODIN", ignoreCase = true)
        LogFilter.KERNEL -> line.level.equals("KERN", ignoreCase = true)
        LogFilter.WARN_ERR ->
            line.level.equals("WARN", ignoreCase = true) ||
                line.level.equals("ERR", ignoreCase = true)
    }
}

private fun logLevelColor(levelUpper: String): Color {
    return when (levelUpper) {
        "ODIN" -> WizardColors.Accent
        "KERN" -> WizardColors.Success
        "INFO" -> WizardColors.TextMuted
        "WARN" -> WizardColors.Warning
        "ERR" -> WizardColors.Danger
        else -> WizardColors.TextMuted
    }
}

private fun formatLogTimestamp(tsMs: Long): String {
    val safe = tsMs.coerceAtLeast(0L)
    return if (safe >= 1_000_000_000_000L) {
        "[${formatTimestamp(safe)}]"
    } else {
        val secs = safe / 1000L
        val ms = safe % 1000L
        String.format(Locale.US, "[%3d.%03d]", secs, ms)
    }
}
