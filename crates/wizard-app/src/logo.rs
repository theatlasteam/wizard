use rune::{El, LineCap, Path, Shape, canvas};

use crate::theme::{SAMSUNG_ACCENT, SAMSUNG_ACCENT_FILL};

/// Renders the WIZard logo natively on the GPU via Rune vector paths:
/// Clean single-peak Wizard Hat cone + tilted Samsung Galaxy oval brim + floating TouchWiz water droplet.
/// Note: `rune-shape`'s `view_box` keeps stroke widths in **points**, so widths are scaled by `size / 256.0`.
pub fn wizard_logo(size: f32) -> El {
    let brim = tilted_ellipse_path(128.0, 184.0, 92.0, 27.0, -10.0_f32.to_radians(), 64);
    let hat_cone = "M 74 170 C 86 122 108 74 136 40 C 154 78 168 118 182 160";
    let hat_band = "M 88 134 C 114 142 142 138 168 127";
    let droplet = "M 188 22 C 188 22 206 44 206 54 C 206 64 198 72 188 72 C 178 72 170 64 170 54 C 170 44 188 22 188 22 Z";

    let scale = size / 256.0;
    let main_stroke = (13.5 * scale).max(1.25);
    let band_stroke = (10.5 * scale).max(1.0);

    let shape = Shape::new()
        .stroke_path(&brim, main_stroke, LineCap::Round, SAMSUNG_ACCENT)
        .stroke_svg(hat_cone, main_stroke, LineCap::Round, SAMSUNG_ACCENT)
        .stroke_svg(hat_band, band_stroke, LineCap::Round, SAMSUNG_ACCENT_FILL)
        .fill_svg(droplet, SAMSUNG_ACCENT)
        .view_box(256.0, 256.0);

    canvas(shape).size(size, size)
}

fn tilted_ellipse_path(cx: f32, cy: f32, rx: f32, ry: f32, angle: f32, steps: usize) -> Path {
    let (sin_a, cos_a) = angle.sin_cos();
    let mut path = Path::new();
    for i in 0..steps {
        let t = (i as f32 / steps as f32) * std::f32::consts::TAU;
        let lx = rx * t.cos();
        let ly = ry * t.sin();
        let x = cx + lx * cos_a - ly * sin_a;
        let y = cy + lx * sin_a + ly * cos_a;
        path = if i == 0 {
            path.move_to([x, y])
        } else {
            path.line_to([x, y])
        };
    }
    path.close()
}
