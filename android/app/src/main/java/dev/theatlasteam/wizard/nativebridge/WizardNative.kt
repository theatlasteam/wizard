package dev.theatlasteam.wizard.nativebridge

import java.nio.ByteBuffer

object WizardNative {
    init {
        System.loadLibrary("wizard_jni")
    }

    external fun nativeInit(nativeLibDir: String, filesDir: String, cacheDir: String): String
    external fun nativeGetSnapshotJson(): String
    external fun nativeRescanLibrary(): String
    external fun nativeImportFirmware(filePath: String): String
    external fun nativeSelectPreset(model: String, displayMode: Int)
    external fun nativeBootRom(romDir: String): String
    external fun nativePrepareAndBootFirmware(firmwarePath: String): String
    external fun nativeStopVm()
    external fun nativeWaitForFrame(lastCount: Long, timeoutMs: Int): Boolean
    external fun nativePollFrame(lastCount: Long, dstBuffer: ByteBuffer, outMeta: IntArray): Long
    external fun nativeRenderStaticDisplay(
        displayMode: Int,
        presetModel: String,
        width: Int,
        height: Int,
        dstBuffer: ByteBuffer,
    ): Boolean

    external fun nativeSendTouch(nx: Float, ny: Float, pressed: Boolean)
    external fun nativeTapAndroidKey(keyName: String)
    external fun nativeSendAndroidKey(keyName: String, down: Boolean)
    external fun nativePollLogsJson(sinceIndex: Int): String
    external fun nativeClearLogs()
}
