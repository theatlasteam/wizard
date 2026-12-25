#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use wizard_emu::{AndroidRomSpec, AndroidTouchWizConfig, FrameTransport, RanchuOnDeviceVm};

const DEFAULT_ROM_ROOT: &str = "/home/atlas/.cache/wizard-android/roms";
const BOOT_WAIT_TIMEOUT: Duration = Duration::from_secs(120);

fn run_dir_leftovers() -> Vec<PathBuf> {
    let prefix = format!("wizard-vm-run-{}-", std::process::id());
    let Ok(entries) = fs::read_dir(std::env::temp_dir()) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|s| s.starts_with(&prefix))
        })
        .collect()
}

fn verify_rom_boot(rom_name: &str, required_markers: &[&str]) {
    if std::env::var_os("WIZARD_QEMU_WRAPPER").is_none() {
        eprintln!("skipping {rom_name}: WIZARD_QEMU_WRAPPER not set");
        return;
    }
    let rom_dir = Path::new(DEFAULT_ROM_ROOT).join(rom_name);
    if !rom_dir.is_dir() {
        eprintln!("skipping {rom_name}: {} not present", rom_dir.display());
        return;
    }

    let rom = AndroidRomSpec::from_rom_dir(&rom_dir)
        .unwrap_or_else(|e| panic!("failed to load ROM {rom_name}: {e}"));
    let config = AndroidTouchWizConfig::from_rom(rom);
    let vm = RanchuOnDeviceVm::start(config)
        .unwrap_or_else(|e| panic!("failed to start RanchuOnDeviceVm for {rom_name}: {e}"));

    let start = Instant::now();
    let mut seen_markers = vec![false; required_markers.len()];
    let mut got_frame = false;
    let mut last_dims = (0u32, 0u32);
    let mut last_transport = FrameTransport::Connecting;

    while start.elapsed() < BOOT_WAIT_TIMEOUT {
        assert!(
            vm.is_running(),
            "{rom_name}: VM exited prematurely after {:?}; tail logs: {:?}",
            start.elapsed(),
            vm.logs().into_iter().rev().take(20).collect::<Vec<_>>()
        );

        let logs = vm.logs();
        for (idx, marker) in required_markers.iter().enumerate() {
            if !seen_markers[idx]
                && logs
                    .iter()
                    .any(|line| line.message.contains(marker))
            {
                seen_markers[idx] = true;
                eprintln!(
                    "[{rom_name}] +{:.1}s matched marker: {marker}",
                    start.elapsed().as_secs_f32()
                );
            }
        }

        let (count, w, h, _pixels) = vm.live_framebuffer_shared();
        let transport = vm.frame_transport();
        if count > 0 && w > 0 && h > 0 {
            if !got_frame {
                eprintln!(
                    "[{rom_name}] +{:.1}s first frame: {w}x{h} count={count} transport={:?}",
                    start.elapsed().as_secs_f32(),
                    transport
                );
            }
            got_frame = true;
            last_dims = (w, h);
            last_transport = transport;
        }

        if seen_markers.iter().all(|&m| m) && got_frame {
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }

    // Exercise real QMP input path before shutting down.
    vm.send_touch_normalized(0.5, 0.5, true)
        .unwrap_or_else(|e| panic!("{rom_name}: touch down failed: {e}"));
    std::thread::sleep(Duration::from_millis(60));
    vm.send_touch_normalized(0.5, 0.5, false)
        .unwrap_or_else(|e| panic!("{rom_name}: touch up failed: {e}"));
    vm.tap_android_key("HOME")
        .unwrap_or_else(|e| panic!("{rom_name}: HOME tap failed: {e}"));
    std::thread::sleep(Duration::from_millis(400));

    let all_logs = vm.logs();
    let boot_stage = vm.boot_stage();
    vm.stop();

    for (marker, seen) in required_markers.iter().zip(seen_markers.iter()) {
        assert!(
            *seen,
            "{rom_name}: timed out waiting for marker `{marker}` (stage={boot_stage:?}, log_lines={})",
            all_logs.len()
        );
    }
    assert!(
        got_frame,
        "{rom_name}: did not receive any framebuffer frame within {:?}",
        BOOT_WAIT_TIMEOUT
    );
    assert!(
        matches!(
            last_transport,
            FrameTransport::QmpScreendump | FrameTransport::SharedMemoryRgba
        ),
        "{rom_name}: unexpected transport {last_transport:?}"
    );
    eprintln!(
        "[{rom_name}] PASS dims={}x{} transport={:?} stage={boot_stage:?} logs={}",
        last_dims.0,
        last_dims.1,
        last_transport,
        all_logs.len()
    );

    let leftovers = run_dir_leftovers();
    assert!(
        leftovers.is_empty(),
        "{rom_name}: expected run_dir cleanup after stop(), found: {leftovers:?}"
    );
}

#[test]
#[ignore = "requires WIZARD_QEMU_WRAPPER (qemu-aarch64 + bionic root) and cached ROMs"]
fn ranchu_on_device_boots_gingerbread_s5360() {
    verify_rom_boot("GT-S5360_XME_S5360DXMJ1", &["Linux version", "EXT4-fs (vda)"]);
}

#[test]
#[ignore = "requires WIZARD_QEMU_WRAPPER (qemu-aarch64 + bionic root) and cached ROMs"]
fn ranchu_on_device_boots_kitkat_g355h() {
    verify_rom_boot("SM-G355H_KK_4.4.2", &["Linux version", "SELinux"]);
}
