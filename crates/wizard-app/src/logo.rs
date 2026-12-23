use rune::{Color, El, LineCap, Path, Shape, canvas};

use crate::theme::{SAMSUNG_BLUE, SAMSUNG_CYAN};

/// Renders the WIZard logo natively on the GPU via Rune vector paths:
/// Wizard Hat cone + tilted Samsung Galaxy oval brim + TouchWiz water-droplet tip.
pub fn wizard_logo(size: f32) -> El {
    let brim = tilted_ellipse_path(128.0, 176.0, 96.0, 30.0, -10.0_f32.to_radians(), 64);
    let ripple = "M 62 204 C 98 220 158 214 198 194";
    let hat_cone = "M 76 164 C 88 122 106 76 122 38 C 126 30 136 30 142 40 C 154 62 162 56 176 48 C 166 78 166 122 180 156";
    let hat_band = "M 84 146 C 114 156 146 152 174 139";
    let droplet = "M 186 24 C 186 24 202 44 202 54 C 202 63 195 70 186 70 C 177 70 170 63 170 54 C 170 44 186 24 186 24 Z";
    let sparkle = tilted_ellipse_path(126.0, 108.0, 7.5, 7.5, 0.0, 24);

    let ripple_color = Color { a: 0.50, ..SAMSUNG_CYAN };
    let shape = Shape::new()
        .stroke_path(&brim, 8.5, LineCap::Round, SAMSUNG_BLUE)
        .stroke_svg(ripple, 6.5, LineCap::Round, ripple_color)
        .stroke_svg(hat_cone, 8.5, LineCap::Round, SAMSUNG_BLUE)
        .stroke_svg(hat_band, 7.5, LineCap::Round, SAMSUNG_CYAN)
        .fill_svg(droplet, SAMSUNG_CYAN)
        .fill_path(&sparkle, SAMSUNG_CYAN)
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
