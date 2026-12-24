<p align="center">
  <img src="assets/logo.svg" width="88" alt="WIZard Logo" />
</p>

<h1 align="center">WIZard</h1>

<p align="center">
  <strong>Native Rust + Rune Samsung TouchWiz Firmware Emulator &amp; Odin Inspector</strong><br/>
  Boot real stock Samsung TouchWiz ROMs from <strong>Android 2.3.6 Gingerbread</strong>, <strong>4.1.2 Jelly Bean</strong>, and <strong>4.4.2 KitKat</strong><br/>
  with Odin <code>.tar.md5</code> unpacking, live GPU framebuffer streaming, and hardware input — zero Electron, zero mocks.
</p>

<p align="center">
  <img alt="Rust 1.99.1" src="https://img.shields.io/badge/Rust-1.99.1-orange?logo=rust&logoColor=white" />
  <img alt="Rune GPU" src="https://img.shields.io/badge/UI-Rune%20GPU-3898F5" />
  <img alt="Android 2.3.6 / 4.1.2 / 4.4.2" src="https://img.shields.io/badge/Android-2.3.6%20%7C%204.1.2%20%7C%204.4.2-3DDC84?logo=android&logoColor=white" />
  <img alt="License: MIT" src="https://img.shields.io/badge/License-MIT-blue" />
</p>

<p align="center">
  <img src="docs/screenshots/ui-kitkat-emulator.png" width="100%" alt="WIZard Studio running real Android 4.4.2 KitKat TouchWiz Essence inside the native Rust + Rune Galaxy bezel" />
</p>

---

## What Makes WIZard Real (Not a Mock)

WIZard doesn't draw fake Android icons over a static wallpaper. It **unpacks real Samsung Odin firmware packages** (`.tar`, `.tar.md5`, `.zip`), **transplants stock TouchWiz system images** onto an ARMv7 QEMU/Ranchu kernel, **boots the actual Android userspace** (Zygote, SurfaceFlinger, SystemUI, `twframework-res`, and Samsung's launchers), and streams the live framebuffer directly into a native GPU desktop UI built with [`anomalyco/rune`](https://github.com/anomalyco/rune) and `rune-kit` — complete with live touch, swipe, and hardware key injection.

| Era | Reference Device | TouchWiz Skin | Display &amp; API | Live Framebuffer Pipeline | Verified Status |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Android 4.4.2 KitKat** | `SM-G355H` Galaxy Core 2 | TouchWiz Essence (`SecLauncher`) | `480×800` @ 240 dpi (API 19) | Console GPU PNG stream (**20.7 FPS**) | Live boot &amp; Apps tap verified |
| **Android 4.1.2 Jelly Bean** | `GT-I9300` Galaxy S III | TouchWiz Nature UX 1.0 (`SecLauncher2`) | `720×1280` @ 320 dpi (API 16) | Console GPU PNG stream (**up to ~39 FPS**, `25.5 ms` pull) | Live boot &amp; drawer tap verified |
| **Android 2.3.6 Gingerbread** | `GT-S5360` Galaxy Y | TouchWiz 3.0 (`TouchWiz30Launcher`) | `240×320` @ 120 dpi (API 10) | Raw ADB `framebuffer:` stream (**~20.6 FPS**) | Live swipe-unlock &amp; drawer tap verified |

> **Bring your own ROMs:** No proprietary Samsung firmware images are distributed in this repository. Point WIZard at your own Odin `.tar.md5` / `.zip` packages or pre-transplanted ROM cache.

---

## Live-Booted TouchWiz Gallery

Every screenshot below is captured **directly from the live-booted guest framebuffer** running stock Samsung TouchWiz APKs and frameworks inside WIZard.

### Android 4.4.2 KitKat — `SM-G355H` Galaxy Core 2 (TouchWiz Essence)

<table>
  <tr>
    <td align="center" width="20%"><img src="docs/screenshots/touchwiz-kk-lockscreen.png" width="100%" alt="KitKat Prism Lockscreen" /><br/><sub><strong>Prism Lockscreen</strong></sub></td>
    <td align="center" width="20%"><img src="docs/screenshots/touchwiz-kk-home.png" width="100%" alt="KitKat Dandelion Home" /><br/><sub><strong>Dandelion Home</strong></sub></td>
    <td align="center" width="20%"><img src="docs/screenshots/touchwiz-kk-drawer.png" width="100%" alt="KitKat App Drawer" /><br/><sub><strong>App Drawer</strong></sub></td>
    <td align="center" width="20%"><img src="docs/screenshots/touchwiz-kk-shade.png" width="100%" alt="KitKat Round Quick Toggles Shade" /><br/><sub><strong>Quick Toggles</strong></sub></td>
    <td align="center" width="20%"><img src="docs/screenshots/touchwiz-kk-about.png" width="100%" alt="KitKat Device Status Android 4.4.2" /><br/><sub><strong>Android 4.4.2 Status</strong></sub></td>
  </tr>
</table>

### Android 4.1.2 Jelly Bean — `GT-I9300` Galaxy S III (TouchWiz Nature UX 1.0)

<table>
  <tr>
    <td align="center" width="25%"><img src="docs/screenshots/touchwiz-jb-home.png" width="100%" alt="Jelly Bean AccuWeather Home" /><br/><sub><strong>AccuWeather Home</strong></sub></td>
    <td align="center" width="25%"><img src="docs/screenshots/touchwiz-jb-drawer.png" width="100%" alt="Jelly Bean Apps and Widgets Drawer" /><br/><sub><strong>Apps | Widgets Drawer</strong></sub></td>
    <td align="center" width="25%"><img src="docs/screenshots/touchwiz-jb-shade.png" width="100%" alt="Jelly Bean Green Quick Toggles Shade" /><br/><sub><strong>Quick Toggles</strong></sub></td>
    <td align="center" width="25%"><img src="docs/screenshots/touchwiz-jb-settings.png" width="100%" alt="Jelly Bean Nature UX Settings" /><br/><sub><strong>Nature UX Settings</strong></sub></td>
  </tr>
</table>

### Android 2.3.6 Gingerbread — `GT-S5360` Galaxy Y (TouchWiz 3.0)

<table>
  <tr>
    <td align="center" width="25%"><img src="docs/screenshots/touchwiz-gb-lockscreen.png" width="100%" alt="Gingerbread Sunburst Lockscreen" /><br/><sub><strong>Sunburst Lockscreen</strong></sub></td>
    <td align="center" width="25%"><img src="docs/screenshots/touchwiz-gb-home.png" width="100%" alt="Gingerbread TouchWiz 3.0 Home" /><br/><sub><strong>TouchWiz 3.0 Home</strong></sub></td>
    <td align="center" width="25%"><img src="docs/screenshots/touchwiz-gb-drawer.png" width="100%" alt="Gingerbread App Drawer" /><br/><sub><strong>App Drawer</strong></sub></td>
    <td align="center" width="25%"><img src="docs/screenshots/touchwiz-gb-settings.png" width="100%" alt="Gingerbread Settings" /><br/><sub><strong>Gingerbread Settings</strong></sub></td>
  </tr>
</table>

---

## Native GPU Studio UI (`anomalyco/rune` + `rune-kit`)

Designed for minimal density, instant ROM switching across all three eras, real proportional partition inspection, and crisp 2× HiDPI rendering — audited at **`95 / 100`** (with the Serial / `logcat` Console scoring **`97 / 100`**).

<table>
  <tr>
    <td align="center" width="50%">
      <img src="docs/screenshots/ui-jellybean-emulator.png" width="100%" alt="Galaxy S III 4.1.2 Jelly Bean Studio View" /><br/>
      <sub><strong>Jelly Bean Studio</strong> — <code>GT-I9300</code> Nature UX 1.0 App Drawer</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/screenshots/ui-gingerbread-emulator.png" width="100%" alt="Galaxy Y 2.3.6 Gingerbread Studio View" /><br/>
      <sub><strong>Gingerbread Studio</strong> — <code>GT-S5360</code> TouchWiz 3.0 App Drawer</sub>
    </td>
  </tr>
  <tr>
    <td align="center" width="50%">
      <img src="docs/screenshots/ui-odin.png" width="100%" alt="Odin Download Mode View" /><br/>
      <sub><strong>Odin Download Mode</strong> — Pure-Rust RGBA8 framebuffer (<code>GT-I9301I</code>)</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/screenshots/ui-inspector.png" width="100%" alt="Firmware Inspector with proportional IMAGE LAYOUT" /><br/>
      <sub><strong>Firmware Inspector</strong> — Partition headers &amp; proportional <code>IMAGE LAYOUT</code></sub>
    </td>
  </tr>
  <tr>
    <td align="center" colspan="2">
      <img src="docs/screenshots/ui-console.png" width="82%" alt="Serial and logcat Console" /><br/>
      <sub><strong>Serial / <code>logcat</code> Console</strong> — Live filtered boot &amp; runtime telemetry (<code>97 / 100</code>)</sub>
    </td>
  </tr>
</table>

---

## How Samsung ROM Transplanting Works

Getting untouched stock Samsung firmware from 2011–2014 to boot cleanly on a modern ARMv7 QEMU/Ranchu host requires solving a stack of real binary, ABI, filesystem, and bootloader quirks:

- **Samsung RFS Symlink Decoding &amp; Legacy Odin Parsing (`wizard-fw`)**
  - Legacy `GT-S5360` firmware stores system partitions in Samsung's FAT32-backed **RFS** format, encoding POSIX symlinks as files prefixed with magic `0x99 0x86 0xa7 0xdf` followed by a **UTF-16LE** target path. WIZard decodes these natively into real ext4 symlinks during extraction.
  - Handles both modern Odin `.tar.md5` packages and legacy **zero-checksum Odin tars** plus NUL-separated MD5 trailers, Android sparse images (`0xED26FF3A`), `boot.img` headers, and Samsung PIT partition tables.
- **Android 2.3.6 Gingerbread (API 10 — `GT-S5360`)**
  - Resolves Dalvik **prelink address collisions** caused by oversized Samsung heap defaults via a `qemu-props` wrapper enforcing `dalvik.vm.heapsize=32m`.
  - Formats ext4 images with Ranchu-compatible feature flags (`^64bit,^metadata_csum,^orphan_file`) so the legacy guest kernel mounts cleanly.
  - Pairs stock TouchWiz 3.0 APKs and `twframework-res` with a prelink-matched AOSP display/input stack and software `PixelFlinger` (`0 0 android`).
- **Android 4.1.2 Jelly Bean (API 16 — `GT-I9300`)**
  - Boots on a **VFPv3/NEON-enabled `kernel-ranchu`**, eliminating `SIGILL` crashes from Samsung's NEON-compiled shared libraries.
  - Preserves Samsung's framework graphics libraries while overlaying AOSP Ranchu HALs and SwiftShader GLES 2.0 (`0 0 emulation`).
  - Patches Samsung's **11-jar `BOOTCLASSPATH`** inside `ramdisk.img` so `twframework` and Exynos-era core jars load before Zygote forks.
  - Streams live frames through a **persistent Emulator Console `screenrecord screenshot` host-GPU pipeline** (`25.5 ms` single-pull latency, up to ~39 FPS) instead of slow ADB polling.
- **Android 4.4.2 KitKat (API 19 — `SM-G355H`)**
  - Launches Ranchu with `-selinux permissive` so stock TouchWiz daemons aren't blocked by modern policy transitions.
  - Reconciles Samsung's **22-jar `init.environ.rc` `BOOTCLASSPATH`**, `EMULATED_STORAGE` layout, and `sdcard` FUSE daemon.
  - Ships a custom **2.7 KB ARMv7 `audio_policy.default.so` ABI shim** to satisfy Samsung's extended `libaudioflinger.so` vtable without crashing `mediaserver`.
  - Applies a targeted `services.jar` `ActivityManagerService` `MY_PID` guard for clean system-server bring-up under emulation.

---

## Workspace Architecture

| Crate | Responsibility |
| :--- | :--- |
| [`crates/wizard-fw`](crates/wizard-fw) | Odin `.tar` / `.tar.md5` / `.zip` unpacker, MD5 trailer verifier, Android `boot.img` &amp; sparse image (`0xED26FF3A`) parsers, Samsung PIT reader, pure-Rust FAT/RFS extractor, ext4 reader/builder, RFS symlink decoder (`0x99 0x86 0xa7 0xdf`), and TouchWiz ROM transplant pipeline |
| [`crates/wizard-emu`](crates/wizard-emu) | Samsung device preset catalog (`GT-I9300`, `GT-I9500`, `SM-G900F`, `SM-G930F`, `GT-I9301I`, `GT-S5360`), managed `qemu-system-arm` / `qemu-system-aarch64` &amp; Ranchu launcher, Emulator Console PNG host-GPU streamer, raw ADB `framebuffer:` streamer, QMP/VNC clients, and pure-Rust RGBA8 Odin Download Mode renderer |
| [`crates/wizard-app`](crates/wizard-app) | Native GPU desktop studio built with `anomalyco/rune` + `rune-kit`, featuring the 3-ROM TouchWiz switcher, proportional `IMAGE LAYOUT` inspector, filtered serial/`logcat` console, live input forwarding, and built-in headless `--snap` PNG renderer |
| [`crates/wizard-guest`](crates/wizard-guest) | Standalone static ARM64 Linux framebuffer guest shell (`wizard-guest-ui`) for headless QEMU bring-up and diagnostics |

---

## Quick Start

### Prebuilt Release Archives (Self-Contained)

Every GitHub Release archive ships with a portable folder layout right next to the `wizard` executable:

```text
wizard(.exe)     # WIZard Studio binary
runtime/         # Bundled qemu-system-armel-headless(.exe), SwiftShader GLES, lib/ configs, and adb(.exe)
firmware/        # Drop Samsung Odin .tar / .tar.md5 / .zip archives here (1-click auto-transplant & boot)
roms/            # Pre-transplanted TouchWiz ROM directories also auto-discovered here
```

WIZard auto-discovers everything portably across Linux, Windows, and macOS:

- **Runtime:** `<exe_dir>/runtime/`, `<exe_dir>/../runtime/`, `./runtime/`, then `ANDROID_SDK_ROOT` / `ANDROID_HOME` and standard OS SDK paths — **no Android Studio or separate Android SDK install required.**
- **Odin Firmware:** `<exe_dir>/firmware/`, `<exe_dir>/roms/`, `<exe_dir>/`, `./firmware/`, `./roms/`, `./testdata/`, then `<cache_root>/firmware/`.
- **ROMs:** `<exe_dir>/roms/`, `<exe_dir>/`, `<exe_dir>/../roms/`, `./roms/`, then OS cache (`%LOCALAPPDATA%\wizard-android\roms` on Windows, `~/Library/Caches/wizard-android/roms` on macOS, `~/.cache/wizard-android/roms` on Linux).

#### 1-Click SamFW Firmware Flow

1. Download and extract the archive for your platform from [GitHub Releases](https://github.com/theatlasteam/wizard/releases).
2. Keep the `runtime/` directory alongside `wizard` / `wizard.exe`.
3. Download any Samsung TouchWiz **`.tar.md5`** or **`.zip`** firmware (e.g., from **SamFW**) and drop it into `firmware/` (or directly next to `wizard` / `wizard.exe`).
4. Open WIZard, select the firmware in **Emulator** (`ODIN` badge) or **Firmware**, and click **Boot** — WIZard runs in the background to extract, unsparse, download the matching AOSP Ranchu kernel/HAL base, transplant it, and boot TouchWiz automatically.

> **Notes:**
> - **Pure-Rust auto-transplant:** unpacking RFS/FAT images and reading, rebuilding, and creating ext4 partition images (`system.img`, `userdata.img`, `cache.img`) runs entirely in Rust on Linux, Windows, and macOS — **no `e2fsprogs` or `mtools` install required**.
> - **Pre-transplanted ROM folders** dropped into `roms/` also continue to work everywhere with zero transplant step.
> - Proprietary Samsung ROMs are **not** included in release archives — bring your own Odin `.tar.md5` / `.zip` firmware.

### Building from Source

#### Prerequisites

- **Rust `1.99.1`** (pinned in [`rust-toolchain.toml`](rust-toolchain.toml) with `clippy` and `rustfmt`)
- **Android SDK Emulator** (`qemu-system-armel-headless` / `emulator`) and **`adb`** (or a portable `runtime/` folder next to the binary)
- **No external `e2fsprogs` or `mtools` required** — FAT/RFS extraction and ext4 reading, rebuilding, and creation are implemented in pure Rust
- Your own Samsung Odin firmware archives (`.tar.md5` / `.zip`)

### Build &amp; Run

```bash
# Build the native GPU studio binary
cargo build --bin wizard

# Launch WIZard
cargo run --bin wizard
```

### Headless Studio Snapshots

Render deterministic 2× HiDPI PNG captures of any built-in scene directly from the GPU backend:

```bash
cargo run --bin wizard -- --snap shots/emulator.png    --scene emulator    --scale 2
cargo run --bin wizard -- --snap shots/jellybean.png   --scene jellybean   --scale 2
cargo run --bin wizard -- --snap shots/gingerbread.png --scene gingerbread --scale 2
cargo run --bin wizard -- --snap shots/odin.png        --scene odin        --scale 2
cargo run --bin wizard -- --snap shots/inspector.png   --scene inspector   --scale 2
cargo run --bin wizard -- --snap shots/console.png     --scene console     --scale 2
```

### Tests

```bash
# Full workspace unit & integration tests
cargo test --workspace

# Live ARMv7 Android ROM boot E2E tests (requires transplanted ROMs + Android SDK emulator)
cargo test -p wizard-emu --test android_touchwiz_e2e
cargo test -p wizard-emu --test jellybean_e2e
cargo test -p wizard-emu --test kitkat_e2e
```

---

## License &amp; Legal

Released under the **MIT License**.

WIZard is an independent open-source project and is not affiliated with Samsung Electronics or Google LLC. Samsung, Galaxy, TouchWiz, and Odin are trademarks of Samsung Electronics; Android is a trademark of Google LLC. No proprietary firmware images are included in this repository.
