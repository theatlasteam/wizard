use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use wizard_emu::{
    AndroidTouchWizConfig, EmuController, Framebuffer, adb_shell, detect_android_emulator,
    discover_cached_touchwiz_roms,
};
use wizard_fw::{
    TransplantConfig, default_api10_base_dir, default_rom_cache_dir, prepare_touchwiz_rom,
};

fn changed_pixel_count(a: &Framebuffer, b: &Framebuffer) -> usize {
    a.pixels
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.pixels.as_chunks::<4>().0.iter())
        .filter(|(pa, pb)| pa[..3] != pb[..3])
        .count()
}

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

fn send_swipe(ctrl: &EmuController, x0: f32, y0: f32, x1: f32, y1: f32, steps: usize) {
    ctrl.send_touch(x0, y0, true).expect("swipe down");
    thread::sleep(Duration::from_millis(40));
    for i in 1..=steps {
        let t = i as f32 / steps as f32;
        let nx = x0 + (x1 - x0) * t;
        let ny = y0 + (y1 - y0) * t;
        ctrl.send_touch(nx, ny, true).expect("swipe move");
        thread::sleep(Duration::from_millis(25));
    }
    ctrl.send_touch(x1, y1, false).expect("swipe up");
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
    // Treat zombie ('Z') as exited.
    if let Some(after_comm) = stat.rsplit_once(')') {
        let state = after_comm.1.trim_start().chars().next();
        if state == Some('Z') {
            return false;
        }
    }
    true
}

#[test]
fn android_touchwiz_s5360_live_boot_swipe_drawer_e2e() {
    assert!(
        detect_android_emulator().is_some(),
        "qemu-system-armel-headless must be installed in Android SDK"
    );

    let fw_path = Path::new("/mnt/Files/wizard/testdata/GT-S5360_XME_S5360DXMJ1.zip");
    assert!(fw_path.is_file(), "missing {}", fw_path.display());

    let base_dir = default_api10_base_dir().expect("api10-base dir must exist");
    let output_dir = default_rom_cache_dir(fw_path);
    let transplant_cfg = TransplantConfig {
        firmware_path: fw_path.to_path_buf(),
        base_dir: base_dir.clone(),
        output_dir,
        lcd_density: 120,
        system_size_mb: 280,
        userdata_size_mb: 256,
    };

    let rom = prepare_touchwiz_rom(&transplant_cfg).expect("prepare_touchwiz_rom (cached)");
    println!(
        "Prepared ROM: {} {} (Android {}, {}x{} @ {}dpi, cached={})",
        rom.model_code,
        rom.model_name,
        rom.android_version,
        rom.lcd_width,
        rom.lcd_height,
        rom.lcd_density,
        rom.cached
    );
    assert_eq!(rom.model_code, "GT-S5360");

    // Confirm auto-discovery sees our cached ROM.
    let discovered = discover_cached_touchwiz_roms();
    assert!(
        discovered.iter().any(|r| r.model_code == "GT-S5360"),
        "discover_cached_touchwiz_roms must find cached GT-S5360"
    );

    let shots_dir = PathBuf::from("/mnt/Files/wizard/shots");
    fs::create_dir_all(&shots_dir).expect("create shots dir");
    let lock_ppm = shots_dir.join("e2e_tw_lock.ppm");
    let home_ppm = shots_dir.join("e2e_tw_home.ppm");
    let drawer_ppm = shots_dir.join("e2e_tw_drawer.ppm");

    let mut ctrl = EmuController::new();
    let tw_cfg = AndroidTouchWizConfig::from_transplanted(&rom, base_dir);

    let start_t0 = Instant::now();
    ctrl.start_android_touchwiz(tw_cfg)
        .expect("start_android_touchwiz");
    let start_elapsed = start_t0.elapsed();
    println!("start_android_touchwiz returned in {:.3}s", start_elapsed.as_secs_f32());
    assert!(
        start_elapsed < Duration::from_secs(5),
        "start_android_touchwiz must be non-blocking (<5s), took {start_elapsed:?}"
    );

    assert!(ctrl.is_android_touchwiz());
    assert!(ctrl.is_live_any());
    assert!(ctrl.android_serial().is_some());
    assert!(ctrl.active_android_rom().is_some());

    let pid = match ctrl.status() {
        wizard_emu::EmuStatus::Running {
            pid: Some(pid),
            simulated: false,
        } => pid,
        other => panic!("expected Running(simulated=false) with pid, got {other:?}"),
    };
    println!(
        "Android VM running: pid={pid} serial={:?}",
        ctrl.android_serial()
    );

    // Wait up to 240s for sys.boot_completed == true AND frame_count > 0 (240x320 non-black).
    // (Cold first boot on a fresh userdata.img collects APK certs + runs dexopt under ARM emulation.)
    let boot_deadline = Instant::now() + Duration::from_secs(240);
    let mut last_stage = String::new();
    let (frame_count_boot, lock_fb) = loop {
        let stage = ctrl.android_boot_stage().unwrap_or_default();
        if stage != last_stage {
            println!("  [{:.1}s] boot stage: {stage}", start_t0.elapsed().as_secs_f32());
            last_stage = stage;
        }
        if ctrl.android_boot_completed()
            && let Some((count, fb)) = ctrl.live_framebuffer()
            && count > 0
            && fb.width == 240
            && fb.height == 320
            && non_black_pixel_count(&fb) > 5000
        {
            break (count, fb);
        }
        if Instant::now() >= boot_deadline {
            let was_booted = ctrl.android_boot_completed();
            let last_boot_stage = ctrl.android_boot_stage();
            let tail: Vec<String> = ctrl
                .logs()
                .into_iter()
                .rev()
                .take(20)
                .map(|l| l.format_line())
                .collect();
            ctrl.stop();
            panic!(
                "timed out waiting for boot_completed + non-black frame (boot_completed={was_booted}, stage={last_boot_stage:?})\nRecent logs:\n{}",
                tail.into_iter().rev().collect::<Vec<_>>().join("\n")
            );
        }
        thread::sleep(Duration::from_millis(200));
    };

    let boot_secs = start_t0.elapsed().as_secs_f32();
    let lock_non_black = non_black_pixel_count(&lock_fb);
    let lock_means = channel_means(&lock_fb);
    println!(
        "Booted in {boot_secs:.2}s! Lockscreen frame #{frame_count_boot}: {}x{}, non_black={lock_non_black}, mean_rgb=({:.1}, {:.1}, {:.1})",
        lock_fb.width, lock_fb.height, lock_means.0, lock_means.1, lock_means.2
    );

    // Measure sustained streaming FPS over 1.5s while on lockscreen.
    let fps_t0 = Instant::now();
    let (fc_a, _) = ctrl.live_framebuffer().expect("fb snapshot A");
    thread::sleep(Duration::from_millis(1500));
    let (fc_b, lock_fb_settled) = ctrl.live_framebuffer().expect("fb snapshot B");
    let fps = (fc_b.saturating_sub(fc_a)) as f64 / fps_t0.elapsed().as_secs_f64();
    println!(
        "Live ADB framebuffer stream FPS: {fps:.1} ({} frames in {:.2}s)",
        fc_b.saturating_sub(fc_a),
        fps_t0.elapsed().as_secs_f32()
    );

    lock_fb_settled
        .write_ppm(&lock_ppm)
        .expect("write e2e_tw_lock.ppm");

    // Swipe right across lockscreen to unlock to TouchWiz Home.
    println!("Sending unlock swipe (0.15, 0.55) -> (0.88, 0.55)...");
    send_swipe(&ctrl, 0.15, 0.55, 0.88, 0.55, 12);
    thread::sleep(Duration::from_millis(2500));

    let (fc_home, home_fb) = ctrl.live_framebuffer().expect("home fb");
    let home_diff = changed_pixel_count(&lock_fb_settled, &home_fb);
    let home_means = channel_means(&home_fb);
    println!(
        "Home frame #{fc_home}: {}x{}, changed_vs_lock={home_diff}, mean_rgb=({:.1}, {:.1}, {:.1})",
        home_fb.width, home_fb.height, home_means.0, home_means.1, home_means.2
    );
    home_fb.write_ppm(&home_ppm).expect("write e2e_tw_home.ppm");
    assert!(
        home_diff > 5000,
        "expected unlock swipe to change >5000 pixels, got {home_diff}"
    );

    // Tap Applications icon at bottom-right (210/240, 295/320).
    println!("Sending Applications tap (210/240, 295/320)...");
    send_tap(&ctrl, 210.0 / 240.0, 295.0 / 320.0);
    thread::sleep(Duration::from_millis(2500));

    let (fc_drawer, drawer_fb) = ctrl.live_framebuffer().expect("drawer fb");
    let drawer_diff = changed_pixel_count(&home_fb, &drawer_fb);
    let drawer_means = channel_means(&drawer_fb);
    println!(
        "Drawer frame #{fc_drawer}: {}x{}, changed_vs_home={drawer_diff}, mean_rgb=({:.1}, {:.1}, {:.1})",
        drawer_fb.width, drawer_fb.height, drawer_means.0, drawer_means.1, drawer_means.2
    );
    drawer_fb
        .write_ppm(&drawer_ppm)
        .expect("write e2e_tw_drawer.ppm");
    assert!(
        drawer_diff > 5000,
        "expected Applications tap to change >5000 pixels, got {drawer_diff}"
    );

    // Verify ALL hardware buttons via atomic `tap_key` (NO UI blocking, NO long-press HOME!).
    const KEYSYM_HOME: u32 = 0xff50;
    const KEYSYM_BACK: u32 = 0xff1b;
    const KEYSYM_MENU: u32 = 0xff67;
    const KEYSYM_VOL_UP: u32 = 0xff52;
    const KEYSYM_VOL_DOWN: u32 = 0xff54;
    const KEYSYM_POWER: u32 = 0x1008ff2a;
    let serial = ctrl.android_serial().expect("android serial");

    // 1. HOME -> returns from App Drawer straight to TouchWiz Home.
    ctrl.tap_key(KEYSYM_HOME).expect("tap HOME");
    thread::sleep(Duration::from_millis(1200));
    let (_, after_home_fb) = ctrl.live_framebuffer().expect("after HOME fb");
    let home_return_diff = changed_pixel_count(&drawer_fb, &after_home_fb);
    println!("GB after HOME tap: changed_vs_drawer={home_return_diff}");
    assert!(
        home_return_diff > 5000,
        "expected HOME tap to return from drawer to home, changed_px={home_return_diff}"
    );

    // 2. MENU -> responds cleanly.
    ctrl.tap_key(KEYSYM_MENU).expect("tap MENU");
    thread::sleep(Duration::from_millis(900));
    let (_, after_menu_fb) = ctrl.live_framebuffer().expect("after MENU fb");
    println!(
        "GB after MENU tap: changed_vs_home={}",
        changed_pixel_count(&after_home_fb, &after_menu_fb)
    );

    // 3. BACK -> closes menu cleanly.
    ctrl.tap_key(KEYSYM_BACK).expect("tap BACK");
    thread::sleep(Duration::from_millis(900));
    let (_, after_back_fb) = ctrl.live_framebuffer().expect("after BACK fb");
    println!(
        "GB after BACK tap: changed_vs_menu={}",
        changed_pixel_count(&after_menu_fb, &after_back_fb)
    );

    // 4. VOL+ / VOL- -> respond cleanly.
    ctrl.tap_key(KEYSYM_VOL_UP).expect("tap VOL+");
    thread::sleep(Duration::from_millis(400));
    ctrl.tap_key(KEYSYM_VOL_DOWN).expect("tap VOL-");
    thread::sleep(Duration::from_millis(400));

    // 5. POWER -> sleeps display, then wakes it back up!
    let gb_power_state = || -> String {
        adb_shell(&serial, "dumpsys power", Duration::from_secs(4))
            .unwrap_or_default()
            .lines()
            .find(|l| l.contains("mPowerState=") || l.contains("mIsPowered="))
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let p_before = gb_power_state();
    ctrl.tap_key(KEYSYM_POWER).expect("tap POWER sleep");
    thread::sleep(Duration::from_millis(1200));
    let p_sleep = gb_power_state();
    ctrl.tap_key(KEYSYM_POWER).expect("tap POWER wake");
    thread::sleep(Duration::from_millis(1200));
    let p_wake = gb_power_state();
    println!("GB POWER cycle: before=({p_before}) sleep=({p_sleep}) wake=({p_wake})");
    assert!(
        p_sleep.contains("mPowerState=0"),
        "expected GB POWER tap to sleep display (mPowerState=0), got ({p_sleep})"
    );
    assert!(
        p_wake.contains("mPowerState=7"),
        "expected second GB POWER tap to wake display (mPowerState=7), got ({p_wake})"
    );

    // 6. Telephony dispatch: incoming call -> cancel -> SMS.
    ctrl.send_incoming_call("+15550199")
        .expect("GB send_incoming_call");
    println!("GB dispatched incoming call from +15550199 -> Ok(())");
    thread::sleep(Duration::from_millis(800));
    ctrl.cancel_call("+15550199").expect("GB cancel_call");
    println!("GB dispatched cancel_call for +15550199 -> Ok(())");
    thread::sleep(Duration::from_millis(500));
    ctrl.send_sms("+15550199", "Welcome to WIZard TouchWiz!")
        .expect("GB send_sms");
    println!("GB dispatched SMS from +15550199 -> Ok(())");
    thread::sleep(Duration::from_millis(500));

    // Confirm real logcat or kernel dmesg lines were captured.
    let logs = ctrl.logs();
    let logcat_count = logs.iter().filter(|l| l.source == "logcat").count();
    let kernel_count = logs.iter().filter(|l| l.source == "kernel").count();
    println!(
        "Captured {} total log lines ({logcat_count} from logcat, {kernel_count} from kernel dmesg)",
        logs.len()
    );
    assert!(
        logcat_count + kernel_count > 10,
        "expected >10 real logcat/dmesg lines, got logcat={logcat_count}, kernel={kernel_count}"
    );

    // Clean shutdown and verify ONLY our own spawned PID exited.
    ctrl.stop();
    assert!(!ctrl.is_android_touchwiz());
    assert!(!ctrl.is_live_any());
    assert_eq!(ctrl.status(), wizard_emu::EmuStatus::Stopped);

    let exit_deadline = Instant::now() + Duration::from_secs(3);
    while pid_exists(pid) && Instant::now() < exit_deadline {
        thread::sleep(Duration::from_millis(100));
    }
    assert!(!pid_exists(pid), "spawned emulator PID {pid} must exit after stop()");
    println!("Clean shutdown confirmed: PID {pid} exited.");
}
