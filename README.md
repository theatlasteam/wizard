<p align="center">
  <img src="assets/logo.svg" width="140" alt="WIZard Logo" />
</p>

<h1 align="center">WIZard</h1>

<p align="center">
  <strong>Native Rust + Rune Samsung Firmware Emulator &amp; Inspector</strong><br/>
  Unpack real Odin <code>.tar.md5</code> packages, inspect Android <code>boot.img</code> / sparse / PIT partitions, and launch managed QEMU sessions — rendered natively on the GPU with <a href="https://github.com/anomalyco/rune">Rune</a>.
</p>

---

## Architecture

| Crate | Purpose |
| --- | --- |
| `wizard-fw` | Native Rust Odin `.tar` / `.tar.md5` / `.zip` unpacker, MD5 trailer verifier, Android `boot.img` & sparse image (`0xED26FF3A`) header parsers, Samsung PIT parser, and model/CSC classifier |
| `wizard-emu` | Samsung device presets (`GT-I9300`, `GT-I9500`, `SM-G900F`, `SM-G930F`, `GT-I9301I`, `GT-S5360`), `qemu-system-arm` / `qemu-system-aarch64` runner, and pure-Rust RGBA8 Odin Download Mode / Boot / TouchWiz framebuffer renderer |
| `wizard-app` | GPU-rendered desktop UI built with `anomalyco/rune`, featuring built-in headless PNG snapshots (`--snap`) for automated visual verification |

## Running

```bash
# Launch native GPU window
cargo run --bin wizard

# Render headless PNG screenshots of any scene
cargo run --bin wizard -- --snap shots/inspector.png --scene inspector --scale 2
cargo run --bin wizard -- --snap shots/emulator.png --scene emulator --scale 2
cargo run --bin wizard -- --snap shots/console.png --scene console --scale 2

# Run test suite
cargo test --workspace
```

## Legal

WIZard is an independent open-source project and is not affiliated with Samsung Electronics or Google LLC. No proprietary Samsung firmware images are distributed in this repository—bring your own Odin `.tar.md5` / `.zip` firmware packages.
