//! wizard-guest-ui: static ARM64 Linux framebuffer TouchWiz/Odin desktop for QEMU.

mod canvas;
mod fb;
mod input;
mod sysinfo;
mod ui;

use canvas::Canvas;
use fb::FramebufferDevice;
use input::InputManager;
use std::io::{self, Write};
use std::thread;
use std::time::{Duration, Instant};
use sysinfo::{FirmwareDiskInfo, KernelStats};
use ui::GuestUi;

fn main() {
    let fb_path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "/dev/fb0".to_string());

    let mut fb = match FramebufferDevice::open(&fb_path) {
        Ok(dev) => dev,
        Err(err) => {
            eprintln!("[WIZARD-GUEST] ERROR failed to open {fb_path}: {err}");
            std::process::exit(1);
        }
    };

    println!(
        "[WIZARD-GUEST] fb0 ready {}x{} {}bpp ({}, {})",
        fb.width,
        fb.height,
        fb.bpp,
        fb.id,
        fb.format_desc()
    );
    let _ = io::stdout().flush();

    let fw = FirmwareDiskInfo::load();
    println!("[WIZARD-GUEST] {}", fw.summary_line());

    let mut stats = KernelStats::sample();
    println!(
        "[WIZARD-GUEST] kernel={} arch={} cores={} mem={}MB",
        stats.version_short,
        stats.cpu_arch,
        stats.cpu_cores,
        stats.mem_total_mb()
    );

    let mut input = InputManager::new(fb.width, fb.height);
    println!(
        "[WIZARD-GUEST] evdev devices: {}",
        input.device_count()
    );
    for dev in input.device_summaries() {
        println!("[WIZARD-GUEST] input {dev}");
    }

    let mut canvas = Canvas::new(fb.width, fb.height);
    let mut ui = GuestUi::new();
    let mut last_stats_at = Instant::now();
    let mut last_rescan_at = Instant::now();
    let mut dirty = true;

    // Initial splash frame
    ui.render(&mut canvas, &fw, &stats, &input, Instant::now());
    fb.present_rgba(&canvas.pixels);

    println!("[WIZARD-GUEST] desktop running");
    let _ = io::stdout().flush();

    loop {
        let now = Instant::now();

        if now.duration_since(last_rescan_at) >= Duration::from_secs(2) {
            let prev = input.device_count();
            input.rescan();
            if input.device_count() != prev {
                println!("[WIZARD-GUEST] evdev devices updated: {}", input.device_count());
                let _ = io::stdout().flush();
                dirty = true;
            }
            last_rescan_at = now;
        }

        if now.duration_since(last_stats_at) >= Duration::from_secs(1) {
            stats = KernelStats::sample();
            last_stats_at = now;
            dirty = true;
        }

        for ev in input.poll() {
            if ui.handle_event(ev, now) {
                dirty = true;
            }
        }

        if ui.tick(now) {
            dirty = true;
        }

        if let Some(tr) = ui.last_transition.take() {
            println!("[WIZARD-GUEST] screen {tr}");
            let _ = io::stdout().flush();
        }

        if dirty {
            ui.render(&mut canvas, &fw, &stats, &input, now);
            fb.present_rgba(&canvas.pixels);
            dirty = false;
        }

        thread::sleep(Duration::from_millis(33));
    }
}
