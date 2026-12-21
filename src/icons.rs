//! Analytical anti-aliased vector icons matching Material Symbols Rounded used in Caelestia.

use crate::renderer::{draw_sdf_rect, Canvas};
use crate::theme::Rgba;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Icon {
    Dashboard,
    QueueMusic,
    Speed,
    Tune,
    Person,
    Uptime,
    Window,
    ChevronLeft,
    ChevronRight,
    Cpu,
    Memory,
    Storage,
    Play,
    Pause,
    SkipPrev,
    SkipNext,
    MusicNote,
    Wifi,
    Bluetooth,
    Mic,
    MicOff,
    Dnd,
    Gamepad,
    Coffee,
    ScreenRecord,
    VolumeUp,
    Brightness,
    Thermometer,
    SwapVert,
    Download,
    Upload,
    Battery,
    Settings,
    Folder,
    File,
    Copy,
    Trash,
    Timer,
    Camera,
    Pipette,
    Expand,
    Plus,
    Stop,
    Grid,
    Close,
}

#[allow(clippy::too_many_arguments)]
pub fn draw_icon(
    canvas: &mut Canvas<'_>,
    icon: Icon,
    cx: f32,
    cy: f32,
    size: f32,
    color: Rgba,
    opacity: f32,
    filled: bool,
) {
    let s = size;
    let half = s * 0.5;
    let stroke = (s * 0.11).max(1.5);
    let transparent = Rgba::new(0.0, 0.0, 0.0, 0.0);

    match icon {
        Icon::Dashboard => {
            // 4-tile Material dashboard grid
            let g = s * 0.09;
            let w = (s - g) * 0.5;
            let h_tall = s * 0.56;
            let h_short = s - h_tall - g;
            let x0 = cx - half;
            let y0 = cy - half;
            let bw = if filled { 0.0 } else { stroke };
            let fill = if filled { color } else { transparent };
            draw_sdf_rect(canvas, x0, y0, w, h_tall, [2.5; 4], fill, color, bw, opacity);
            draw_sdf_rect(canvas, x0 + w + g, y0, w, h_short, [2.5; 4], fill, color, bw, opacity);
            draw_sdf_rect(canvas, x0, y0 + h_tall + g, w, h_short, [2.5; 4], fill, color, bw, opacity);
            draw_sdf_rect(canvas, x0 + w + g, y0 + h_short + g, w, h_tall, [2.5; 4], fill, color, bw, opacity);
        }
        Icon::QueueMusic | Icon::MusicNote => {
            // Two beamed eighth notes
            let note_r = s * 0.16;
            canvas.draw_circle(cx - s * 0.18, cy + s * 0.22, note_r, color, opacity);
            canvas.draw_circle(cx + s * 0.18, cy + s * 0.15, note_r, color, opacity);
            draw_sdf_rect(canvas, cx - s * 0.07, cy - s * 0.26, stroke, s * 0.48, [1.0; 4], color, transparent, 0.0, opacity);
            draw_sdf_rect(canvas, cx + s * 0.29, cy - s * 0.32, stroke, s * 0.48, [1.0; 4], color, transparent, 0.0, opacity);
            draw_sdf_rect(canvas, cx - s * 0.07, cy - s * 0.32, s * 0.40, stroke * 1.3, [1.5; 4], color, transparent, 0.0, opacity);
        }
        Icon::Speed => {
            // Speedometer arc + needle
            canvas.draw_arc_ring(cx, cy + s * 0.08, s * 0.40, stroke, -210.0, 30.0, color, opacity);
            canvas.draw_line(cx, cy + s * 0.08, cx + s * 0.22, cy - s * 0.16, stroke, color, opacity);
            canvas.draw_circle(cx, cy + s * 0.08, stroke * 1.1, color, opacity);
        }
        Icon::Tune => {
            // 3 horizontal sliders with knobs
            for (idx, knob_t) in [0.28_f32, 0.72, 0.42].iter().enumerate() {
                let y = cy - s * 0.28 + idx as f32 * (s * 0.28);
                draw_sdf_rect(canvas, cx - half * 0.85, y - stroke * 0.5, s * 0.85, stroke, [stroke * 0.5; 4], color, transparent, 0.0, opacity);
                let kx = cx - half * 0.85 + s * 0.85 * knob_t;
                canvas.draw_circle(kx, y, stroke * 1.45, color, opacity);
            }
        }
        Icon::Person => {
            canvas.draw_circle(cx, cy - s * 0.16, s * 0.18, color, opacity);
            draw_sdf_rect(
                canvas,
                cx - s * 0.32,
                cy + s * 0.08,
                s * 0.64,
                s * 0.28,
                [s * 0.16, s * 0.16, 3.0, 3.0],
                color,
                transparent,
                0.0,
                opacity,
            );
        }
        Icon::Uptime => {
            canvas.draw_circle_ring(cx, cy, s * 0.38, stroke, color, opacity);
            canvas.draw_line(cx, cy, cx, cy - s * 0.20, stroke, color, opacity);
            canvas.draw_line(cx, cy, cx + s * 0.16, cy + s * 0.08, stroke, color, opacity);
        }
        Icon::Window => {
            draw_sdf_rect(canvas, cx - s * 0.38, cy - s * 0.30, s * 0.76, s * 0.60, [3.0; 4], transparent, color, stroke, opacity);
            draw_sdf_rect(canvas, cx - s * 0.38, cy - s * 0.14, s * 0.76, stroke, [0.0; 4], color, transparent, 0.0, opacity);
        }
        Icon::ChevronLeft => {
            canvas.draw_line(cx + s * 0.12, cy - s * 0.24, cx - s * 0.12, cy, stroke * 1.15, color, opacity);
            canvas.draw_line(cx - s * 0.12, cy, cx + s * 0.12, cy + s * 0.24, stroke * 1.15, color, opacity);
        }
        Icon::ChevronRight => {
            canvas.draw_line(cx - s * 0.12, cy - s * 0.24, cx + s * 0.12, cy, stroke * 1.15, color, opacity);
            canvas.draw_line(cx + s * 0.12, cy, cx - s * 0.12, cy + s * 0.24, stroke * 1.15, color, opacity);
        }
        Icon::Cpu => {
            draw_sdf_rect(canvas, cx - s * 0.26, cy - s * 0.26, s * 0.52, s * 0.52, [3.0; 4], transparent, color, stroke, opacity);
            draw_sdf_rect(canvas, cx - s * 0.11, cy - s * 0.11, s * 0.22, s * 0.22, [1.5; 4], color, transparent, 0.0, opacity);
            for off in [-s * 0.14, s * 0.14] {
                draw_sdf_rect(canvas, cx + off - stroke * 0.5, cy - s * 0.40, stroke, s * 0.12, [0.5; 4], color, transparent, 0.0, opacity);
                draw_sdf_rect(canvas, cx + off - stroke * 0.5, cy + s * 0.28, stroke, s * 0.12, [0.5; 4], color, transparent, 0.0, opacity);
                draw_sdf_rect(canvas, cx - s * 0.40, cy + off - stroke * 0.5, s * 0.12, stroke, [0.5; 4], color, transparent, 0.0, opacity);
                draw_sdf_rect(canvas, cx + s * 0.28, cy + off - stroke * 0.5, s * 0.12, stroke, [0.5; 4], color, transparent, 0.0, opacity);
            }
        }
        Icon::Memory => {
            draw_sdf_rect(canvas, cx - s * 0.36, cy - s * 0.22, s * 0.72, s * 0.44, [3.0; 4], transparent, color, stroke, opacity);
            draw_sdf_rect(canvas, cx - s * 0.20, cy - s * 0.08, s * 0.14, s * 0.16, [1.0; 4], color, transparent, 0.0, opacity);
            draw_sdf_rect(canvas, cx + s * 0.06, cy - s * 0.08, s * 0.14, s * 0.16, [1.0; 4], color, transparent, 0.0, opacity);
        }
        Icon::Storage => {
            draw_sdf_rect(canvas, cx - s * 0.34, cy - s * 0.28, s * 0.68, s * 0.24, [3.0; 4], transparent, color, stroke, opacity);
            draw_sdf_rect(canvas, cx - s * 0.34, cy + s * 0.04, s * 0.68, s * 0.24, [3.0; 4], transparent, color, stroke, opacity);
            canvas.draw_circle(cx + s * 0.18, cy - s * 0.16, stroke * 0.85, color, opacity);
            canvas.draw_circle(cx + s * 0.18, cy + s * 0.16, stroke * 0.85, color, opacity);
        }
        Icon::Play => {
            canvas.draw_triangle(
                (cx - s * 0.18, cy - s * 0.28),
                (cx - s * 0.18, cy + s * 0.28),
                (cx + s * 0.28, cy),
                color,
                opacity,
            );
        }
        Icon::Pause => {
            let bw = (s * 0.15).max(2.5);
            let bh = s * 0.54;
            draw_sdf_rect(canvas, cx - s * 0.22, cy - bh * 0.5, bw, bh, [1.5; 4], color, transparent, 0.0, opacity);
            draw_sdf_rect(canvas, cx + s * 0.07, cy - bh * 0.5, bw, bh, [1.5; 4], color, transparent, 0.0, opacity);
        }
        Icon::SkipPrev => {
            draw_sdf_rect(canvas, cx - s * 0.26, cy - s * 0.24, stroke * 1.2, s * 0.48, [1.0; 4], color, transparent, 0.0, opacity);
            canvas.draw_triangle(
                (cx + s * 0.24, cy - s * 0.24),
                (cx + s * 0.24, cy + s * 0.24),
                (cx - s * 0.12, cy),
                color,
                opacity,
            );
        }
        Icon::SkipNext => {
            draw_sdf_rect(canvas, cx + s * 0.16, cy - s * 0.24, stroke * 1.2, s * 0.48, [1.0; 4], color, transparent, 0.0, opacity);
            canvas.draw_triangle(
                (cx - s * 0.24, cy - s * 0.24),
                (cx - s * 0.24, cy + s * 0.24),
                (cx + s * 0.12, cy),
                color,
                opacity,
            );
        }
        Icon::Wifi => {
            canvas.draw_arc_ring(cx, cy + s * 0.22, s * 0.46, stroke, -135.0, -45.0, color, opacity);
            canvas.draw_arc_ring(cx, cy + s * 0.22, s * 0.28, stroke, -135.0, -45.0, color, opacity);
            canvas.draw_circle(cx, cy + s * 0.22, stroke * 1.15, color, opacity);
        }
        Icon::Bluetooth => {
            canvas.draw_line(cx, cy - s * 0.34, cx, cy + s * 0.34, stroke, color, opacity);
            canvas.draw_line(cx, cy - s * 0.34, cx + s * 0.22, cy - s * 0.14, stroke, color, opacity);
            canvas.draw_line(cx + s * 0.22, cy - s * 0.14, cx - s * 0.20, cy + s * 0.18, stroke, color, opacity);
            canvas.draw_line(cx - s * 0.20, cy - s * 0.18, cx + s * 0.22, cy + s * 0.14, stroke, color, opacity);
            canvas.draw_line(cx + s * 0.22, cy + s * 0.14, cx, cy + s * 0.34, stroke, color, opacity);
        }
        Icon::Mic | Icon::MicOff => {
            draw_sdf_rect(canvas, cx - s * 0.12, cy - s * 0.32, s * 0.24, s * 0.38, [s * 0.12; 4], color, transparent, 0.0, opacity);
            canvas.draw_arc_ring(cx, cy - s * 0.06, s * 0.24, stroke, 0.0, 180.0, color, opacity);
            draw_sdf_rect(canvas, cx - stroke * 0.5, cy + s * 0.18, stroke, s * 0.16, [0.5; 4], color, transparent, 0.0, opacity);
            if icon == Icon::MicOff {
                canvas.draw_line(cx - s * 0.30, cy - s * 0.30, cx + s * 0.30, cy + s * 0.30, stroke * 1.1, color, opacity);
            }
        }
        Icon::Dnd => {
            canvas.draw_circle_ring(cx, cy, s * 0.36, stroke, color, opacity);
            draw_sdf_rect(canvas, cx - s * 0.18, cy - stroke * 0.5, s * 0.36, stroke, [1.0; 4], color, transparent, 0.0, opacity);
        }
        Icon::Gamepad => {
            draw_sdf_rect(canvas, cx - s * 0.38, cy - s * 0.20, s * 0.76, s * 0.42, [s * 0.18; 4], transparent, color, stroke, opacity);
            draw_sdf_rect(canvas, cx - s * 0.22, cy - stroke * 0.45, s * 0.16, stroke * 0.9, [0.5; 4], color, transparent, 0.0, opacity);
            draw_sdf_rect(canvas, cx - s * 0.14 - stroke * 0.45, cy - s * 0.08, stroke * 0.9, s * 0.16, [0.5; 4], color, transparent, 0.0, opacity);
            canvas.draw_circle(cx + s * 0.18, cy - s * 0.04, stroke * 0.85, color, opacity);
            canvas.draw_circle(cx + s * 0.12, cy + s * 0.06, stroke * 0.85, color, opacity);
        }
        Icon::Coffee => {
            draw_sdf_rect(canvas, cx - s * 0.28, cy - s * 0.16, s * 0.46, s * 0.42, [2.0, 2.0, 8.0, 8.0], transparent, color, stroke, opacity);
            canvas.draw_arc_ring(cx + s * 0.18, cy + s * 0.02, s * 0.13, stroke, -90.0, 90.0, color, opacity);
            draw_sdf_rect(canvas, cx - s * 0.34, cy + s * 0.30, s * 0.62, stroke, [1.0; 4], color, transparent, 0.0, opacity);
        }
        Icon::ScreenRecord => {
            canvas.draw_circle_ring(cx, cy, s * 0.36, stroke, color, opacity);
            canvas.draw_circle(cx, cy, s * 0.18, color, opacity);
        }
        Icon::Thermometer => {
            draw_sdf_rect(canvas, cx - s * 0.09, cy - s * 0.36, s * 0.18, s * 0.50, [s * 0.09; 4], transparent, color, stroke, opacity);
            canvas.draw_circle(cx, cy + s * 0.22, s * 0.17, color, opacity);
            draw_sdf_rect(canvas, cx - stroke * 0.45, cy - s * 0.16, stroke * 0.9, s * 0.34, [1.0; 4], color, transparent, 0.0, opacity);
        }
        Icon::SwapVert => {
            canvas.draw_line(cx - s * 0.16, cy - s * 0.28, cx - s * 0.16, cy + s * 0.22, stroke, color, opacity);
            canvas.draw_line(cx - s * 0.28, cy - s * 0.14, cx - s * 0.16, cy - s * 0.28, stroke, color, opacity);
            canvas.draw_line(cx - s * 0.04, cy - s * 0.14, cx - s * 0.16, cy - s * 0.28, stroke, color, opacity);
            canvas.draw_line(cx + s * 0.16, cy - s * 0.22, cx + s * 0.16, cy + s * 0.28, stroke, color, opacity);
            canvas.draw_line(cx + s * 0.04, cy + s * 0.14, cx + s * 0.16, cy + s * 0.28, stroke, color, opacity);
            canvas.draw_line(cx + s * 0.28, cy + s * 0.14, cx + s * 0.16, cy + s * 0.28, stroke, color, opacity);
        }
        Icon::Download => {
            canvas.draw_line(cx, cy - s * 0.30, cx, cy + s * 0.16, stroke, color, opacity);
            canvas.draw_line(cx - s * 0.18, cy, cx, cy + s * 0.18, stroke, color, opacity);
            canvas.draw_line(cx + s * 0.18, cy, cx, cy + s * 0.18, stroke, color, opacity);
            draw_sdf_rect(canvas, cx - s * 0.28, cy + s * 0.26, s * 0.56, stroke, [1.0; 4], color, transparent, 0.0, opacity);
        }
        Icon::Upload => {
            canvas.draw_line(cx, cy + s * 0.18, cx, cy - s * 0.28, stroke, color, opacity);
            canvas.draw_line(cx - s * 0.18, cy - s * 0.10, cx, cy - s * 0.28, stroke, color, opacity);
            canvas.draw_line(cx + s * 0.18, cy - s * 0.10, cx, cy - s * 0.28, stroke, color, opacity);
            draw_sdf_rect(canvas, cx - s * 0.28, cy + s * 0.26, s * 0.56, stroke, [1.0; 4], color, transparent, 0.0, opacity);
        }
        Icon::Battery => {
            draw_sdf_rect(canvas, cx - s * 0.12, cy - s * 0.38, s * 0.24, s * 0.09, [1.5; 4], color, transparent, 0.0, opacity);
            draw_sdf_rect(canvas, cx - s * 0.24, cy - s * 0.29, s * 0.48, s * 0.66, [3.0; 4], transparent, color, stroke, opacity);
            draw_sdf_rect(canvas, cx - s * 0.14, cy - s * 0.10, s * 0.28, s * 0.38, [1.5; 4], color, transparent, 0.0, opacity);
        }
        Icon::Settings => {
            canvas.draw_circle_ring(cx, cy, s * 0.23, stroke * 1.1, color, opacity);
            for k in 0..6 {
                let ang = (k as f32) * std::f32::consts::TAU / 6.0;
                let (sn, cs) = ang.sin_cos();
                canvas.draw_line(
                    cx + cs * s * 0.29,
                    cy + sn * s * 0.29,
                    cx + cs * s * 0.40,
                    cy + sn * s * 0.40,
                    stroke * 1.25,
                    color,
                    opacity,
                );
            }
        }
        Icon::Folder => {
            draw_sdf_rect(canvas, cx - s * 0.38, cy - s * 0.28, s * 0.34, s * 0.16, [2.0; 4], color, transparent, 0.0, opacity);
            draw_sdf_rect(canvas, cx - s * 0.38, cy - s * 0.18, s * 0.76, s * 0.48, [3.0; 4], if filled { color } else { transparent }, color, if filled { 0.0 } else { stroke }, opacity);
        }
        Icon::File => {
            draw_sdf_rect(canvas, cx - s * 0.28, cy - s * 0.36, s * 0.56, s * 0.72, [3.0; 4], transparent, color, stroke, opacity);
            draw_sdf_rect(canvas, cx - s * 0.14, cy - s * 0.08, s * 0.28, stroke * 0.85, [1.0; 4], color, transparent, 0.0, opacity);
            draw_sdf_rect(canvas, cx - s * 0.14, cy + s * 0.10, s * 0.22, stroke * 0.85, [1.0; 4], color, transparent, 0.0, opacity);
        }
        Icon::Copy => {
            draw_sdf_rect(canvas, cx - s * 0.30, cy - s * 0.32, s * 0.44, s * 0.50, [2.5; 4], transparent, color, stroke, opacity);
            draw_sdf_rect(canvas, cx - s * 0.12, cy - s * 0.14, s * 0.44, s * 0.50, [2.5; 4], transparent, color, stroke, opacity);
        }
        Icon::Trash => {
            draw_sdf_rect(canvas, cx - s * 0.32, cy - s * 0.24, s * 0.64, stroke, [1.0; 4], color, transparent, 0.0, opacity);
            draw_sdf_rect(canvas, cx - s * 0.14, cy - s * 0.34, s * 0.28, stroke, [1.0; 4], color, transparent, 0.0, opacity);
            draw_sdf_rect(canvas, cx - s * 0.24, cy - s * 0.16, s * 0.48, s * 0.50, [2.5; 4], transparent, color, stroke, opacity);
        }
        Icon::Timer => {
            draw_sdf_rect(canvas, cx - s * 0.14, cy - s * 0.42, s * 0.28, stroke, [1.0; 4], color, transparent, 0.0, opacity);
            canvas.draw_circle_ring(cx, cy + s * 0.05, s * 0.34, stroke, color, opacity);
            canvas.draw_line(cx, cy + s * 0.05, cx + s * 0.14, cy - s * 0.10, stroke, color, opacity);
        }
        Icon::Camera => {
            draw_sdf_rect(canvas, cx - s * 0.38, cy - s * 0.22, s * 0.76, s * 0.50, [4.0; 4], transparent, color, stroke, opacity);
            draw_sdf_rect(canvas, cx - s * 0.16, cy - s * 0.32, s * 0.32, s * 0.12, [2.0; 4], color, transparent, 0.0, opacity);
            canvas.draw_circle_ring(cx, cy + s * 0.03, s * 0.14, stroke, color, opacity);
        }
        Icon::Pipette => {
            canvas.draw_line(cx - s * 0.28, cy + s * 0.28, cx + s * 0.24, cy - s * 0.24, stroke * 1.4, color, opacity);
            canvas.draw_circle(cx + s * 0.24, cy - s * 0.24, stroke * 1.3, color, opacity);
            canvas.draw_line(cx - s * 0.04, cy - s * 0.14, cx + s * 0.14, cy + s * 0.04, stroke, color, opacity);
        }
        Icon::Expand => {
            canvas.draw_line(cx - s * 0.28, cy - s * 0.28, cx + s * 0.28, cy + s * 0.28, stroke, color, opacity);
            canvas.draw_line(cx - s * 0.28, cy - s * 0.28, cx - s * 0.04, cy - s * 0.28, stroke, color, opacity);
            canvas.draw_line(cx - s * 0.28, cy - s * 0.28, cx - s * 0.28, cy - s * 0.04, stroke, color, opacity);
            canvas.draw_line(cx + s * 0.28, cy + s * 0.28, cx + s * 0.04, cy + s * 0.28, stroke, color, opacity);
            canvas.draw_line(cx + s * 0.28, cy + s * 0.28, cx + s * 0.28, cy + s * 0.04, stroke, color, opacity);
        }
        Icon::Grid => {
            let g = s * 0.26;
            let o = s * 0.18;
            for (dx, dy) in [(-o, -o), (o, -o), (-o, o), (o, o)] {
                draw_sdf_rect(canvas, cx + dx - g * 0.5, cy + dy - g * 0.5, g, g, [2.0; 4], if filled { color } else { transparent }, color, if filled { 0.0 } else { stroke }, opacity);
            }
        }
        Icon::Close => {
            canvas.draw_line(cx - s * 0.26, cy - s * 0.26, cx + s * 0.26, cy + s * 0.26, stroke, color, opacity);
            canvas.draw_line(cx + s * 0.26, cy - s * 0.26, cx - s * 0.26, cy + s * 0.26, stroke, color, opacity);
        }
        Icon::Stop => {
            let sz = s * 0.52;
            draw_sdf_rect(canvas, cx - sz * 0.5, cy - sz * 0.5, sz, sz, [3.0; 4], color, transparent, 0.0, opacity);
        }
        Icon::Plus => {
            draw_sdf_rect(canvas, cx - s * 0.28, cy - stroke * 0.5, s * 0.56, stroke, [1.0; 4], color, transparent, 0.0, opacity);
            draw_sdf_rect(canvas, cx - stroke * 0.5, cy - s * 0.28, stroke, s * 0.56, [1.0; 4], color, transparent, 0.0, opacity);
        }
        Icon::VolumeUp => {
            draw_sdf_rect(canvas, cx - s * 0.32, cy - s * 0.12, s * 0.16, s * 0.24, [1.5; 4], color, transparent, 0.0, opacity);
            canvas.draw_triangle(
                (cx - s * 0.18, cy - s * 0.12),
                (cx - s * 0.18, cy + s * 0.12),
                (cx + s * 0.04, cy - s * 0.26),
                color,
                opacity,
            );
            canvas.draw_triangle(
                (cx - s * 0.18, cy + s * 0.12),
                (cx + s * 0.04, cy - s * 0.26),
                (cx + s * 0.04, cy + s * 0.26),
                color,
                opacity,
            );
            canvas.draw_arc_ring(cx + s * 0.06, cy, s * 0.22, stroke, -45.0, 45.0, color, opacity);
        }
        Icon::Brightness => {
            canvas.draw_circle(cx, cy, s * 0.18, color, opacity);
            for k in 0..8 {
                let ang = (k as f32) * std::f32::consts::FRAC_PI_4;
                let (sn, cs) = ang.sin_cos();
                canvas.draw_line(
                    cx + cs * s * 0.26,
                    cy + sn * s * 0.26,
                    cx + cs * s * 0.37,
                    cy + sn * s * 0.37,
                    stroke,
                    color,
                    opacity,
                );
            }
        }
    }
}
