# WIZard for Android

WIZard's Android app uses a native **Jetpack Compose + Material 3** UI backed by a Rust JNI bridge
(`crates/wizard-android-jni`, compiled to `libwizard_jni.so`). This replaces the older Rune-on-Android
`SurfaceView` host with hardware-accelerated Android UI rendering, native scrolling/touch handling,
and clean separation from the Rust emulation and firmware engine.

> The desktop `wizard-app` binary continues to use the Rune GPU UI.

## Architecture

- **Kotlin / Jetpack Compose UI (`android/`)**
  - `MainActivity` hosts the Compose root with edge-to-edge system bar handling, bottom navigation
    (`Emulator`, `Firmware`, `Console`), and the Storage Access Framework (`ACTION_OPEN_DOCUMENT`)
    picker for importing firmware archives without storage permissions.
  - `WizardViewModel` runs three dedicated `Dispatchers.IO` coroutine loops:
    1. **Frame loop**: double-buffered `ARGB_8888` `Bitmap` pair backed by a reusable direct
       `ByteBuffer`. When a VM is running it blocks on `nativeWaitForFrame` and copies frames via
       `nativePollFrame`; when stopped it renders non-live screens (`Odin Download Mode`,
       `Powered Off`) via `nativeRenderStaticDisplay`.
    2. **Telemetry loop**: polls `nativeGetSnapshotJson` and incremental `nativePollLogsJson`
       (200 ms cadence while running/preparing, 1500 ms idle).
    3. **Input loop**: forwards screen touch events (`nativeSendTouch`) and hardware key taps
       (`nativeTapAndroidKey`) sequentially without blocking the UI thread.
  - `InspectorScreen` displays firmware switcher chips, Import/Rescan controls, MD5 verification
    badges, metadata summary, the `Prepare & Boot` CTA, an interactive proportional partition layout
    map, partition table, and detailed Boot Image / Sparse / PIT metadata cards.
  - `ConsoleScreen` streams color-coded monospace log lines (`ODIN`, `KERN`, `INFO`, `WARN`, `ERR`)
    with `All`/`Logcat`/`Odin`/`Kernel`/`Warn/Err` filters, auto-scroll toggle, clear action, and
    a bottom transport/serial status bar.
- **Rust JNI Bridge (`crates/wizard-android-jni` → `libwizard_jni.so`)**
  - Exposes `wizard-fw` and `wizard-emu` through `WizardNative` JNI functions wrapped in
    `catch_unwind` so Rust panics cannot crash the JVM process.
  - `nativeInit` records app-private paths into process environment variables:
    - `WIZARD_NATIVE_LIB_DIR` — `applicationInfo.nativeLibraryDir` (for locating `libqemu_exec.so`
      and runtime libs)
    - `WIZARD_DATA_DIR` — `context.filesDir` (firmware archives, transplanted ROMs, AOSP base cache)
    - `WIZARD_CACHE_DIR` — `context.cacheDir` (temporary scratch storage)
- **Pure-Rust Firmware & Transplant Engine (`wizard-fw`, `wizard-emu`)**
  - Streams `.tar`, `.tar.md5`, and `.zip` Samsung Odin archives from Android SAF `content://` URIs
    into `files/firmware/`, parses PIT/boot/sparse headers and MD5 status, and runs the pure-Rust
    RAR/FAT/RFS/ext4 transplant pipeline on-device.
  - Downloads AOSP Ranchu base images in-process over HTTPS (`rustls`) without shelling out to
    `curl`.

## On-device ARM64 Ranchu QEMU

On `arm64-v8a` devices, WIZard bundles and executes the on-device ARM64 Ranchu QEMU runtime staged
by `scripts/fetch_android_qemu.sh` (SHA-256 verified):

- Executable: `libqemu_exec.so` (installed with mode `0755`)
- Runtime shared libraries (mode `0644`): `libpixman-1.so`, `libglib-2.0.so`, `libgthread-2.0.so`,
  `libintl.so`, `libpcre2-8.so`, `libsigfix.so`, `libc++_shared.so`

Runtime integration details:

- **Frame transport**: reads `gfxstream` `frame.shm` for API ≥ 16 and falls back to `goldfish_fb`
  QMP `screendump` for API < 16 or when shared memory is unavailable.
- **Input**: touch events and on-screen hardware keys (`Menu`, `Home`, `Back`, `Vol−`, `Vol+`,
  `Power`) are dispatched through the QMP input worker.
- **Packaging requirements**:
  - `minSdk = 28` (required by the NDK r28 API 28 `libqemu_exec.so` binary)
  - `android:extractNativeLibs="true"` in `AndroidManifest.xml`
  - `packaging { jniLibs { useLegacyPackaging = true } }` in `android/app/build.gradle.kts`
    so Android 10+ extracts `.so` files to `nativeLibraryDir` where `execve` can launch
    `libqemu_exec.so`
  - `android:hardwareAccelerated="true"` for hardware-accelerated Compose rendering

## ABI Notes

- **`arm64-v8a` (default)** — compiles `libwizard_jni.so` with
  `-C link-arg=-Wl,-z,max-page-size=16384` for 16 KiB page-size Android devices and bundles all 8
  QEMU runtime libraries (9 `.so` files total under `lib/arm64-v8a/`).
- **`x86_64`** — compiles and packages only `libwizard_jni.so`. On-device ARM64 QEMU is bundled only
  for `arm64-v8a`, and `scripts/build_android.sh` strips any stale QEMU libs from
  `build/android/jniLibs/x86_64/`.

## Build

### Prerequisites

- **Rust `1.99.1`** with Android targets:
  ```sh
  rustup target add aarch64-linux-android x86_64-linux-android
  ```
- **Android SDK** (`ANDROID_HOME` or `ANDROID_SDK_ROOT`) with:
  - Build-tools (`aapt2`, `apksigner`) and platform `android-35` (or higher; `compileSdk = 35`)
  - **NDK r28** (e.g. `28.2.13676358`), targeting API 28 (`aarch64-linux-android28-clang` /
    `x86_64-linux-android28-clang`). `scripts/build_android.sh` explicitly exports `AR_<target>` and
    `RANLIB_<target>` pointing to NDK `llvm-ar`/`llvm-ranlib`, which is required to build
    `ring v0.17.14` on NDK r28.
- **JDK 17** — required by **Gradle 8.14.3** and **AGP 8.11.0**. When `/usr/lib/jvm/openjdk17`
  exists (for example on hosts whose default JDK is JDK 25), `scripts/build_android.sh` sets
  `JAVA_HOME=/usr/lib/jvm/openjdk17` automatically for both `keytool` and Gradle.
- **Gradle 8.14.3** — resolved from `$GRADLE_BIN`, `PATH`, or the newest cached distribution under
  `~/.gradle/wrapper/dists/gradle-*-bin/`.
- `unzip`, `keytool`, and `curl` (or `wget`) for fetching the `arm64-v8a` QEMU runtime.

### Build Commands

```bash
# Default: arm64-v8a release APK (includes libwizard_jni.so + 8 QEMU libs)
ANDROID_HOME=/mnt/Files/Android/sdk scripts/build_android.sh --abi arm64-v8a --release

# x86_64 release APK (libwizard_jni.so only)
ANDROID_HOME=/mnt/Files/Android/sdk scripts/build_android.sh --abi x86_64 --release

# Debug build
ANDROID_HOME=/mnt/Files/Android/sdk scripts/build_android.sh --abi arm64-v8a --debug

# Build both ABIs
ANDROID_HOME=/mnt/Files/Android/sdk scripts/build_android.sh --abi all --release
```

Build pipeline performed by `scripts/build_android.sh`:

1. Cross-compiles `wizard-android-jni` with NDK r28 API 28 LLVM toolchain (`CC`/`AR`/`RANLIB`/linker
   and `max-page-size=16384` on `arm64-v8a`).
2. Stages `libwizard_jni.so` into `build/android/jniLibs/<abi>/`.
3. For `arm64-v8a`, invokes `scripts/fetch_android_qemu.sh` and copies the 8 QEMU `.so` libs into
   `build/android/jniLibs/arm64-v8a/` (`0755` for `libqemu_exec.so`, `0644` for the others).
4. Ensures `build/android/debug.keystore` exists (alias `androiddebugkey`, pass `android`).
5. Runs Gradle `:app:assembleRelease` / `:app:assembleDebug` with `-PwizardAbi=<abi>` and JDK 17.
6. Copies the APK to `dist/wizard-android-<abi>.apk` and verifies:
   - `unzip -l` contains `lib/<abi>/libwizard_jni.so` (and all 8 QEMU libs on `arm64-v8a`)
   - `aapt2 dump xmltree` confirms `minSdkVersion=28`, `extractNativeLibs=true`, and
     `hardwareAccelerated=true`
   - `apksigner verify --verbose` passes

### Install & Launch

```bash
# Install via script
ANDROID_HOME=/mnt/Files/Android/sdk scripts/build_android.sh --abi arm64-v8a --release --install --serial <device-serial>

# Or install and launch manually
adb install -r dist/wizard-android-arm64-v8a.apk
adb shell am start -n dev.theatlasteam.wizard/.MainActivity
```

## Project Layout

| Path | Purpose |
| :--- | :--- |
| `android/build.gradle.kts` | AGP 8.11.0, Kotlin 2.0.21, Compose compiler plugin configuration |
| `android/app/build.gradle.kts` | `minSdk 28`, `compileSdk 35`, `useLegacyPackaging = true`, `jniLibs.srcDirs("../../build/android/jniLibs")`, Compose BOM & dependencies |
| `android/app/src/main/AndroidManifest.xml` | `MainActivity` launcher, `extractNativeLibs="true"`, `hardwareAccelerated="true"`, `INTERNET`/`ACCESS_NETWORK_STATE` |
| `android/app/src/main/java/dev/theatlasteam/wizard/MainActivity.kt` | Compose host activity, navigation, SAF firmware picker |
| `android/app/src/main/java/dev/theatlasteam/wizard/nativebridge/` | `WizardNative` JNI declarations loading `libwizard_jni.so` |
| `android/app/src/main/java/dev/theatlasteam/wizard/model/WizardModels.kt` | Snapshot/firmware/log DTOs, JSON parsers, mockup specs, formatting helpers |
| `android/app/src/main/java/dev/theatlasteam/wizard/ui/WizardViewModel.kt` | State holder, double-buffered `Bitmap` frame loop, telemetry/log/input coroutine loops, SAF import |
| `android/app/src/main/java/dev/theatlasteam/wizard/ui/InspectorScreen.kt` | Firmware switcher, Import/Rescan, MD5 badge, summary card, interactive partition layout map, table & detail views |
| `android/app/src/main/java/dev/theatlasteam/wizard/ui/ConsoleScreen.kt` | Filtered virtualized monospace log viewer with auto-scroll and transport status bar |
| `android/app/src/main/java/dev/theatlasteam/wizard/ui/theme/WizardTheme.kt` | Obsidian dark Material 3 palette & typography |
| `crates/wizard-android-jni/` | Rust `cdylib` (`libwizard_jni.so`) JNI bridge wrapping `wizard-fw` and `wizard-emu` |
| `crates/wizard-app/` | Desktop Rune GPU application (unchanged by the Android Compose migration) |
| `scripts/fetch_android_qemu.sh` | Downloads/stages and SHA-256 verifies the 8 `arm64-v8a` QEMU runtime `.so` libs |
| `scripts/build_android.sh` | Cargo NDK r28 → QEMU staging → Gradle → APK verification pipeline |

## Data Locations on Android

| Data | Path |
| :--- | :--- |
| Imported firmware | `/data/user/0/dev.theatlasteam.wizard/files/firmware/` |
| Transplanted ROM cache | `/data/user/0/dev.theatlasteam.wizard/files/roms/` |
| AOSP base images | `/data/user/0/dev.theatlasteam.wizard/files/api<N>-base/` |
| Scratch cache | `/data/user/0/dev.theatlasteam.wizard/cache/` |

Uninstalling the app removes all private data. To preload firmware on a rooted or `userdebug`
emulator:

```bash
adb root
adb shell mkdir -p /data/user/0/dev.theatlasteam.wizard/files/firmware
adb push your-firmware.tar.md5 /data/user/0/dev.theatlasteam.wizard/files/firmware/
```

## Notes

- No external storage permission is requested because firmware imports stream through Android's
  Storage Access Framework (`ACTION_OPEN_DOCUMENT`).
- `INTERNET` and `ACCESS_NETWORK_STATE` are requested for in-process AOSP Ranchu base downloads.
- Signed release/debug APKs reuse `build/android/debug.keystore` by default (override with
  `WIZARD_KEYSTORE`, `WIZARD_KEYSTORE_PASSWORD`, `WIZARD_KEY_ALIAS`, `WIZARD_KEY_PASSWORD`) so
  `adb install -r` upgrades preserve app data.
