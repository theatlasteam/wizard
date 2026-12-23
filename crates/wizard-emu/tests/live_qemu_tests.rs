use std::path::PathBuf;
use std::time::{Duration, Instant};

use wizard_emu::{
    EmuController, EmuStatus, LiveQemuConfig, LiveQemuVm, default_guest_paths, detect_qemu,
};

#[test]
fn real_qemu_arm64_boots_streams_vnc_qmp_and_shuts_down_cleanly() {
    let caps = detect_qemu();
    assert!(caps.arm64_available, "qemu-system-aarch64 must be installed");

    let (kernel_path, initrd_path) = match default_guest_paths() {
        Some(paths) => paths,
        None => {
            let k = PathBuf::from("/home/atlas/.cache/wizard-guest/vmlinuz-virt");
            let i = PathBuf::from("/home/atlas/.cache/wizard-guest/initramfs-virt");
            assert!(k.is_file() && i.is_file(), "expected cached ARM64 kernel/initramfs");
            (k, i)
        }
    };

    let mut cfg = LiveQemuConfig::default_arm64(kernel_path, Some(initrd_path));
    cfg.xres = 640;
    cfg.yres = 480;
    cfg.ram_mb = 512;
    cfg.cpus = 2;

    let vm = LiveQemuVm::start(cfg).expect("start real ARM64 QEMU VM");
    let pid = vm.pid();
    assert!(vm.is_alive(), "QEMU process {pid} should be alive");

    // Verify QMP reports real VM runstate.
    let status = vm.qmp_status().expect("QMP query-status");
    assert_eq!(status, "running");

    // Wait for at least one real VNC FramebufferUpdate and real Linux boot logs on serial.
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut got_frame = false;
    let mut got_linux_banner = false;

    while Instant::now() < deadline && !(got_frame && got_linux_banner) {
        let (frames, fb) = vm.framebuffer();
        if frames > 0 && fb.width > 0 && fb.height > 0 {
            assert_eq!(fb.byte_len(), (fb.width as usize) * (fb.height as usize) * 4);
            // Every pixel alpha must be opaque (255).
            assert!(fb.pixels.as_chunks::<4>().0.iter().all(|px| px[3] == 255));
            got_frame = true;
        }
        let logs = vm.logs();
        if logs
            .iter()
            .any(|l| l.message.contains("Booting Linux") || l.message.contains("Linux version"))
        {
            got_linux_banner = true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    assert!(got_frame, "expected at least 1 real VNC FramebufferUpdate");
    assert!(
        got_linux_banner,
        "expected real Linux kernel boot banner in serial logs, got: {:?}",
        vm.logs()
            .iter()
            .take(10)
            .map(|l| &l.message)
            .collect::<Vec<_>>()
    );

    // Send a real VNC pointer event and key event cleanly (press + release).
    vm.send_touch_normalized(0.5, 0.5, true)
        .expect("send VNC touch down");
    vm.send_touch_normalized(0.5, 0.5, false)
        .expect("send VNC touch up");
    vm.send_key(0xFF0D, true).expect("send VNC Return key down");
    vm.send_key(0xFF0D, false).expect("send VNC Return key up");

    // Test Framebuffer::write_ppm on a real captured frame.
    let (_, fb) = vm.framebuffer();
    let ppm_path = std::env::temp_dir().join(format!("wizard-emu-test-{pid}.ppm"));
    fb.write_ppm(&ppm_path).expect("write real QEMU frame to PPM");
    let ppm_bytes = std::fs::read(&ppm_path).expect("read written PPM");
    let expected_header = format!("P6\n{} {}\n255\n", fb.width, fb.height);
    assert!(ppm_bytes.starts_with(expected_header.as_bytes()));
    assert_eq!(
        ppm_bytes.len(),
        expected_header.len() + (fb.width as usize) * (fb.height as usize) * 3
    );
    let _ = std::fs::remove_file(&ppm_path);

    // Clean shutdown and verify process is gone.
    vm.stop();
    assert!(!vm.is_alive(), "QEMU process {pid} must exit after stop()");
    drop(vm);
}

#[test]
fn emu_controller_streams_live_qemu_and_forwards_input() {
    let (kernel_path, initrd_path) =
        default_guest_paths().expect("cached ARM64 guest kernel/initramfs must exist");

    let mut cfg = LiveQemuConfig::default_arm64(kernel_path, Some(initrd_path));
    cfg.xres = 640;
    cfg.yres = 480;
    cfg.ram_mb = 512;
    cfg.cpus = 2;

    let mut ctrl = EmuController::new();
    ctrl.start_live_qemu(cfg)
        .expect("controller should start live QEMU VM");
    assert!(ctrl.is_live_qemu());
    assert!(matches!(
        ctrl.status(),
        EmuStatus::Running {
            pid: Some(_),
            simulated: false
        }
    ));
    assert_eq!(ctrl.qmp_status().expect("qmp active").expect("qmp ok"), "running");

    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if let Some((frames, _)) = ctrl.live_framebuffer()
            && frames > 0
            && ctrl
                .logs()
                .iter()
                .any(|l| l.message.contains("Booting Linux") || l.message.contains("Linux version"))
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    let (frames, fb) = ctrl.live_framebuffer().expect("live framebuffer present");
    assert!(frames > 0, "expected streamed VNC frames");
    assert!(fb.width > 0 && fb.height > 0);
    assert!(ctrl.render_framebuffer(fb.width, fb.height).is_some());

    ctrl.send_touch(0.25, 0.75, true).expect("send touch down");
    ctrl.send_touch(0.25, 0.75, false).expect("send touch up");
    ctrl.send_key(0x0061, true).expect("send 'a' down");
    ctrl.send_key(0x0061, false).expect("send 'a' up");

    ctrl.stop();
    assert!(!ctrl.is_live_qemu());
    assert_eq!(ctrl.status(), EmuStatus::Stopped);
}
