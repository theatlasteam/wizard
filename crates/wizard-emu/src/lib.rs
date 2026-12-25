//! Managed QEMU backend, Samsung device preset catalog, and pure-Rust RGBA8 framebuffer renderer.

pub mod adb_fb;
pub mod android;
pub mod emu_console;
pub mod framebuffer;
pub mod grpc_emu;
pub mod live;
pub mod presets;
pub mod qemu;
pub mod qmp;
#[cfg(unix)]
pub mod ranchu_vm;
pub mod vnc;

pub use adb_fb::{
    ADB_SERVER_ADDR, FbHeader, adb_shell, decode_fb_pixels, ensure_adb_server, fetch_framebuffer,
    find_adb_binary, parse_fb_header,
};
pub use android::{
    AndroidEmulatorPaths, AndroidRomSpec, AndroidTouchWizConfig, AndroidTouchWizVm,
    FrameTransport, android_api_level_from_version, default_cache_root_dir,
    detect_android_emulator, discover_cached_touchwiz_roms, effective_gpu_mode, has_host_gpu,
    rom_search_dirs,
};
pub use emu_console::{
    EmuConsoleClient, decode_png_to_framebuffer, decode_png_to_rgba, format_gsm_cmd, format_key_cmd,
    format_sms_cmd, format_touch_cmd, x11_keysym_to_evdev,
};
pub use framebuffer::{DisplayMode, Framebuffer};
pub use grpc_emu::{
    GrpcEmuClient, GrpcImage, GrpcKeyEventType, GrpcPhoneOp, decode_phone_response,
    encode_phone_call, encode_sms_message, evdev_name_to_code, flip_rgba_vertical_inplace,
    pick_free_grpc_port, x11_keysym_to_evdev_code,
};
pub use live::{LiveQemuConfig, LiveQemuVm, default_guest_paths};
pub use presets::{Arch, DevicePreset, all_presets, find_preset};
pub use qemu::{
    BootMode, ConsoleLine, EmuController, EmuError, EmuLaunchConfig, EmuStatus, LogLevel,
    QemuCapabilities, QemuCommandSpec, build_command, build_command_with_display, detect_qemu,
};
pub use qmp::QmpClient;
#[cfg(unix)]
pub use ranchu_vm::{OnDeviceQemuPaths, RanchuOnDeviceVm, detect_on_device_qemu};
pub use vnc::VncClient;

/// Returns the crate version string.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::time::{Duration, Instant};

    #[test]
    fn preset_catalog_contains_expected_samsung_devices() {
        let presets = all_presets();
        assert_eq!(presets.len(), 6);

        let expected = [
            ("GT-I9300", "Galaxy S III", Arch::Arm32, 4, 1024, 720, 1280, "TouchWiz Nature UX 1.0", "4.1.2"),
            ("GT-I9500", "Galaxy S4", Arch::Arm32, 4, 2048, 1080, 1920, "TouchWiz Nature UX 2.5", "4.4.2"),
            ("SM-G900F", "Galaxy S5", Arch::Arm32, 4, 2048, 1080, 1920, "TouchWiz Nature UX 3.0", "4.4.2"),
            ("SM-G930F", "Galaxy S7", Arch::Arm64, 4, 4096, 1440, 2560, "TouchWiz Grace UX", "7.0"),
            ("GT-I9301I", "Galaxy S3 Neo", Arch::Arm32, 4, 1536, 720, 1280, "TouchWiz Nature UX 2.5", "4.4.2"),
            ("GT-S5360", "Galaxy Y", Arch::Arm32, 1, 290, 240, 320, "TouchWiz 3.0", "2.3.6"),
        ];

        for (model, name, arch, cores, ram, w, h, tw, android) in expected {
            let p = find_preset(model).unwrap_or_else(|| panic!("missing preset {model}"));
            assert_eq!(p.name, name);
            assert_eq!(p.arch, arch);
            assert_eq!(p.cores, cores);
            assert_eq!(p.ram_mb, ram);
            assert_eq!(p.screen_width, w);
            assert_eq!(p.screen_height, h);
            assert_eq!(p.touchwiz_version, tw);
            assert_eq!(p.android_version, android);
            assert!(p.aspect_ratio() > 0.0);
            assert_eq!(p.resolution_label(), format!("{w}×{h}"));
        }

        let s3 = find_preset("gt-i9300").expect("case-insensitive lookup");
        assert_eq!(s3.color_name, "Pebble Blue");
        assert_eq!(s3.accent_hex, "#1c2d42");
        assert_eq!(s3.accent_rgb(), [0x1c, 0x2d, 0x42]);
        assert!(find_preset("SM-NOPE").is_none());
    }

    #[test]
    fn detect_qemu_returns_consistent_capabilities() {
        let caps = detect_qemu();
        assert_eq!(caps.arm32_available, caps.arm32_version.is_some());
        assert_eq!(caps.arm64_available, caps.arm64_version.is_some());
        assert_eq!(caps.supports(Arch::Arm32), caps.arm32_available);
        assert_eq!(caps.supports(Arch::Arm64), caps.arm64_available);
        if let Some(v) = caps.version_for(Arch::Arm32) {
            assert!(v.to_ascii_lowercase().contains("qemu"));
        }
        if let Some(v) = caps.version_for(Arch::Arm64) {
            assert!(v.to_ascii_lowercase().contains("qemu"));
        }
    }

    #[test]
    fn build_command_arm32_and_arm64_with_virtio_flags() {
        let s3 = find_preset("GT-I9300").unwrap();
        let spec = build_command(
            &s3,
            Some(Path::new("/tmp/zImage")),
            Some(Path::new("/tmp/system.img")),
            BootMode::OdinDownloadMode,
        );
        assert_eq!(spec.binary, "qemu-system-arm");
        assert!(spec.has_kernel);
        assert!(spec.has_system_img);
        assert!(spec.args.contains(&"virt".to_string()));
        assert!(spec.args.contains(&"1024".to_string()));
        assert!(spec.args.contains(&"4".to_string()));
        assert!(spec.args.contains(&"virtio-gpu-device".to_string()));
        assert!(spec.args.contains(&"virtio-blk-device,drive=sys0".to_string()));
        assert!(spec.display_command.contains("qemu-system-arm"));
        assert!(spec.display_command.contains("androidboot.mode=download"));
        assert!(spec.pretty_command.contains("\\\n"));

        let s7 = find_preset("SM-G930F").unwrap();
        let spec64 = build_command_with_display(&s7, None, None, BootMode::Normal, false);
        assert_eq!(spec64.binary, "qemu-system-aarch64");
        assert!(!spec64.has_kernel);
        assert!(!spec64.has_system_img);
        assert!(spec64.args.contains(&"cortex-a53".to_string()));
        assert!(spec64.args.contains(&"4096".to_string()));
        assert!(spec64.args.contains(&"-display".to_string()));
        assert!(spec64.args.contains(&"-serial".to_string()));
        assert!(spec64.args.contains(&"stdio".to_string()));
    }

    #[test]
    fn framebuffer_odin_download_mode_has_authentic_palette() {
        let s3 = find_preset("GT-I9300").unwrap();
        let fb = Framebuffer::render(DisplayMode::OdinDownloadMode, &s3, 360, 640);
        assert_eq!(fb.byte_len(), 360 * 640 * 4);

        let mut has_red = false;
        let mut has_teal = false;
        let mut has_white = false;
        let mut has_black = false;

        for px in fb.pixels.as_chunks::<4>().0 {
            let [r, g, b, a] = *px;
            assert_eq!(a, 255);
            if r > 200 && g < 80 && b < 80 {
                has_red = true;
            }
            if r < 60 && g > 160 && b > 190 {
                has_teal = true;
            }
            if r > 230 && g > 230 && b > 230 {
                has_white = true;
            }
            if r == 0 && g == 0 && b == 0 {
                has_black = true;
            }
        }

        assert!(has_black, "Odin mode should have pure black background");
        assert!(has_red, "Odin mode should render red ODIN MODE header");
        assert!(has_teal, "Odin mode should render teal Android robot / cyan text");
        assert!(has_white, "Odin mode should render white metadata text");
    }

    #[test]
    fn framebuffer_renders_all_modes_including_small_galaxy_y() {
        let s3 = find_preset("GT-I9300").unwrap();
        let y = find_preset("GT-S5360").unwrap();

        for mode in [
            DisplayMode::PoweredOff,
            DisplayMode::OdinDownloadMode,
            DisplayMode::TouchWizHome,
        ] {
            let fb_s3 = mode.render(&s3, 320, 568);
            assert_eq!(fb_s3.byte_len(), 320 * 568 * 4);
            assert!(fb_s3.pixels.iter().any(|&b| b > 0));

            let fb_y = mode.render(&y, 240, 320);
            assert_eq!(fb_y.byte_len(), 240 * 320 * 4);
        }

        // Non-live Android mode is a clean blank screen: no fabricated splash/TouchWiz UI and
        // distinct from both Odin Download Mode and the Powered Off state.
        let blank = DisplayMode::TouchWizHome.render(&s3, 240, 320);
        assert!(
            blank
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .all(|px| *px == [3, 4, 6, 255])
        );
        let odin = DisplayMode::OdinDownloadMode.render(&s3, 240, 320);
        assert_ne!(odin.pixels, blank.pixels);
        let off = DisplayMode::PoweredOff.render(&s3, 240, 320);
        assert_ne!(off.pixels, blank.pixels);
    }

    #[test]
    fn controller_odin_boot_lifecycle_and_logs() {
        let mut ctrl = EmuController::new();
        assert_eq!(ctrl.status(), EmuStatus::Stopped);
        assert_eq!(ctrl.display_mode(), DisplayMode::PoweredOff);
        assert!(!ctrl.is_running());

        let mut cfg = EmuLaunchConfig::for_preset("GT-I9300", BootMode::OdinDownloadMode);
        cfg.step_delay_ms = 2;
        ctrl.start(cfg).expect("start odin simulation");

        // Double start must fail while active.
        let err = ctrl.start(EmuLaunchConfig::for_preset("GT-I9300", BootMode::Normal));
        assert!(matches!(err, Err(EmuError::AlreadyRunning)));

        let deadline = Instant::now() + Duration::from_secs(3);
        while ctrl.status() != EmuStatus::OdinMode && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }

        assert_eq!(ctrl.status(), EmuStatus::OdinMode);
        assert_eq!(ctrl.display_mode(), DisplayMode::OdinDownloadMode);
        let logs = ctrl.logs();
        assert!(logs.iter().any(|l| l.level == LogLevel::Odin));
        assert!(logs.iter().any(|l| l.message.contains("ODIN MODE")));
        assert!(logs.iter().any(|l| l.source == "sboot"));
        assert_eq!(ctrl.logs_since(logs.len()).len(), 0);
        assert!(ctrl.logs_since(0).len() == logs.len());
        assert!(ctrl.render_framebuffer(240, 320).is_some());
        assert!(logs[0].format_line().contains("[INFO  ]"));

        ctrl.stop();
        assert_eq!(ctrl.status(), EmuStatus::Stopped);
        assert_eq!(ctrl.display_mode(), DisplayMode::PoweredOff);
        assert!(!ctrl.is_running());
    }

    #[test]
    fn controller_normal_boot_reaches_touchwiz_home() {
        let mut ctrl = EmuController::new();
        let mut cfg = EmuLaunchConfig::for_preset("SM-G930F", BootMode::Normal);
        cfg.step_delay_ms = 0;
        ctrl.start(cfg).expect("start normal simulation");

        let deadline = Instant::now() + Duration::from_secs(3);
        while !matches!(ctrl.status(), EmuStatus::Running { simulated: true, .. })
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(10));
        }

        assert_eq!(
            ctrl.status(),
            EmuStatus::Running {
                pid: None,
                simulated: true
            }
        );
        assert_eq!(ctrl.display_mode(), DisplayMode::TouchWizHome);
        let logs = ctrl.logs();
        assert!(logs.iter().any(|l| l.level == LogLevel::Kernel));
        assert!(logs.iter().any(|l| l.source == "touchwiz"));
        assert!(logs.iter().any(|l| l.message.contains("KNOX WARRANTY VOID")));

        ctrl.stop();
        assert_eq!(ctrl.status(), EmuStatus::Stopped);
    }

    #[test]
    fn controller_rejects_unknown_preset_and_missing_kernel() {
        let mut ctrl = EmuController::new();
        let err = ctrl.start(EmuLaunchConfig::for_preset("UNKNOWN-999", BootMode::Normal));
        assert!(matches!(err, Err(EmuError::UnknownPreset(_))));

        let mut cfg = EmuLaunchConfig::for_preset("GT-I9300", BootMode::Normal);
        cfg.kernel_path = Some("/nonexistent/wizard-test-kernel".into());
        let err = ctrl.start(cfg);
        assert!(matches!(err, Err(EmuError::KernelNotFound(_))));
        assert!(matches!(ctrl.status(), EmuStatus::Error(_)));
    }
}
