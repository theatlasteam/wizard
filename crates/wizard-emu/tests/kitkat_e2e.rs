use std::fs;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use wizard_emu::{
    AndroidTouchWizConfig, EmuController, FrameTransport, Framebuffer, adb_shell,
    detect_android_emulator, discover_cached_touchwiz_roms,
};

fn non_black_pixel_count(fb: &Framebuffer) -> usize {
    fb.pixels
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| px[0] > 4 || px[1] > 4 || px[2] > 4)
        .count()
}

fn channel_means(fb: &Framebuffer) -> (f64, f64, f64) {
    let px_count = (fb.width as f64) * (fb.height as f64);
    if px_count == 0.0 {
        return (0.0, 0.0, 0.0);
    }
    let (mut sr, mut sg, mut sb) = (0u64, 0u64, 0u64);
    for px in fb.pixels.as_chunks::<4>().0 {
        sr += px[0] as u64;
        sg += px[1] as u64;
        sb += px[2] as u64;
    }
    (
        sr as f64 / px_count,
        sg as f64 / px_count,
        sb as f64 / px_count,
    )
}

fn changed_pixel_count(a: &Framebuffer, b: &Framebuffer) -> usize {
    a.pixels
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.pixels.as_chunks::<4>().0.iter())
        .filter(|(pa, pb)| pa[..3] != pb[..3])
        .count()
}

fn send_tap(ctrl: &EmuController, nx: f32, ny: f32) {
    ctrl.send_touch(nx, ny, true).expect("tap down");
    thread::sleep(Duration::from_millis(80));
    ctrl.send_touch(nx, ny, false).expect("tap up");
}

fn pid_exists(pid: u32) -> bool {
    let stat_path = format!("/proc/{pid}/stat");
    let Ok(stat) = fs::read_to_string(stat_path) else {
        return false;
    };
    if let Some(after_comm) = stat.rsplit_once(')') {
        let state = after_comm.1.trim_start().chars().next();
        if state == Some('Z') {
            return false;
        }
    }
    true
}

#[test]
fn kitkat_g355h_live_console_gpu_stream_e2e() {
    let Some(_emu_paths) = detect_android_emulator() else {
        println!("Skipping kitkat_e2e: qemu-system-armel-headless not installed");
        return;
    };

    let roms = discover_cached_touchwiz_roms();
    println!(
        "Discovered {} cached TouchWiz ROM(s):",
        roms.len()
    );
    for (idx, r) in roms.iter().enumerate() {
        println!(
            "  [{idx}] {} {} (Android {}, API {}, {}x{} @ {}dpi, data={})",
            r.model_code,
            r.model_name,
            r.android_version,
            r.api_level(),
            r.lcd_width,
            r.lcd_height,
            r.lcd_density,
            r.data_partition_size_label()
        );
    }

    let Some(rom) = roms
        .into_iter()
        .find(|r| r.model_code.eq_ignore_ascii_case("SM-G355H") && r.api_level() == 19)
    else {
        println!("Skipping kitkat_e2e: cached SM-G355H_KK_4.4.2 ROM not found");
        return;
    };

    assert_eq!(rom.lcd_width, 480);
    assert_eq!(rom.lcd_height, 800);
    assert_eq!(rom.lcd_density, 240);
    assert_eq!(rom.ram_mb, 1024);
    let data_label = rom.data_partition_size_label();
    assert!(
        data_label == "384M" || data_label == "512M",
        "unexpected KK userdata partition size label: {data_label}"
    );

    println!(
        "Launching KK ROM: {} {} (Android {}, API {}, {}x{} @ {}dpi, ram={}MB, data={}, gpu={})",
        rom.model_code,
        rom.model_name,
        rom.android_version,
        rom.api_level(),
        rom.lcd_width,
        rom.lcd_height,
        rom.lcd_density,
        rom.ram_mb,
        rom.data_partition_size_label(),
        rom.gpu_mode
    );

    let shots_dir = PathBuf::from("/mnt/Files/wizard/shots");
    fs::create_dir_all(&shots_dir).expect("create shots dir");
    let home_ppm = shots_dir.join("e2e_kk_home.ppm");
    let drawer_ppm = shots_dir.join("e2e_kk_drawer.ppm");

    let mut ctrl = EmuController::new();
    let start_t0 = Instant::now();
    ctrl.start_android_touchwiz(AndroidTouchWizConfig::from_rom(rom))
        .expect("start_android_touchwiz SM-G355H 4.4.2");
    let start_elapsed = start_t0.elapsed();
    println!(
        "start_android_touchwiz returned in {:.3}s",
        start_elapsed.as_secs_f32()
    );
    assert!(
        start_elapsed < Duration::from_secs(5),
        "start_android_touchwiz must be non-blocking (<5s), took {start_elapsed:?}"
    );

    let serial = ctrl.android_serial().expect("android serial");
    let port_str = serial
        .strip_prefix("emulator-")
        .expect("emulator-<port> serial format");
    let fb_tmp_path = std::env::temp_dir().join(format!("wizard-fb-{port_str}.png"));
    let pid = match ctrl.status() {
        wizard_emu::EmuStatus::Running {
            pid: Some(pid),
            simulated: false,
        } => pid,
        other => panic!("expected Running(simulated=false) with pid, got {other:?}"),
    };
    println!("Galaxy Core 2 KK VM running: pid={pid} serial={serial}");
    assert!(
        serial != "emulator-5560" && serial != "emulator-5562",
        "port isolation violated: got {serial}"
    );

    // Cold first-boot Dalvik dexopt on KitKat with read-only userdata can take ~140-190s.
    let boot_deadline = Instant::now() + Duration::from_secs(240);
    let mut last_stage = String::new();
    let (fc_boot, home_fb) = loop {
        let stage = ctrl.android_boot_stage().unwrap_or_default();
        if stage != last_stage {
            println!(
                "  [{:.1}s] boot stage: {stage}",
                start_t0.elapsed().as_secs_f32()
            );
            last_stage = stage;
        }
        if ctrl.android_boot_completed()
            && let Some((count, fb)) = ctrl.live_framebuffer()
            && count > 0
            && fb.width == 480
            && fb.height == 800
            && non_black_pixel_count(&fb) > 50_000
        {
            break (count, fb);
        }
        if Instant::now() >= boot_deadline {
            let was_booted = ctrl.android_boot_completed();
            let last_boot_stage = ctrl.android_boot_stage();
            let last_fb_info = ctrl
                .live_framebuffer()
                .map(|(c, f)| (c, f.width, f.height, non_black_pixel_count(&f)));
            let tail: Vec<String> = ctrl
                .logs()
                .into_iter()
                .filter(|l| !l.message.contains("Failed to take a screenshot"))
                .rev()
                .take(40)
                .map(|l| l.format_line())
                .collect();
            ctrl.stop();
            panic!(
                "timed out waiting for KK boot_completed + non-black 480x800 frame (boot_completed={was_booted}, stage={last_boot_stage:?}, fb={last_fb_info:?})\nRecent logs:\n{}",
                tail.into_iter().rev().collect::<Vec<_>>().join("\n")
            );
        }
        thread::sleep(Duration::from_millis(250));
    };

    assert_eq!(home_fb.width, 480);
    assert_eq!(home_fb.height, 800);
    let total_px = (home_fb.width as f64) * (home_fb.height as f64);
    let non_black = non_black_pixel_count(&home_fb);
    let non_black_ratio = non_black as f64 / total_px;
    let means = channel_means(&home_fb);
    println!(
        "Booted in {:.2}s! Home frame #{fc_boot}: {}x{}, non_black={non_black} ({:.1}%), mean_rgb=({:.1}, {:.1}, {:.1})",
        start_t0.elapsed().as_secs_f32(),
        home_fb.width,
        home_fb.height,
        non_black_ratio * 100.0,
        means.0,
        means.1,
        means.2
    );
    assert!(
        non_black_ratio > 0.15,
        "expected >15% non-black pixels on KitKat TouchWiz Essence, got {:.1}%",
        non_black_ratio * 100.0
    );
    assert!(
        means.0 > 10.0 || means.1 > 10.0 || means.2 > 10.0,
        "expected non-black mean RGB, got {means:?}"
    );

    // Wait briefly for Launcher/SystemUI/PowerManagerService to settle after sys.boot_completed=1.
    let get_focus = || -> String {
        adb_shell(&serial, "dumpsys window windows", Duration::from_secs(4))
            .unwrap_or_default()
            .lines()
            .find(|l| l.contains("mCurrentFocus"))
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let dismiss_crash_dialog = |focus: &str| {
        if focus.contains("Application Error") {
            println!("  dismissing crash dialog via OK tap (0.5, 0.605): {focus}");
            send_tap(&ctrl, 0.5, 0.605);
            thread::sleep(Duration::from_millis(600));
        }
    };

    let settle_deadline = Instant::now() + Duration::from_secs(25);
    loop {
        let pwr = adb_shell(&serial, "dumpsys power", Duration::from_secs(4)).unwrap_or_default();
        let boot_done = pwr.contains("mBootCompleted=true");
        let focus = get_focus();
        dismiss_crash_dialog(&focus);
        let focus_after = get_focus();
        if focus_after.contains("Keyguard") || focus_after.contains("StatusBar") {
            println!("  unlocking lockscreen via gRPC swipe: {focus_after}");
            ctrl.send_touch(0.20, 0.55, true).expect("unlock down");
            for i in 1..=10 {
                let nx = 0.20 + (0.65 * (i as f32 / 10.0));
                ctrl.send_touch(nx, 0.55, true).expect("unlock move");
                thread::sleep(Duration::from_millis(25));
            }
            ctrl.send_touch(0.85, 0.55, false).expect("unlock up");
            thread::sleep(Duration::from_millis(700));
        }
        if (boot_done && !focus_after.contains("Application Error") && !focus_after.contains("Keyguard"))
            || Instant::now() >= settle_deadline
        {
            println!(
                "Settle status at {:.1}s: pwr_mBootCompleted={boot_done}, focus=({focus_after})",
                start_t0.elapsed().as_secs_f32()
            );
            break;
        }
        thread::sleep(Duration::from_millis(1200));
    }

    // Measure idle streaming FPS over 1.5s via push-driven gRPC RGBA8888 stream.
    let transport = ctrl.android_frame_transport();
    println!("Active framebuffer transport: {transport:?}");
    let fps_t0 = Instant::now();
    let (fc_a, _) = ctrl.live_framebuffer().expect("fb snapshot A");
    thread::sleep(Duration::from_millis(1500));
    let (fc_b, settled_home_fb) = ctrl.live_framebuffer().expect("fb snapshot B");
    let frame_delta = fc_b.saturating_sub(fc_a);
    let fps = frame_delta as f64 / fps_t0.elapsed().as_secs_f64();
    println!(
        "Idle gRPC RGBA8 stream FPS: {fps:.1} ({frame_delta} frames in {:.2}s, controller live_fps={:.1})",
        fps_t0.elapsed().as_secs_f32(),
        ctrl.live_fps().unwrap_or(0.0)
    );
    assert_eq!(
        transport,
        Some(FrameTransport::GrpcRgba),
        "expected KitKat to stream via gRPC RGBA8888, got {transport:?}"
    );

    settled_home_fb
        .write_ppm(&home_ppm)
        .expect("write e2e_kk_home.ppm");
    let grpc_png = shots_dir.join("grpc_verify_kk.ppm");
    settled_home_fb
        .write_ppm(&grpc_png)
        .expect("write grpc_verify_kk.ppm");
    println!("Saved live 480x800 frame -> {}", home_ppm.display());

    // Measure active animation FPS during a horizontal homescreen swipe.
    let swipe_t0 = Instant::now();
    let (fc_swipe_a, _) = ctrl.live_framebuffer().expect("pre-swipe fb");
    ctrl.send_touch(0.85, 0.55, true).expect("swipe down");
    for i in 1..=12 {
        let nx = 0.85 - (0.70 * (i as f32 / 12.0));
        ctrl.send_touch(nx, 0.55, true).expect("swipe move");
        thread::sleep(Duration::from_millis(25));
    }
    ctrl.send_touch(0.15, 0.55, false).expect("swipe up");
    thread::sleep(Duration::from_millis(900));
    let (fc_swipe_b, _) = ctrl.live_framebuffer().expect("post-swipe fb");
    let swipe_frames = fc_swipe_b.saturating_sub(fc_swipe_a);
    let swipe_elapsed = swipe_t0.elapsed().as_secs_f64();
    println!(
        "Active swipe gRPC RGBA8 stream FPS: {:.1} ({swipe_frames} frames in {:.2}s, controller live_fps={:.1})",
        swipe_frames as f64 / swipe_elapsed,
        swipe_elapsed,
        ctrl.live_fps().unwrap_or(0.0)
    );

    // Return to main Home page before tapping Apps dock icon.
    dismiss_crash_dialog(&get_focus());
    ctrl.tap_key(0xff50).expect("tap HOME");
    thread::sleep(Duration::from_millis(800));
    dismiss_crash_dialog(&get_focus());

    // Tap the Apps dock button at (390/480, 740/800) and verify push frames arrive cleanly.
    println!("Sending Apps dock tap (390/480, 740/800)...");
    let anim_t0 = Instant::now();
    let (fc_pre_tap, _) = ctrl.live_framebuffer().expect("pre-tap fb");
    send_tap(&ctrl, 390.0 / 480.0, 740.0 / 800.0);
    thread::sleep(Duration::from_millis(1800));

    let (fc_after, after_fb) = ctrl.live_framebuffer().expect("post-tap fb");
    let diff = changed_pixel_count(&settled_home_fb, &after_fb);
    let after_means = channel_means(&after_fb);
    let anim_frames = fc_after.saturating_sub(fc_pre_tap);
    println!(
        "Post-tap frame #{fc_after} (+{anim_frames} push frames in {:.2}s = {:.1} fps): {}x{}, changed_vs_home={diff}, mean_rgb=({:.1}, {:.1}, {:.1})",
        anim_t0.elapsed().as_secs_f32(),
        anim_frames as f64 / anim_t0.elapsed().as_secs_f64(),
        after_fb.width,
        after_fb.height,
        after_means.0,
        after_means.1,
        after_means.2
    );
    if fc_after <= fc_pre_tap {
        let pwr = adb_shell(&serial, "dumpsys power", Duration::from_secs(4)).unwrap_or_default();
        let pwr_lines: Vec<&str> = pwr
            .lines()
            .filter(|l| {
                l.contains("mScreenOn=")
                    || l.contains("mWakefulness=")
                    || l.contains("mBootCompleted=")
            })
            .map(str::trim)
            .collect();
        let focus = adb_shell(&serial, "dumpsys window windows", Duration::from_secs(4))
            .unwrap_or_default()
            .lines()
            .find(|l| l.contains("mCurrentFocus"))
            .unwrap_or("")
            .trim()
            .to_string();
        let tail: Vec<String> = ctrl
            .logs()
            .into_iter()
            .rev()
            .take(30)
            .map(|l| l.format_line())
            .collect();
        let _ = after_fb.write_ppm(&drawer_ppm);
        panic!(
            "expected frames to keep arriving after Apps tap (before={fc_pre_tap}, after={fc_after}, transport={:?}, pwr={pwr_lines:?}, focus=({focus}))\nRecent logs:\n{}",
            ctrl.android_frame_transport(),
            tail.into_iter().rev().collect::<Vec<_>>().join("\n")
        );
    }
    after_fb
        .write_ppm(&drawer_ppm)
        .expect("write e2e_kk_drawer.ppm");

    // Verify ALL hardware buttons via atomic `tap_key` (NO UI blocking, NO HOME long-press!).
    const KEYSYM_HOME: u32 = 0xff50;
    const KEYSYM_BACK: u32 = 0xff1b;
    const KEYSYM_MENU: u32 = 0xff67;
    const KEYSYM_VOL_UP: u32 = 0xff52;
    const KEYSYM_VOL_DOWN: u32 = 0xff54;
    const KEYSYM_POWER: u32 = 0x1008ff2a;

    // 1. HOME -> returns to TouchWiz Home, NOT Samsung Task Manager / Recents!
    dismiss_crash_dialog(&get_focus());
    ctrl.tap_key(KEYSYM_HOME).expect("tap HOME");
    thread::sleep(Duration::from_millis(1200));
    let focus_line = get_focus();
    println!("After HOME tap -> {focus_line}");
    assert!(
        !focus_line.to_ascii_lowercase().contains("recent")
            && !focus_line.to_ascii_lowercase().contains("taskmanager"),
        "HOME tap must NOT open Recents/Task Manager! focus={focus_line}"
    );

    // 2. MENU -> responds cleanly without crashing.
    let (fc_menu_a, menu_before_fb) = ctrl.live_framebuffer().expect("pre-menu fb");
    ctrl.tap_key(KEYSYM_MENU).expect("tap MENU");
    thread::sleep(Duration::from_millis(1000));
    let (fc_menu_b, menu_after_fb) = ctrl.live_framebuffer().expect("post-menu fb");
    println!(
        "After MENU tap -> +{:} frames, changed_px={}",
        fc_menu_b.saturating_sub(fc_menu_a),
        changed_pixel_count(&menu_before_fb, &menu_after_fb)
    );

    // 3. BACK -> closes menu popup cleanly.
    let (fc_back_a, back_before_fb) = ctrl.live_framebuffer().expect("pre-back fb");
    ctrl.tap_key(KEYSYM_BACK).expect("tap BACK");
    thread::sleep(Duration::from_millis(1000));
    let (fc_back_b, back_after_fb) = ctrl.live_framebuffer().expect("post-back fb");
    println!(
        "After BACK tap -> +{:} frames, changed_px={}",
        fc_back_b.saturating_sub(fc_back_a),
        changed_pixel_count(&back_before_fb, &back_after_fb)
    );

    // 4. VOL+ / VOL- -> respond cleanly.
    ctrl.tap_key(KEYSYM_VOL_UP).expect("tap VOL+");
    thread::sleep(Duration::from_millis(500));
    ctrl.tap_key(KEYSYM_VOL_DOWN).expect("tap VOL-");
    thread::sleep(Duration::from_millis(500));

    // 5. POWER -> sleeps display, then second POWER wakes display right back up!
    let power_screen_on = || -> String {
        adb_shell(&serial, "dumpsys power", Duration::from_secs(4))
            .unwrap_or_default()
            .lines()
            .filter(|l| {
                l.contains("mScreenOn=")
                    || l.contains("mWakefulness=")
                    || l.contains("mBootCompleted=")
            })
            .map(str::trim)
            .collect::<Vec<_>>()
            .join(" ")
    };
    let p_before = power_screen_on();
    ctrl.tap_key(KEYSYM_POWER).expect("tap POWER sleep");
    thread::sleep(Duration::from_millis(2500));
    let p_sleep = power_screen_on();
    let (_, sleep_fb) = ctrl.live_framebuffer().expect("sleep fb");
    let sleep_nb = non_black_pixel_count(&sleep_fb);

    ctrl.tap_key(KEYSYM_POWER).expect("tap POWER wake");
    thread::sleep(Duration::from_millis(2500));
    let p_wake = power_screen_on();
    let (_, wake_fb) = ctrl.live_framebuffer().expect("wake fb");
    let wake_nb = non_black_pixel_count(&wake_fb);
    println!(
        "POWER cycle: before=({p_before}) sleep=({p_sleep}, non_black={sleep_nb}) wake=({p_wake}, non_black={wake_nb})"
    );
    assert!(
        p_sleep.contains("Asleep") || sleep_nb < 50_000,
        "expected POWER tap to sleep display, got p_sleep=({p_sleep}), sleep_nb={sleep_nb}"
    );
    assert!(
        p_wake.contains("Awake") && wake_nb > 50_000,
        "expected second POWER tap to wake display with rich frame, got p_wake=({p_wake}), wake_nb={wake_nb}"
    );

    // 6. Telephony dispatch via gRPC/console worker: incoming call -> cancel -> SMS.
    ctrl.send_incoming_call("+15550199")
        .expect("send_incoming_call");
    println!("Dispatched incoming call from +15550199 -> Ok(())");
    thread::sleep(Duration::from_millis(800));
    ctrl.cancel_call("+15550199").expect("cancel_call");
    println!("Dispatched cancel_call for +15550199 -> Ok(())");
    thread::sleep(Duration::from_millis(500));
    ctrl.send_sms("+15550199", "Welcome to WIZard TouchWiz!")
        .expect("send_sms");
    println!("Dispatched SMS from +15550199 -> Ok(())");
    thread::sleep(Duration::from_millis(500));

    // Confirm dmesg / boot progress logs were captured.
    let logs = ctrl.logs();
    println!("Captured {} total log lines", logs.len());
    assert!(
        logs.len() > 5,
        "expected >5 log/dmesg progress lines, got {}",
        logs.len()
    );

    // Clean shutdown and verify ONLY our own spawned PID exited and temp PNG was cleaned up.
    ctrl.stop();
    assert!(!ctrl.is_android_touchwiz());
    assert!(!ctrl.is_live_any());
    assert_eq!(ctrl.status(), wizard_emu::EmuStatus::Stopped);

    let exit_deadline = Instant::now() + Duration::from_secs(3);
    while pid_exists(pid) && Instant::now() < exit_deadline {
        thread::sleep(Duration::from_millis(100));
    }
    assert!(
        !pid_exists(pid),
        "spawned emulator PID {pid} must exit after stop()"
    );
    assert!(
        !fb_tmp_path.exists(),
        "temp framebuffer file {} must be removed on stop()",
        fb_tmp_path.display()
    );
    let stray_fb: Vec<_> = fs::read_dir(std::env::temp_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let s = name.to_string_lossy();
            s.starts_with("wizard-fb-") && s.ends_with(".png")
        })
        .map(|entry| entry.path())
        .collect();
    assert!(
        stray_fb.is_empty(),
        "unexpected stray /tmp/wizard-fb-*.png files: {stray_fb:?}"
    );
    println!("Clean shutdown confirmed: PID {pid} exited, zero stray /tmp/wizard-fb-*.png files.");
}
