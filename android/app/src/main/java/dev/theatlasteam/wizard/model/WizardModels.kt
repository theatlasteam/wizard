package dev.theatlasteam.wizard.model

import androidx.annotation.DrawableRes
import androidx.compose.ui.graphics.Color
import dev.theatlasteam.wizard.R
import org.json.JSONArray
import org.json.JSONObject
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Locale

enum class WizardTab(val label: String) {
    EMULATOR("Emulator"),
    FIRMWARE("Firmware"),
    CONSOLE("Console"),
}

enum class LogFilter(val label: String) {
    ALL("All"),
    LOGCAT("Logcat"),
    ODIN("Odin"),
    KERNEL("Kernel"),
    WARN_ERR("Warn/Err"),
}

object DisplayMode {
    const val ODIN = 0
    const val TOUCHWIZ_HOME = 1
    const val POWERED_OFF = 2

    fun label(mode: Int): String = when (mode) {
        ODIN -> "Odin Download Mode"
        TOUCHWIZ_HOME -> "TouchWiz Home"
        POWERED_OFF -> "Powered Off"
        else -> "Unknown"
    }
}

object FrameTransport {
    const val CONNECTING = 0
    const val GRPC_RGBA = 1
    const val CONSOLE_PNG = 2
    const val ADB_FRAMEBUFFER = 3
    const val SHARED_MEMORY_RGBA = 4
    const val QMP_SCREENDUMP = 5
}

data class DevicePresetInfo(
    val model: String,
    val name: String,
    val codename: String,
    val soc: String,
    val arch: String,
    val cores: Int,
    val ramMb: Int,
    val screenWidth: Int,
    val screenHeight: Int,
    val touchwizVersion: String,
    val androidVersion: String,
    val colorName: String,
    val accentHex: String,
)

data class CachedRomInfo(
    val outputDir: String,
    val modelCode: String,
    val modelName: String,
    val androidVersion: String,
    val apiLevel: Int,
    val touchwizVersion: String?,
    val lcdWidth: Int,
    val lcdHeight: Int,
    val lcdDensity: Int,
    val ramMb: Int,
)

data class BootImgInfo(
    val magic: String,
    val kernelSize: Long,
    val kernelAddr: Int,
    val ramdiskSize: Long,
    val pageSize: Int,
    val headerVersion: Int,
    val osVersionString: String?,
    val boardName: String,
    val cmdline: String,
)

data class SparseInfo(
    val majorVersion: Int,
    val minorVersion: Int,
    val blkSz: Int,
    val totalBlks: Long,
    val totalChunks: Long,
    val uncompressedBytes: Long,
)

data class PitInfo(
    val entryCount: Int,
    val gangName: String,
    val projectName: String,
)

data class PartitionInfo(
    val name: String,
    val size: Long,
    val kind: String,
    val magicHex: String,
    val bootImg: BootImgInfo?,
    val sparse: SparseInfo?,
    val pit: PitInfo?,
)

data class FirmwareInfo(
    val path: String,
    val fileName: String,
    val fileSize: Long,
    val totalUnpackedBytes: Long,
    val format: String,
    val modelCode: String?,
    val modelName: String?,
    val csc: String?,
    val odinSlot: String?,
    val architecture: String?,
    val buildId: String?,
    val md5Kind: String,
    val md5Detail: String,
    val hasBootableSystem: Boolean,
    val partitions: List<PartitionInfo>,
)

data class VmStatus(
    val running: Boolean = false,
    val isAndroidTouchWiz: Boolean = false,
    val statusLabel: String = "Stopped",
    val displayMode: Int = DisplayMode.ODIN,
    val activePresetModel: String = "GT-I9300",
    val activeRomDir: String? = null,
    val bootCompleted: Boolean = false,
    val bootStage: String? = null,
    val serial: String? = null,
    val transportCode: Int = FrameTransport.CONNECTING,
    val transportLabel: String = "Connecting…",
    val gpuMode: String? = null,
    val fps: Float = 0f,
    val frameCount: Long = 0L,
    val commandLine: String? = null,
    val errorMessage: String? = null,
)

data class PreparingStatus(
    val active: Boolean = false,
    val stage: String = "",
    val modelCode: String = "",
    val label: String = "",
    val error: String? = null,
)

data class WizardSnapshot(
    val qemuAvailable: Boolean = false,
    val qemuBinaryPath: String? = null,
    val presets: List<DevicePresetInfo> = emptyList(),
    val cachedRoms: List<CachedRomInfo> = emptyList(),
    val firmwares: List<FirmwareInfo> = emptyList(),
    val vm: VmStatus = VmStatus(),
    val preparing: PreparingStatus = PreparingStatus(),
    val logCount: Int = 0,
)

data class ConsoleLogLine(
    val tsMs: Long,
    val level: String,
    val source: String,
    val message: String,
)

data class LogPollResult(
    val nextIndex: Int,
    val lines: List<ConsoleLogLine>,
)

data class BridgeResult(
    val ok: Boolean,
    val message: String? = null,
    val error: String? = null,
    val firmwareIndex: Int = -1,
)

data class MockupSpec(
    @DrawableRes val drawableRes: Int,
    val width: Int,
    val height: Int,
    val screenX: Int,
    val screenY: Int,
    val screenWidth: Int,
    val screenHeight: Int,
    val homeX: Int,
    val homeY: Int,
    val homeWidth: Int,
    val homeHeight: Int,
)

private val GALAXY_S3_MOCKUP = MockupSpec(
    drawableRes = R.drawable.mockup_galaxy_s3,
    width = 593,
    height = 1024,
    screenX = 84,
    screenY = 101,
    screenWidth = 431,
    screenHeight = 752,
    homeX = 244,
    homeY = 901,
    homeWidth = 116,
    homeHeight = 28,
)

private val GALAXY_S4_MOCKUP = MockupSpec(
    drawableRes = R.drawable.mockup_galaxy_s4,
    width = 524,
    height = 1024,
    screenX = 24,
    screenY = 94,
    screenWidth = 477,
    screenHeight = 837,
    homeX = 202,
    homeY = 955,
    homeWidth = 117,
    homeHeight = 35,
)

private val GALAXY_S5_MOCKUP = MockupSpec(
    drawableRes = R.drawable.mockup_galaxy_s5,
    width = 421,
    height = 774,
    screenX = 39,
    screenY = 88,
    screenWidth = 336,
    screenHeight = 594,
    homeX = 165,
    homeY = 699,
    homeWidth = 86,
    homeHeight = 29,
)

private val GALAXY_S7_MOCKUP = MockupSpec(
    drawableRes = R.drawable.mockup_galaxy_s7,
    width = 395,
    height = 800,
    screenX = 15,
    screenY = 85,
    screenWidth = 362,
    screenHeight = 637,
    homeX = 152,
    homeY = 735,
    homeWidth = 90,
    homeHeight = 39,
)

fun mockupForModel(model: String): MockupSpec? {
    return when (model.trim().uppercase(Locale.US)) {
        "GT-I9300" -> GALAXY_S3_MOCKUP
        "GT-I9500" -> GALAXY_S4_MOCKUP
        "SM-G900F" -> GALAXY_S5_MOCKUP
        "SM-G930F" -> GALAXY_S7_MOCKUP
        else -> null
    }
}

private fun JSONObject.optNullableString(key: String): String? {
    if (!has(key) || isNull(key)) return null
    return optString(key)
}

private fun JSONObject.optNonNullString(key: String, fallback: String = ""): String {
    if (!has(key) || isNull(key)) return fallback
    return optString(key, fallback)
}

private fun JSONObject.optObjectOrNull(key: String): JSONObject? {
    if (!has(key) || isNull(key)) return null
    return optJSONObject(key)
}

private inline fun <T> JSONArray?.mapObjects(transform: (JSONObject) -> T): List<T> {
    if (this == null || length() == 0) return emptyList()
    val out = ArrayList<T>(length())
    for (i in 0 until length()) {
        val obj = optJSONObject(i) ?: continue
        out.add(transform(obj))
    }
    return out
}

fun parseSnapshotJson(json: String): WizardSnapshot {
    if (json.isBlank()) return WizardSnapshot()
    val root = JSONObject(json)

    val presets = root.optJSONArray("presets").mapObjects { o ->
        DevicePresetInfo(
            model = o.optNonNullString("model"),
            name = o.optNonNullString("name"),
            codename = o.optNonNullString("codename"),
            soc = o.optNonNullString("soc"),
            arch = o.optNonNullString("arch", "ARM32"),
            cores = o.optInt("cores", 1),
            ramMb = o.optInt("ramMb", 0),
            screenWidth = o.optInt("screenWidth", 0),
            screenHeight = o.optInt("screenHeight", 0),
            touchwizVersion = o.optNonNullString("touchwizVersion"),
            androidVersion = o.optNonNullString("androidVersion"),
            colorName = o.optNonNullString("colorName"),
            accentHex = o.optNonNullString("accentHex", "#3898F5"),
        )
    }

    val cachedRoms = root.optJSONArray("cachedRoms").mapObjects { o ->
        CachedRomInfo(
            outputDir = o.optNonNullString("outputDir"),
            modelCode = o.optNonNullString("modelCode"),
            modelName = o.optNonNullString("modelName"),
            androidVersion = o.optNonNullString("androidVersion"),
            apiLevel = o.optInt("apiLevel", 0),
            touchwizVersion = o.optNullableString("touchwizVersion"),
            lcdWidth = o.optInt("lcdWidth", 0),
            lcdHeight = o.optInt("lcdHeight", 0),
            lcdDensity = o.optInt("lcdDensity", 0),
            ramMb = o.optInt("ramMb", 0),
        )
    }

    val firmwares = root.optJSONArray("firmwares").mapObjects { o ->
        val partitions = o.optJSONArray("partitions").mapObjects { p ->
            val bootObj = p.optObjectOrNull("bootImg")
            val bootImg = bootObj?.let { b ->
                BootImgInfo(
                    magic = b.optNonNullString("magic"),
                    kernelSize = b.optLong("kernelSize", 0L),
                    kernelAddr = b.optLong("kernelAddr", 0L).toInt(),
                    ramdiskSize = b.optLong("ramdiskSize", 0L),
                    pageSize = b.optInt("pageSize", 0),
                    headerVersion = b.optInt("headerVersion", 0),
                    osVersionString = b.optNullableString("osVersionString"),
                    boardName = b.optNonNullString("boardName"),
                    cmdline = b.optNonNullString("cmdline"),
                )
            }

            val sparseObj = p.optObjectOrNull("sparse")
            val sparse = sparseObj?.let { s ->
                SparseInfo(
                    majorVersion = s.optInt("majorVersion", 0),
                    minorVersion = s.optInt("minorVersion", 0),
                    blkSz = s.optInt("blkSz", 0),
                    totalBlks = s.optLong("totalBlks", 0L),
                    totalChunks = s.optLong("totalChunks", 0L),
                    uncompressedBytes = s.optLong("uncompressedBytes", 0L),
                )
            }

            val pitObj = p.optObjectOrNull("pit")
            val pit = pitObj?.let { t ->
                PitInfo(
                    entryCount = t.optInt("entryCount", 0),
                    gangName = t.optNonNullString("gangName"),
                    projectName = t.optNonNullString("projectName"),
                )
            }

            PartitionInfo(
                name = p.optNonNullString("name"),
                size = p.optLong("size", 0L),
                kind = p.optNonNullString("kind", "Other"),
                magicHex = p.optNonNullString("magicHex"),
                bootImg = bootImg,
                sparse = sparse,
                pit = pit,
            )
        }

        FirmwareInfo(
            path = o.optNonNullString("path"),
            fileName = o.optNonNullString("fileName"),
            fileSize = o.optLong("fileSize", 0L),
            totalUnpackedBytes = o.optLong("totalUnpackedBytes", 0L),
            format = o.optNonNullString("format"),
            modelCode = o.optNullableString("modelCode"),
            modelName = o.optNullableString("modelName"),
            csc = o.optNullableString("csc"),
            odinSlot = o.optNullableString("odinSlot"),
            architecture = o.optNullableString("architecture"),
            buildId = o.optNullableString("buildId"),
            md5Kind = o.optNonNullString("md5Kind", "NotPresent"),
            md5Detail = o.optNonNullString("md5Detail"),
            hasBootableSystem = o.optBoolean("hasBootableSystem", false),
            partitions = partitions,
        )
    }

    val vmObj = root.optObjectOrNull("vm")
    val vm = if (vmObj != null) {
        VmStatus(
            running = vmObj.optBoolean("running", false),
            isAndroidTouchWiz = vmObj.optBoolean("isAndroidTouchWiz", false),
            statusLabel = vmObj.optNonNullString("statusLabel", "Stopped"),
            displayMode = vmObj.optInt("displayMode", DisplayMode.ODIN),
            activePresetModel = vmObj.optNonNullString("activePresetModel", "GT-I9300"),
            activeRomDir = vmObj.optNullableString("activeRomDir"),
            bootCompleted = vmObj.optBoolean("bootCompleted", false),
            bootStage = vmObj.optNullableString("bootStage"),
            serial = vmObj.optNullableString("serial"),
            transportCode = vmObj.optInt("transportCode", FrameTransport.CONNECTING),
            transportLabel = vmObj.optNonNullString("transportLabel", "Connecting…"),
            gpuMode = vmObj.optNullableString("gpuMode"),
            fps = vmObj.optDouble("fps", 0.0).toFloat(),
            frameCount = vmObj.optLong("frameCount", 0L),
            commandLine = vmObj.optNullableString("commandLine"),
            errorMessage = vmObj.optNullableString("errorMessage"),
        )
    } else {
        VmStatus()
    }

    val prepObj = root.optObjectOrNull("preparing")
    val preparing = if (prepObj != null) {
        PreparingStatus(
            active = prepObj.optBoolean("active", false),
            stage = prepObj.optNonNullString("stage"),
            modelCode = prepObj.optNonNullString("modelCode"),
            label = prepObj.optNonNullString("label"),
            error = prepObj.optNullableString("error"),
        )
    } else {
        PreparingStatus()
    }

    return WizardSnapshot(
        qemuAvailable = root.optBoolean("qemuAvailable", false),
        qemuBinaryPath = root.optNullableString("qemuBinaryPath"),
        presets = presets,
        cachedRoms = cachedRoms,
        firmwares = firmwares,
        vm = vm,
        preparing = preparing,
        logCount = root.optInt("logCount", 0),
    )
}

fun parseLogsJson(json: String): LogPollResult {
    if (json.isBlank()) return LogPollResult(nextIndex = 0, lines = emptyList())
    val root = JSONObject(json)
    val lines = root.optJSONArray("lines").mapObjects { o ->
        ConsoleLogLine(
            tsMs = o.optLong("tsMs", 0L),
            level = o.optNonNullString("level", "INFO"),
            source = o.optNonNullString("source", "wizard"),
            message = o.optNonNullString("message"),
        )
    }
    return LogPollResult(
        nextIndex = root.optInt("nextIndex", 0),
        lines = lines,
    )
}

fun parseResultJson(json: String): BridgeResult {
    if (json.isBlank()) return BridgeResult(ok = false, error = "Empty response from native bridge")
    return try {
        val root = JSONObject(json)
        BridgeResult(
            ok = root.optBoolean("ok", false),
            message = root.optNullableString("message"),
            error = root.optNullableString("error"),
            firmwareIndex = root.optInt("firmwareIndex", -1),
        )
    } catch (t: Throwable) {
        BridgeResult(ok = false, error = "Malformed native response: ${t.message ?: json}")
    }
}

fun formatBytes(bytes: Long): String {
    val safe = bytes.coerceAtLeast(0L)
    val kib = 1024.0
    val mib = kib * 1024.0
    val gib = mib * 1024.0
    val b = safe.toDouble()
    return when {
        safe >= 1024L * 1024L * 1024L -> String.format(Locale.US, "%.2f GiB", b / gib)
        safe >= 1024L * 1024L -> String.format(Locale.US, "%.1f MiB", b / mib)
        safe >= 1024L -> String.format(Locale.US, "%.1f KiB", b / kib)
        else -> "$safe B"
    }
}

fun formatRamMb(ramMb: Int): String {
    val safe = ramMb.coerceAtLeast(0)
    return if (safe >= 1024) {
        val gib = safe.toFloat() / 1024f
        String.format(Locale.US, "%.1f GiB", gib)
    } else {
        "$safe MiB"
    }
}

fun formatHexAddr(addr: Int): String {
    return String.format(Locale.US, "0x%08X", addr.toLong() and 0xFFFF_FFFFL)
}

private fun cleanHexBytes(hex: String): ByteArray {
    val clean = buildString(hex.length) {
        for (ch in hex) {
            if (ch in '0'..'9' || ch in 'a'..'f' || ch in 'A'..'F') {
                append(ch)
            }
        }
    }
    val pairCount = clean.length / 2
    if (pairCount == 0) return ByteArray(0)
    val out = ByteArray(pairCount)
    for (i in 0 until pairCount) {
        val hi = Character.digit(clean[i * 2], 16)
        val lo = Character.digit(clean[i * 2 + 1], 16)
        out[i] = ((hi shl 4) or lo).toByte()
    }
    return out
}

fun formatMagicCompact(hex: String): String {
    val bytes = cleanHexBytes(hex)
    if (bytes.isEmpty()) return hex.uppercase(Locale.US)
    return bytes.joinToString(" ") { b ->
        String.format(Locale.US, "%02X", b.toInt() and 0xFF)
    }
}

fun formatMagicWithAscii(hex: String): String {
    val bytes = cleanHexBytes(hex)
    if (bytes.isEmpty()) return hex.uppercase(Locale.US)
    val grouped = bytes.joinToString(" ") { b ->
        String.format(Locale.US, "%02X", b.toInt() and 0xFF)
    }
    val allPrintable = bytes.size >= 4 && bytes.all { b ->
        val v = b.toInt() and 0xFF
        v in 0x20..0x7E
    }
    return if (allPrintable) {
        val ascii = String(bytes, Charsets.US_ASCII)
        "$grouped  \"$ascii\""
    } else {
        grouped
    }
}

private val WALL_TIME_FORMATTER: DateTimeFormatter =
    DateTimeFormatter.ofPattern("HH:mm:ss.SSS", Locale.US)

fun formatTimestamp(tsMs: Long): String {
    val safe = tsMs.coerceAtLeast(0L)
    return if (safe >= 1_000_000_000_000L) {
        Instant.ofEpochMilli(safe).atZone(ZoneId.systemDefault()).format(WALL_TIME_FORMATTER)
    } else {
        val totalSec = safe / 1000L
        val ms = safe % 1000L
        val hours = totalSec / 3600L
        val mins = (totalSec % 3600L) / 60L
        val secs = totalSec % 60L
        if (hours > 0L) {
            String.format(Locale.US, "%02d:%02d:%02d.%03d", hours, mins, secs, ms)
        } else {
            String.format(Locale.US, "%02d:%02d.%03d", mins, secs, ms)
        }
    }
}

fun partitionSegmentColor(kind: String, selected: Boolean): Color {
    if (selected) return Color(0xFF3898F5)
    return when (kind.lowercase(Locale.US)) {
        "bootloader" -> Color(0xFF5B677A)
        "kernel" -> Color(0xFF3A8A54)
        "recovery" -> Color(0xFF9C722E)
        "system" -> Color(0xFF274E7D)
        "cache" -> Color(0xFF4B6B7A)
        "modem" -> Color(0xFF6D568C)
        "pit" -> Color(0xFF8C7035)
        "trustzone" -> Color(0xFF8F444E)
        else -> Color(0xFF48505E)
    }
}

fun partitionBadgeLabel(kind: String): String {
    return when (kind.lowercase(Locale.US)) {
        "bootloader" -> "BOOT"
        "kernel" -> "KERNEL"
        "recovery" -> "RECOVERY"
        "system" -> "SYSTEM"
        "cache" -> "CACHE"
        "modem" -> "MODEM"
        "pit" -> "PIT"
        "trustzone" -> "TRUSTZONE"
        else -> "OTHER"
    }
}
