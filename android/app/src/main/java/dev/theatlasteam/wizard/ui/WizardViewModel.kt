package dev.theatlasteam.wizard.ui

import android.content.Context
import android.graphics.Bitmap
import android.net.Uri
import android.provider.OpenableColumns
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import dev.theatlasteam.wizard.model.ConsoleLogLine
import dev.theatlasteam.wizard.model.DevicePresetInfo
import dev.theatlasteam.wizard.model.DisplayMode
import dev.theatlasteam.wizard.model.LogFilter
import dev.theatlasteam.wizard.model.WizardSnapshot
import dev.theatlasteam.wizard.model.WizardTab
import dev.theatlasteam.wizard.model.parseLogsJson
import dev.theatlasteam.wizard.model.parseResultJson
import dev.theatlasteam.wizard.model.parseSnapshotJson
import dev.theatlasteam.wizard.nativebridge.WizardNative
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import java.io.File
import java.io.FileOutputStream
import java.nio.ByteBuffer
import java.util.Locale
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import kotlin.math.roundToInt

data class FrameRenderState(
    val imageBitmap: ImageBitmap? = null,
    val width: Int = 0,
    val height: Int = 0,
    val frameGen: Long = 0L,
    val isLive: Boolean = false,
)

data class WizardUiState(
    val initialized: Boolean = false,
    val snapshot: WizardSnapshot = WizardSnapshot(),
    val activeTab: WizardTab = WizardTab.EMULATOR,
    val romFocused: Boolean = false,
    val selectedRomDir: String? = null,
    val selectedBootableFirmwarePath: String? = null,
    val selectedFirmwareIndex: Int = 0,
    val selectedPartitionIndex: Int = 0,
    val logFilter: LogFilter = LogFilter.ALL,
    val autoScrollLogs: Boolean = true,
    val fullscreen: Boolean = false,
    val importing: Boolean = false,
    val importStatus: String? = null,
    val actionError: String? = null,
    val lastKeyNote: String = "Tap keys or screen",
    val totalLogCount: Int = 0,
)

private sealed interface InputCommand {
    data class Touch(val nx: Float, val ny: Float, val pressed: Boolean) : InputCommand
    data class TapKey(val keyName: String) : InputCommand
}

class WizardViewModel : ViewModel() {
    companion object {
        private const val MAX_LOG_LINES = 4096
        private const val INITIAL_FRAME_BYTES = 720 * 1280 * 4
        private const val MAX_STATIC_WIDTH = 480
        private const val MAX_STATIC_HEIGHT = 854
        private const val COPY_BUFFER_BYTES = 128 * 1024
        private const val IMPORT_PROGRESS_STEP_BYTES = 2L * 1024L * 1024L
    }

    private val _uiState = MutableStateFlow(WizardUiState())
    val uiState: StateFlow<WizardUiState> = _uiState.asStateFlow()

    private val _logs = MutableStateFlow<List<ConsoleLogLine>>(emptyList())
    val logs: StateFlow<List<ConsoleLogLine>> = _logs.asStateFlow()

    private val _frameState = MutableStateFlow(FrameRenderState())
    val frameState: StateFlow<FrameRenderState> = _frameState.asStateFlow()

    private val initializedFlag = AtomicBoolean(false)
    private val nextLogIndex = AtomicInteger(0)
    private val logGeneration = AtomicInteger(0)
    private val pollWake = Channel<Unit>(Channel.CONFLATED)
    private val frameWake = Channel<Unit>(Channel.CONFLATED)
    private val inputQueue = Channel<InputCommand>(Channel.UNLIMITED)

    @Volatile
    private var appFilesDir: File? = null

    fun initialize(context: Context) {
        if (!initializedFlag.compareAndSet(false, true)) return
        val appContext = context.applicationContext
        val filesDir = appContext.filesDir
        val cacheDir = appContext.cacheDir
        val nativeLibDir = appContext.applicationInfo.nativeLibraryDir
        appFilesDir = filesDir

        viewModelScope.launch(Dispatchers.IO) {
            try {
                val rawSnapshot = WizardNative.nativeInit(
                    nativeLibDir = nativeLibDir,
                    filesDir = filesDir.absolutePath,
                    cacheDir = cacheDir.absolutePath,
                )
                var snapshot = parseSnapshotJson(rawSnapshot)
                if (!snapshot.vm.running && snapshot.vm.displayMode != DisplayMode.ODIN) {
                    WizardNative.nativeSelectPreset(snapshot.vm.activePresetModel, DisplayMode.ODIN)
                    snapshot = parseSnapshotJson(WizardNative.nativeGetSnapshotJson())
                }

                val firstRom = snapshot.cachedRoms.firstOrNull()?.outputDir
                val firstBootableFw = snapshot.firmwares.firstOrNull { it.hasBootableSystem }?.path

                _uiState.update { state ->
                    state.copy(
                        initialized = true,
                        snapshot = snapshot,
                        romFocused = false,
                        selectedRomDir = firstRom,
                        selectedBootableFirmwarePath = firstBootableFw,
                        selectedFirmwareIndex = if (snapshot.firmwares.isNotEmpty()) 0 else 0,
                        selectedPartitionIndex = 0,
                        totalLogCount = snapshot.logCount,
                        actionError = null,
                    )
                }

                startInputLoop()
                startTelemetryLoop()
                startFrameLoop()
            } catch (t: Throwable) {
                _uiState.update { state ->
                    state.copy(
                        initialized = true,
                        actionError = "Native init failed: ${t.message ?: t.javaClass.simpleName}",
                    )
                }
            }
        }
    }

    private fun startInputLoop() {
        viewModelScope.launch(Dispatchers.IO) {
            for (cmd in inputQueue) {
                try {
                    when (cmd) {
                        is InputCommand.Touch -> {
                            WizardNative.nativeSendTouch(
                                cmd.nx.coerceIn(0f, 1f),
                                cmd.ny.coerceIn(0f, 1f),
                                cmd.pressed,
                            )
                        }

                        is InputCommand.TapKey -> {
                            WizardNative.nativeTapAndroidKey(cmd.keyName)
                        }
                    }
                } catch (_: Throwable) {
                    // Input events are best-effort while VM state transitions.
                }
            }
        }
    }

    private fun startTelemetryLoop() {
        viewModelScope.launch(Dispatchers.IO) {
            while (isActive) {
                val intervalMs = try {
                    val snap = parseSnapshotJson(WizardNative.nativeGetSnapshotJson())
                    applySnapshot(snap)
                    pollNewLogs()
                    if (snap.vm.running || snap.preparing.active) 200L else 1500L
                } catch (t: Throwable) {
                    _uiState.update { state ->
                        if (state.actionError == null) {
                            state.copy(actionError = "Telemetry error: ${t.message ?: t.javaClass.simpleName}")
                        } else {
                            state
                        }
                    }
                    1500L
                }

                withTimeoutOrNull(intervalMs) {
                    pollWake.receive()
                }
            }
        }
    }

    private fun startFrameLoop() {
        viewModelScope.launch(Dispatchers.IO) {
            val bitmaps = arrayOfNulls<Bitmap>(2)
            val imageBitmaps = arrayOfNulls<ImageBitmap>(2)
            var frontIdx = 0
            var pixelBuffer = ByteBuffer.allocateDirect(INITIAL_FRAME_BYTES)
            val meta = IntArray(4)

            var lastLiveCount = 0L
            var staticGen = 0L
            var lastStaticKey: StaticRenderKey? = null

            fun ensureBufferCapacity(requiredBytes: Int) {
                if (requiredBytes > pixelBuffer.capacity()) {
                    val nextCap = maxOf(requiredBytes, pixelBuffer.capacity() * 2)
                    pixelBuffer = ByteBuffer.allocateDirect(nextCap)
                }
            }

            fun acquireBackBitmap(width: Int, height: Int): Pair<Int, Bitmap> {
                val backIdx = (frontIdx + 1) and 1
                val existing = bitmaps[backIdx]
                val bitmap = if (existing != null && existing.width == width && existing.height == height) {
                    existing
                } else {
                    val fresh = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
                    bitmaps[backIdx] = fresh
                    imageBitmaps[backIdx] = fresh.asImageBitmap()
                    fresh
                }
                return backIdx to bitmap
            }

            while (isActive) {
                val snap = _uiState.value.snapshot
                if (snap.vm.running) {
                    lastStaticKey = null
                    try {
                        WizardNative.nativeWaitForFrame(lastLiveCount, 120)
                        if (!_uiState.value.snapshot.vm.running) {
                            continue
                        }

                        pixelBuffer.clear()
                        var polled = WizardNative.nativePollFrame(lastLiveCount, pixelBuffer, meta)
                        if (polled == -1L && meta[3] > 0) {
                            ensureBufferCapacity(meta[3])
                            pixelBuffer.clear()
                            polled = WizardNative.nativePollFrame(lastLiveCount, pixelBuffer, meta)
                        }

                        if (polled > 0L && polled != lastLiveCount) {
                            val w = meta[0]
                            val h = meta[1]
                            val neededBytes = w * h * 4
                            if (w > 0 && h > 0 && neededBytes > 0 && neededBytes <= pixelBuffer.capacity()) {
                                val (backIdx, backBitmap) = acquireBackBitmap(w, h)
                                pixelBuffer.position(0)
                                pixelBuffer.limit(neededBytes)
                                backBitmap.copyPixelsFromBuffer(pixelBuffer)
                                frontIdx = backIdx
                                lastLiveCount = polled
                                val img = imageBitmaps[backIdx]
                                _frameState.value = FrameRenderState(
                                    imageBitmap = img,
                                    width = w,
                                    height = h,
                                    frameGen = polled,
                                    isLive = true,
                                )
                            }
                        }
                    } catch (_: Throwable) {
                        delay(50)
                    }
                } else {
                    lastLiveCount = 0L
                    val mode = snap.vm.displayMode
                    val model = snap.vm.activePresetModel
                    val preset = snap.presets.firstOrNull { it.model.equals(model, ignoreCase = true) }
                    val (w, h) = staticRenderSize(preset)
                    val key = StaticRenderKey(mode, model, w, h)

                    if (key != lastStaticKey) {
                        try {
                            val neededBytes = w * h * 4
                            ensureBufferCapacity(neededBytes)
                            pixelBuffer.clear()
                            val hasPixels = WizardNative.nativeRenderStaticDisplay(
                                displayMode = mode,
                                presetModel = model,
                                width = w,
                                height = h,
                                dstBuffer = pixelBuffer,
                            )
                            staticGen += 1L
                            if (hasPixels) {
                                val (backIdx, backBitmap) = acquireBackBitmap(w, h)
                                pixelBuffer.position(0)
                                pixelBuffer.limit(neededBytes)
                                backBitmap.copyPixelsFromBuffer(pixelBuffer)
                                frontIdx = backIdx
                                _frameState.value = FrameRenderState(
                                    imageBitmap = imageBitmaps[backIdx],
                                    width = w,
                                    height = h,
                                    frameGen = staticGen,
                                    isLive = false,
                                )
                            } else {
                                _frameState.value = FrameRenderState(
                                    imageBitmap = null,
                                    width = 0,
                                    height = 0,
                                    frameGen = staticGen,
                                    isLive = false,
                                )
                            }
                            lastStaticKey = key
                        } catch (_: Throwable) {
                            lastStaticKey = key
                        }
                    }

                    withTimeoutOrNull(80L) {
                        frameWake.receive()
                    }
                }
            }
        }
    }

    private fun staticRenderSize(preset: DevicePresetInfo?): Pair<Int, Int> {
        val rawW = preset?.screenWidth ?: 720
        val rawH = preset?.screenHeight ?: 1280
        if (rawW <= 0 || rawH <= 0) return 480 to 853
        val scaleW = MAX_STATIC_WIDTH.toFloat() / rawW.toFloat()
        val scaleH = MAX_STATIC_HEIGHT.toFloat() / rawH.toFloat()
        val scale = minOf(1f, scaleW, scaleH)
        val w = (rawW * scale).roundToInt().coerceAtLeast(160)
        val h = (rawH * scale).roundToInt().coerceAtLeast(240)
        return w to h
    }

    private fun applySnapshot(snapshot: WizardSnapshot) {
        _uiState.update { state ->
            val validRom = state.selectedRomDir?.takeIf { dir ->
                snapshot.cachedRoms.any { it.outputDir == dir }
            } ?: snapshot.cachedRoms.firstOrNull()?.outputDir

            val validBootableFw = state.selectedBootableFirmwarePath?.takeIf { path ->
                snapshot.firmwares.any { it.path == path && it.hasBootableSystem }
            } ?: snapshot.firmwares.firstOrNull { it.hasBootableSystem }?.path

            val fwIdx = if (snapshot.firmwares.isEmpty()) {
                0
            } else {
                state.selectedFirmwareIndex.coerceIn(0, snapshot.firmwares.lastIndex)
            }
            val partCount = snapshot.firmwares.getOrNull(fwIdx)?.partitions?.size ?: 0
            val partIdx = if (partCount == 0) 0 else state.selectedPartitionIndex.coerceIn(0, partCount - 1)

            state.copy(
                snapshot = snapshot,
                selectedRomDir = validRom,
                selectedBootableFirmwarePath = validBootableFw,
                selectedFirmwareIndex = fwIdx,
                selectedPartitionIndex = partIdx,
                totalLogCount = snapshot.logCount,
            )
        }
        if (snapshot.vm.running) {
            frameWake.trySend(Unit)
        }
    }

    private fun pollNewLogs() {
        val gen = logGeneration.get()
        val since = nextLogIndex.get()
        val result = parseLogsJson(WizardNative.nativePollLogsJson(since))
        if (logGeneration.get() != gen) return

        val reset = result.nextIndex < since
        if (reset) {
            nextLogIndex.set(result.nextIndex)
            val trimmed = if (result.lines.size > MAX_LOG_LINES) {
                result.lines.takeLast(MAX_LOG_LINES)
            } else {
                result.lines
            }
            _logs.value = trimmed
            return
        }

        if (result.lines.isEmpty()) {
            nextLogIndex.set(result.nextIndex)
            return
        }

        nextLogIndex.set(result.nextIndex)
        _logs.update { current ->
            val combined = ArrayList<ConsoleLogLine>(
                (current.size + result.lines.size).coerceAtMost(MAX_LOG_LINES),
            )
            val overflow = (current.size + result.lines.size) - MAX_LOG_LINES
            if (overflow > 0) {
                if (overflow < current.size) {
                    combined.addAll(current.subList(overflow, current.size))
                }
                val newStart = (overflow - current.size).coerceAtLeast(0)
                if (newStart < result.lines.size) {
                    combined.addAll(result.lines.subList(newStart, result.lines.size))
                }
            } else {
                combined.addAll(current)
                combined.addAll(result.lines)
            }
            combined
        }
    }

    private fun wakeLoops() {
        pollWake.trySend(Unit)
        frameWake.trySend(Unit)
    }

    fun selectTab(tab: WizardTab) {
        _uiState.update { it.copy(activeTab = tab) }
    }

    fun selectRom(romDir: String?) {
        val rom = romDir?.let { dir ->
            _uiState.value.snapshot.cachedRoms.firstOrNull { it.outputDir == dir }
        }
        _uiState.update {
            it.copy(
                romFocused = rom != null,
                selectedRomDir = rom?.outputDir,
            )
        }
        if (rom != null && !_uiState.value.snapshot.vm.running) {
            viewModelScope.launch(Dispatchers.IO) {
                try {
                    WizardNative.nativeSelectPreset(rom.modelCode, DisplayMode.TOUCHWIZ_HOME)
                    applySnapshot(parseSnapshotJson(WizardNative.nativeGetSnapshotJson()))
                    frameWake.trySend(Unit)
                } catch (t: Throwable) {
                    _uiState.update { it.copy(actionError = "Preset update failed: ${t.message}") }
                }
            }
        }
    }

    fun selectBootableFirmware(firmwarePath: String?) {
        val fw = firmwarePath?.let { p ->
            _uiState.value.snapshot.firmwares.firstOrNull { it.path == p && it.hasBootableSystem }
        }
        _uiState.update {
            it.copy(
                selectedBootableFirmwarePath = fw?.path,
                romFocused = false,
            )
        }
        val model = fw?.modelCode
        if (!model.isNullOrBlank() && !_uiState.value.snapshot.vm.running) {
            viewModelScope.launch(Dispatchers.IO) {
                try {
                    WizardNative.nativeSelectPreset(model, DisplayMode.ODIN)
                    applySnapshot(parseSnapshotJson(WizardNative.nativeGetSnapshotJson()))
                    frameWake.trySend(Unit)
                } catch (_: Throwable) {
                }
            }
        }
    }

    fun selectPreset(model: String) {
        _uiState.update { it.copy(romFocused = false) }
        viewModelScope.launch(Dispatchers.IO) {
            try {
                val running = _uiState.value.snapshot.vm.running
                val mode = if (running) _uiState.value.snapshot.vm.displayMode else DisplayMode.ODIN
                WizardNative.nativeSelectPreset(model, mode)
                applySnapshot(parseSnapshotJson(WizardNative.nativeGetSnapshotJson()))
                wakeLoops()
            } catch (t: Throwable) {
                _uiState.update { it.copy(actionError = "Failed to select preset: ${t.message}") }
            }
        }
    }

    fun setDisplayMode(displayMode: Int) {
        val mode = displayMode.coerceIn(DisplayMode.ODIN, DisplayMode.POWERED_OFF)
        _uiState.update { it.copy(romFocused = (mode == DisplayMode.TOUCHWIZ_HOME)) }
        viewModelScope.launch(Dispatchers.IO) {
            try {
                val model = _uiState.value.snapshot.vm.activePresetModel
                WizardNative.nativeSelectPreset(model, mode)
                applySnapshot(parseSnapshotJson(WizardNative.nativeGetSnapshotJson()))
                wakeLoops()
            } catch (t: Throwable) {
                _uiState.update { it.copy(actionError = "Failed to change display mode: ${t.message}") }
            }
        }
    }

    fun bootActive() {
        val state = _uiState.value
        val romDir = state.selectedRomDir
        val fwPath = state.selectedBootableFirmwarePath
            ?: state.snapshot.firmwares.getOrNull(state.selectedFirmwareIndex)
                ?.takeIf { it.hasBootableSystem }?.path

        when {
            state.romFocused && romDir != null -> bootRom(romDir)
            fwPath != null -> prepareAndBootFirmware(fwPath)
            romDir != null -> bootRom(romDir)
            else -> _uiState.update {
                it.copy(actionError = "Import a bootable Samsung firmware package or select a cached ROM first.")
            }
        }
    }

    fun bootRom(romDir: String) {
        _uiState.update { it.copy(actionError = null, romFocused = true, selectedRomDir = romDir) }
        viewModelScope.launch(Dispatchers.IO) {
            try {
                val result = parseResultJson(WizardNative.nativeBootRom(romDir))
                if (!result.ok) {
                    _uiState.update {
                        it.copy(actionError = result.error ?: result.message ?: "Failed to boot ROM")
                    }
                }
                applySnapshot(parseSnapshotJson(WizardNative.nativeGetSnapshotJson()))
                wakeLoops()
            } catch (t: Throwable) {
                _uiState.update { it.copy(actionError = "Boot failed: ${t.message ?: t.javaClass.simpleName}") }
            }
        }
    }

    fun prepareAndBootFirmware(firmwarePath: String) {
        _uiState.update {
            it.copy(
                actionError = null,
                selectedBootableFirmwarePath = firmwarePath,
                romFocused = false,
            )
        }
        viewModelScope.launch(Dispatchers.IO) {
            try {
                val result = parseResultJson(WizardNative.nativePrepareAndBootFirmware(firmwarePath))
                if (!result.ok) {
                    _uiState.update {
                        it.copy(actionError = result.error ?: result.message ?: "Failed to prepare firmware")
                    }
                }
                applySnapshot(parseSnapshotJson(WizardNative.nativeGetSnapshotJson()))
                wakeLoops()
            } catch (t: Throwable) {
                _uiState.update {
                    it.copy(actionError = "Prepare & boot failed: ${t.message ?: t.javaClass.simpleName}")
                }
            }
        }
    }

    fun stopVm() {
        viewModelScope.launch(Dispatchers.IO) {
            try {
                WizardNative.nativeStopVm()
                applySnapshot(parseSnapshotJson(WizardNative.nativeGetSnapshotJson()))
                wakeLoops()
            } catch (t: Throwable) {
                _uiState.update { it.copy(actionError = "Stop failed: ${t.message ?: t.javaClass.simpleName}") }
            }
        }
    }

    fun rescanLibrary() {
        viewModelScope.launch(Dispatchers.IO) {
            try {
                val snapshot = parseSnapshotJson(WizardNative.nativeRescanLibrary())
                applySnapshot(snapshot)
                wakeLoops()
            } catch (t: Throwable) {
                _uiState.update { it.copy(actionError = "Rescan failed: ${t.message ?: t.javaClass.simpleName}") }
            }
        }
    }

    fun sendTouch(nx: Float, ny: Float, pressed: Boolean) {
        inputQueue.trySend(InputCommand.Touch(nx, ny, pressed))
        if (pressed) {
            val pctX = (nx.coerceIn(0f, 1f) * 100f).roundToInt()
            val pctY = (ny.coerceIn(0f, 1f) * 100f).roundToInt()
            _uiState.update { it.copy(lastKeyNote = "Touch $pctX%, $pctY%") }
        }
    }

    fun tapKey(keyName: String) {
        inputQueue.trySend(InputCommand.TapKey(keyName))
        _uiState.update { it.copy(lastKeyNote = "Key: $keyName") }
    }

    fun setLogFilter(filter: LogFilter) {
        _uiState.update { it.copy(logFilter = filter) }
    }

    fun toggleAutoScrollLogs() {
        _uiState.update { it.copy(autoScrollLogs = !it.autoScrollLogs) }
    }

    fun clearLogs() {
        logGeneration.incrementAndGet()
        nextLogIndex.set(0)
        _logs.value = emptyList()
        _uiState.update { it.copy(totalLogCount = 0) }
        viewModelScope.launch(Dispatchers.IO) {
            try {
                WizardNative.nativeClearLogs()
                applySnapshot(parseSnapshotJson(WizardNative.nativeGetSnapshotJson()))
                pollWake.trySend(Unit)
            } catch (_: Throwable) {
            }
        }
    }

    fun selectFirmware(index: Int) {
        _uiState.update { state ->
            val maxIdx = (state.snapshot.firmwares.size - 1).coerceAtLeast(0)
            state.copy(
                selectedFirmwareIndex = index.coerceIn(0, maxIdx),
                selectedPartitionIndex = 0,
            )
        }
    }

    fun selectPartition(index: Int) {
        _uiState.update { state ->
            val partCount = state.snapshot.firmwares
                .getOrNull(state.selectedFirmwareIndex)
                ?.partitions?.size ?: 0
            val maxIdx = (partCount - 1).coerceAtLeast(0)
            state.copy(selectedPartitionIndex = index.coerceIn(0, maxIdx))
        }
    }

    fun setFullscreen(enabled: Boolean) {
        _uiState.update { it.copy(fullscreen = enabled) }
    }

    fun dismissError() {
        _uiState.update { it.copy(actionError = null) }
    }

    fun importFirmwareUri(context: Context, uri: Uri) {
        val appContext = context.applicationContext
        val baseFilesDir = appFilesDir ?: appContext.filesDir
        _uiState.update {
            it.copy(
                importing = true,
                importStatus = "Preparing import…",
                actionError = null,
            )
        }

        viewModelScope.launch(Dispatchers.IO) {
            var destFile: File? = null
            try {
                val rawName = resolveDisplayName(appContext, uri)
                    ?: "firmware_${System.currentTimeMillis()}.tar.md5"
                val safeName = sanitizeFileName(rawName)
                val firmwareDir = File(baseFilesDir, "firmware")
                if (!firmwareDir.exists() && !firmwareDir.mkdirs()) {
                    throw IllegalStateException("Could not create firmware directory")
                }

                val destination = File(firmwareDir, safeName)
                destFile = destination

                val input = appContext.contentResolver.openInputStream(uri)
                    ?: throw IllegalStateException("Unable to open selected document")

                var totalCopied = 0L
                var lastReported = 0L
                input.use { src ->
                    FileOutputStream(destination).use { dst ->
                        val buffer = ByteArray(COPY_BUFFER_BYTES)
                        while (true) {
                            val read = src.read(buffer)
                            if (read <= 0) break
                            dst.write(buffer, 0, read)
                            totalCopied += read
                            if (totalCopied - lastReported >= IMPORT_PROGRESS_STEP_BYTES) {
                                lastReported = totalCopied
                                val mib = totalCopied.toDouble() / (1024.0 * 1024.0)
                                _uiState.update {
                                    it.copy(
                                        importStatus = String.format(
                                            Locale.US,
                                            "Copying %s (%.1f MiB)…",
                                            safeName,
                                            mib,
                                        ),
                                    )
                                }
                            }
                        }
                        dst.flush()
                    }
                }

                _uiState.update {
                    it.copy(importStatus = "Inspecting $safeName…")
                }

                val result = parseResultJson(WizardNative.nativeImportFirmware(destination.absolutePath))
                val snap = parseSnapshotJson(WizardNative.nativeGetSnapshotJson())
                applySnapshot(snap)

                if (result.ok) {
                    _uiState.update { state ->
                        val nextFwIdx = if (result.firmwareIndex in snap.firmwares.indices) {
                            result.firmwareIndex
                        } else {
                            state.selectedFirmwareIndex
                        }
                        val importedFw = snap.firmwares.getOrNull(nextFwIdx)
                        val nextBootable = if (importedFw?.hasBootableSystem == true) {
                            importedFw.path
                        } else {
                            state.selectedBootableFirmwarePath
                        }
                        state.copy(
                            importing = false,
                            importStatus = null,
                            selectedFirmwareIndex = nextFwIdx,
                            selectedPartitionIndex = 0,
                            selectedBootableFirmwarePath = nextBootable,
                            actionError = null,
                        )
                    }
                } else {
                    _uiState.update {
                        it.copy(
                            importing = false,
                            importStatus = null,
                            actionError = result.error ?: result.message ?: "Import failed",
                        )
                    }
                }
                wakeLoops()
            } catch (t: Throwable) {
                destFile?.let { file ->
                    if (file.exists()) {
                        file.delete()
                    }
                }
                _uiState.update {
                    it.copy(
                        importing = false,
                        importStatus = null,
                        actionError = "Import failed: ${t.message ?: t.javaClass.simpleName}",
                    )
                }
            }
        }
    }

    private fun resolveDisplayName(context: Context, uri: Uri): String? {
        return try {
            context.contentResolver.query(
                uri,
                arrayOf(OpenableColumns.DISPLAY_NAME),
                null,
                null,
                null,
            )?.use { cursor ->
                if (cursor.moveToFirst()) {
                    val idx = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                    if (idx >= 0) cursor.getString(idx) else null
                } else {
                    null
                }
            }
        } catch (_: Throwable) {
            null
        }
    }

    private fun sanitizeFileName(name: String): String {
        val leaf = name.substringAfterLast('/').substringAfterLast('\\').trim()
        val cleaned = buildString(leaf.length) {
            for (ch in leaf) {
                if (ch.isLetterOrDigit() || ch == '.' || ch == '_' || ch == '-' || ch == '+') {
                    append(ch)
                } else if (ch.isWhitespace()) {
                    append('_')
                }
            }
        }.trim('.')
        return cleaned.ifEmpty { "firmware_${System.currentTimeMillis()}.tar.md5" }
    }

    private data class StaticRenderKey(
        val displayMode: Int,
        val presetModel: String,
        val width: Int,
        val height: Int,
    )
}
