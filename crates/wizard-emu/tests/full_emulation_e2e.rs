use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use wizard_emu::{Framebuffer, LiveQemuConfig, LiveQemuVm, detect_qemu};
use wizard_fw::{build_virtio_metadata_disk, inspect_firmware};

fn parse_evdev_count(logs: &[String]) -> Option<usize> {
    for line in logs {
        if let Some(rest) = line.strip_prefix("[WIZARD-GUEST] evdev devices: ")
            && let Ok(n) = rest.trim().parse::<usize>()
        {
            return Some(n);
        }
    }
    None
}

fn count_color_buckets(fb: &Framebuffer) -> (usize, usize, usize, usize) {
    let mut non_black = 0usize;
    let mut red = 0usize;
    let mut teal = 0usize;
    let mut black = 0usize;

    for px in fb.pixels.as_chunks::<4>().0 {
        let [r, g, b, _a] = *px;
        if r == 0 && g == 0 && b == 0 {
            black += 1;
        } else {
            non_black += 1;
        }
        // Matches Odin header red [238, 48, 36]
        if r > 200 && g < 80 && b < 80 {
            red += 1;
        }
        // Matches Odin Android robot teal [0, 188, 216] / cyan [56, 216, 250]
        if r < 80 && g > 160 && b > 190 {
            teal += 1;
        }
    }
    (non_black, red, teal, black)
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

#[test]
fn full_arm64_qemu_evdev_touch_and_wizardfw_e2e() {
    let caps = detect_qemu();
    assert!(caps.arm64_available, "qemu-system-aarch64 must be installed");

    let fw_archive = Path::new("/mnt/Files/wizard/testdata/BL_I9301IXXUANF5.tar.md5");
    assert!(
        fw_archive.is_file(),
        "missing test firmware archive: {}",
        fw_archive.display()
    );

    let pkg = inspect_firmware(fw_archive).expect("inspect Samsung BL firmware");
    println!(
        "Inspected firmware: file={} model_code={:?} model_name={:?} slot={:?} arch={:?} partitions={}",
        pkg.file_name,
        pkg.model_code,
        pkg.model_name,
        pkg.odin_slot,
        pkg.architecture,
        pkg.partitions.len()
    );

    let tmp_dir = std::env::temp_dir().join(format!("wizard-e2e-{}", std::process::id()));
    fs::create_dir_all(&tmp_dir).expect("create temp dir");
    let fw_disk = tmp_dir.join("fw_meta.img");
    build_virtio_metadata_disk(&pkg, &fw_disk).expect("build VirtIO WIZARDFW metadata disk");

    let kernel_path = PathBuf::from("/home/atlas/.cache/wizard-guest/vmlinuz-virt");
    let initrd_path = PathBuf::from("/home/atlas/.cache/wizard-guest/wizard-initramfs.cpio.gz");
    assert!(kernel_path.is_file(), "missing {}", kernel_path.display());
    assert!(initrd_path.is_file(), "missing {}", initrd_path.display());

    let shots_dir = PathBuf::from("/mnt/Files/wizard/shots");
    fs::create_dir_all(&shots_dir).expect("create shots dir");
    let home_ppm = shots_dir.join("e2e_live_home.ppm");
    let odin_ppm = shots_dir.join("e2e_live_odin.ppm");

    let mut cfg = LiveQemuConfig::default_arm64(kernel_path, Some(initrd_path));
    cfg.xres = 480;
    cfg.yres = 800;
    cfg.ram_mb = 512;
    cfg.cpus = 2;
    cfg.kernel_cmdline = "console=ttyAMA0 rdinit=/wizard-init".to_string();
    cfg.virtio_disk_path = Some(fw_disk.clone());

    let vm = LiveQemuVm::start(cfg).expect("start real ARM64 QEMU VM");
    let pid = vm.pid();
    assert!(vm.is_alive(), "QEMU process {pid} must be alive");

    // 1. Wait for desktop running, vda WIZARDFW OK, evdev devices >= 1, and Splash -> Home.
    let boot_deadline = Instant::now() + Duration::from_secs(45);
    let mut ready_desktop = false;
    let mut ready_vda = false;
    let mut ready_home_log = false;
    let mut evdev_count = None;

    while Instant::now() < boot_deadline {
        let lines: Vec<String> = vm.logs().into_iter().map(|l| l.message).collect();
        ready_desktop = lines
            .iter()
            .any(|l| l.contains("[WIZARD-GUEST] desktop running"));
        ready_vda = lines
            .iter()
            .any(|l| l.contains("[WIZARD-GUEST] vda WIZARDFW OK"));
        ready_home_log = lines
            .iter()
            .any(|l| l.contains("[WIZARD-GUEST] screen Splash -> Home"));
        if evdev_count.is_none() {
            evdev_count = parse_evdev_count(&lines);
        }
        if ready_desktop && ready_vda && ready_home_log && evdev_count.is_some() {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }

    let dump_logs = |vm: &LiveQemuVm| {
        eprintln!("=== FULL SERIAL/STDERR LOG ===");
        for l in vm.logs() {
            eprintln!("[{:6}ms {}] {}", l.timestamp_ms, l.source, l.message);
        }
        eprintln!("=== END LOG ===");
    };

    if !(ready_desktop && ready_vda && ready_home_log && evdev_count.unwrap_or(0) >= 1) {
        dump_logs(&vm);
        vm.stop();
        let _ = fs::remove_dir_all(&tmp_dir);
        panic!(
            "Guest boot check failed: desktop={ready_desktop} vda={ready_vda} home={ready_home_log} evdev={evdev_count:?}"
        );
    }
    let evdev_n = evdev_count.unwrap();
    assert!(
        evdev_n >= 1,
        "expected at least 1 evdev device, got {evdev_n}"
    );
    // Verify the guest actually parsed our BL_I9301IXXUANF5 metadata off /dev/vda.
    let boot_lines: Vec<String> = vm.logs().into_iter().map(|l| l.message).collect();
    assert!(
        boot_lines
            .iter()
            .any(|l| l.contains("[WIZARD-GUEST] vda WIZARDFW OK") && l.contains("GT-I9301I")),
        "expected vda WIZARDFW OK with GT-I9301I model in serial log"
    );

    // 2. Wait for real VNC 480x800 Home framebuffer (mostly non-black gradient wallpaper).
    let home_deadline = Instant::now() + Duration::from_secs(15);
    let total_pixels = 480usize * 800usize;
    let mut home_fb: Option<Framebuffer> = None;
    let mut home_frame_count = 0u64;

    while Instant::now() < home_deadline {
        let (frames, fb) = vm.framebuffer();
        if frames > 0 && fb.width == 480 && fb.height == 800 {
            let (non_black, _, _, _) = count_color_buckets(&fb);
            if non_black > total_pixels / 2 {
                home_fb = Some(fb);
                home_frame_count = frames;
                break;
            }
        }
        thread::sleep(Duration::from_millis(80));
    }

    let home_fb = match home_fb {
        Some(fb) => fb,
        None => {
            dump_logs(&vm);
            let (frames, fb) = vm.framebuffer();
            let buckets = count_color_buckets(&fb);
            vm.stop();
            let _ = fs::remove_dir_all(&tmp_dir);
            panic!(
                "Timed out waiting for 480x800 Home framebuffer: frames={frames} dims={}x{} buckets={buckets:?}",
                fb.width, fb.height
            );
        }
    };
    home_fb
        .write_ppm(&home_ppm)
        .expect("write e2e_live_home.ppm");
    let (home_non_black, home_red, home_teal, home_black) = count_color_buckets(&home_fb);
    println!(
        "Home VNC frame #{home_frame_count}: {}x{} non_black={home_non_black} red={home_red} teal={home_teal} black={home_black} -> {}",
        home_fb.width,
        home_fb.height,
        home_ppm.display()
    );

    // 3. Send a REAL VNC touch click onto the "Odin Mode" icon tile center.
    // On 480x800 (see crates/wizard-guest/src/ui.rs):
    //   col=1, row=0 -> cell_x=240, cell_y=244, col_w=219, row_h=217 -> center=(350, 352)
    let nx = 350.0 / 480.0;
    let ny = 352.0 / 800.0;
    println!("Sending real VNC touch click to Odin Mode tile at normalized ({nx:.4}, {ny:.4})");
    vm.send_touch_normalized(nx, ny, false)
        .expect("send VNC hover move");
    thread::sleep(Duration::from_millis(120));
    vm.send_touch_normalized(nx, ny, true)
        .expect("send VNC touch down");
    thread::sleep(Duration::from_millis(150));
    vm.send_touch_normalized(nx, ny, false)
        .expect("send VNC touch up");

    // 4. Wait for guest serial log confirming screen change to OdinMode.
    let odin_log_deadline = Instant::now() + Duration::from_secs(15);
    let mut switched_to_odin = false;
    while Instant::now() < odin_log_deadline {
        let lines: Vec<String> = vm.logs().into_iter().map(|l| l.message).collect();
        if lines
            .iter()
            .any(|l| l.contains("[WIZARD-GUEST] screen") && l.contains("-> OdinMode"))
        {
            switched_to_odin = true;
            break;
        }
        thread::sleep(Duration::from_millis(80));
    }

    if !switched_to_odin {
        dump_logs(&vm);
        vm.stop();
        let _ = fs::remove_dir_all(&tmp_dir);
        panic!("Guest did not report transition to OdinMode after real VNC touch click");
    }

    // 5. Capture live VNC Odin framebuffer and verify pixels genuinely changed and match palette.
    let odin_fb_deadline = Instant::now() + Duration::from_secs(10);
    let mut odin_fb_out: Option<Framebuffer> = None;
    let mut odin_frame_count = 0u64;

    while Instant::now() < odin_fb_deadline {
        let (frames, fb) = vm.framebuffer();
        if frames > home_frame_count && fb.width == 480 && fb.height == 800 {
            let changed = changed_pixel_count(&home_fb, &fb);
            let (_, red, teal, black) = count_color_buckets(&fb);
            if changed > total_pixels / 4 && red > 100 && teal > 1000 && black > total_pixels / 3 {
                odin_fb_out = Some(fb);
                odin_frame_count = frames;
                break;
            }
        }
        thread::sleep(Duration::from_millis(80));
    }

    let odin_fb = match odin_fb_out {
        Some(fb) => fb,
        None => {
            dump_logs(&vm);
            let (frames, fb) = vm.framebuffer();
            let changed = changed_pixel_count(&home_fb, &fb);
            let buckets = count_color_buckets(&fb);
            let _ = fb.write_ppm(&odin_ppm);
            vm.stop();
            let _ = fs::remove_dir_all(&tmp_dir);
            panic!(
                "Timed out waiting for Odin Mode VNC frame: frames={frames} changed={changed} buckets={buckets:?}"
            );
        }
    };

    odin_fb
        .write_ppm(&odin_ppm)
        .expect("write e2e_live_odin.ppm");

    let changed = changed_pixel_count(&home_fb, &odin_fb);
    let (odin_non_black, odin_red, odin_teal, odin_black) = count_color_buckets(&odin_fb);
    println!(
        "Odin VNC frame #{odin_frame_count}: {}x{} changed={changed}/{} non_black={odin_non_black} red={odin_red} teal={odin_teal} black={odin_black} -> {}",
        odin_fb.width,
        odin_fb.height,
        total_pixels,
        odin_ppm.display()
    );

    assert_eq!(odin_fb.width, 480);
    assert_eq!(odin_fb.height, 800);
    assert!(
        changed > total_pixels / 4,
        "expected substantial pixel change between Home and Odin, got {changed}/{total_pixels}"
    );
    assert!(odin_red > 100, "expected red ODIN MODE pixels, got {odin_red}");
    assert!(
        odin_teal > 1000,
        "expected teal Android robot pixels, got {odin_teal}"
    );
    assert!(
        odin_black > total_pixels / 3,
        "expected black Odin background pixels, got {odin_black}"
    );

    println!("=== FULL SERIAL/STDERR LOG ===");
    for l in vm.logs() {
        println!("[{:6}ms {}] {}", l.timestamp_ms, l.source, l.message);
    }
    println!("=== END LOG ===");

    vm.stop();
    assert!(!vm.is_alive(), "QEMU process {pid} must exit after stop()");
    let _ = fs::remove_dir_all(&tmp_dir);
}
