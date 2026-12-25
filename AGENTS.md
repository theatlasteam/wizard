# AGENTS.md

## Repo shape
- Rust 1.99.1 (edition 2024) workspace with 4 members: `wizard-fw`, `wizard-emu`, `wizard-app`, `wizard-android-jni`.
- `android/` holds the native Jetpack Compose + Material 3 Android app (`dev.theatlasteam.wizard`, Gradle 8.14.3, AGP 8.11, JDK 17).
- `crates/wizard-guest` is a separate standalone workspace/crate (not built by `cargo test --workspace`).
- `.cargo/config.toml` hardcodes `target-dir = "/home/atlas/.cache/wizard-target"`; override `CARGO_TARGET_DIR` for isolated builds/CI.
- `testdata/`, `shots/`, `build/`, and `dist/` are gitignored; no proprietary Samsung firmware is committed.

## Crate boundaries
- `wizard-fw`: Odin `.tar/.tar.md5/.zip` parsing, sparse/boot/PIT/RFS handling, pure-Rust FAT/RFS extraction and ext4 read/build (`src/pure_fs.rs`), AOSP base download (`src/aosp_base.rs`, using in-process `ureq` rustls on Android), transplant pipeline (`src/transplant.rs`, `src/universal.rs`). Keep transplanting pure Rust: do not reintroduce `debugfs`, `mke2fs`, `mcopy`, `e2fsprogs`, or `mtools`.
- `wizard-emu`: device presets, QEMU/Ranchu launch (`src/android.rs` for desktop TouchWiz VMs, `src/ranchu_vm.rs` for on-device ARM64 Ranchu `libqemu_exec.so` VMs, `src/qemu.rs`/`src/live.rs` for generic QEMU), ADB/emulator-console/gRPC/QMP (TCP + Unix socket)/VNC, framebuffer rendering. `DisplayMode::TouchWizHome` is intentionally a blank non-live screen; only real framebuffers, Odin, and PoweredOff render content.
- `wizard-app`: native desktop Rune GPU UI (`src/state.rs` state/scenes, `src/views/`, `src/mockups.rs`). Mockups are embedded from `assets/mockups/` via `include_bytes!`; keep them straight-on and proportional, never warp/stretch. Document new assets in `assets/mockups/SOURCES.md`.
- `wizard-android-jni`: `cdylib` (`libwizard_jni.so`) JNI bridge exposing `wizard-fw` and `wizard-emu` to the Jetpack Compose Android app under `android/`.
- `wizard-guest`: static ARM64 guest shell for generic QEMU tests; build with `crates/wizard-guest/build_guest.sh`, not the root workspace.

## Verification commands
```bash
cargo test -p wizard-fw          # synthetic + real-firmware tests; real ones skip if testdata missing
cargo test -p wizard-emu --lib   # fast emulator unit tests
cargo test -p wizard-android-jni # JNI engine unit tests
cargo check -p wizard-app        # desktop UI compile check
cargo build --bin wizard         # desktop binary
cargo test --workspace           # all workspace tests (includes slow/env-dependent e2e)
ANDROID_HOME=/mnt/Files/Android/sdk scripts/build_android.sh --abi arm64-v8a --release
```
- `scripts/fetch_android_qemu.sh` stages the 8 required `arm64-v8a` runtime `.so` libraries (`libqemu_exec.so` + deps) from local cache or `youlong-sandbox` v0.2.0 with SHA-256 verification.
- On-device Android builds require `android:extractNativeLibs="true"` + `useLegacyPackaging = true`, `minSdk = 28`, `JAVA_HOME=/usr/lib/jvm/openjdk17` for Gradle 8.14.3, and NDK r28 `AR_*=llvm-ar` / `RANLIB_*=llvm-ranlib` for `ring`.
- Headless UI snapshots (2x HiDPI; scenes in `crates/wizard-app/src/main.rs`):
  `cargo run --bin wizard -- --snap shots/emulator.png --scene emulator --scale 2` (also `jellybean`, `gingerbread`, `odin`, `inspector`, `console`, `live_emulator`).
- Live boot E2E tests are slow and environment-dependent: `cargo test -p wizard-emu --test android_touchwiz_e2e`, `jellybean_e2e`, `kitkat_e2e`, `full_emulation_e2e`, `live_qemu_tests`. They require an installed Android SDK emulator (or bundled runtime), cached transplanted ROMs, and guest kernel/initramfs; several paths are hardcoded under `/mnt/Files/wizard/testdata`, `/home/atlas/.cache/wizard-android`, and `/home/atlas/.cache/wizard-guest`.
- `crates/wizard-fw/tests/transplant_tests.rs` skips if `/mnt/Files/wizard/testdata/GT-S5360_XME_S5360DXMJ1.zip` or `api10-base` is absent; `universal_tests.rs` builds synthetic images in `/dev/shm`.

## Emulator/runtime gotchas
- Launching bundled `qemu-system-armel-headless` directly requires:
  - `ANDROID_EMULATOR_LAUNCHER_DIR=<runtime>/emulator` (otherwise renderer init fails with `Invalid GLES library mode 'swiftshader'` / `<unknown-launcher-dir>`).
  - library path containing `<runtime>/emulator/lib64` and `<runtime>/emulator/lib64/gles_swiftshader` (`LD_LIBRARY_PATH` on Linux, `DYLD_LIBRARY_PATH` on macOS, prepended `PATH` on Windows).
- `AndroidTouchWizVm::start` sets those; preserve them if changing process spawn.
- Runtime discovery checks `<exe_dir>/runtime`, `<exe_dir>/../runtime`, `./runtime`, then system SDK roots. ROM cache roots: `%LOCALAPPDATA%\wizard-android` (Windows), `~/Library/Caches/wizard-android` (macOS), `~/.cache/wizard-android` (Linux; code prefers `/home/atlas/.cache/wizard-android` when present).
- GPU default is `swiftshader_indirect`; `WIZARD_GPU_MODE` overrides it. AOSP bases are auto-downloaded into `<cache_root>/api{N}-base` (`api10-base` is the only local cache in this environment).
- Windows `build.rs` embeds `assets/wizard.ico` via `rc.exe`/`llvm-rc`/`windres`; missing tools only warn and omit the icon.

## Release/CI
- `.github/workflows/release.yml` runs only on `v*` tags or manual dispatch; pushing `main` does not start a build.
- Manual release/build: `gh workflow run release.yml --ref main -f tag=vX.Y.Z` (the workflow input default is stale `v0.2.0`; pass the intended tag explicitly).
- CI overrides `CARGO_TARGET_DIR` and runs `scripts/bundle_runtime.py` to fetch/filter the latest Android Emulator + ADB into `runtime/`; it verifies `qemu-system-armel-headless`, `adb`, and `emulator/lib64/gles_swiftshader` exist. Keep that layout intact if editing the bundler.
- CI build jobs use `continue-on-error`; the release job still publishes whichever platform artifacts succeeded.
