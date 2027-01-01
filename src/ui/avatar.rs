//! Deterministic dual-tone 5×5 symmetric pixel emblems for Blackboard speakers
//! and Blackboard-enabled workspace terminals.
//!
//! Rendered natively via Rune `canvas_vector` (zero external image assets, crisp at any DPI).

use rune::{Color, El, VectorScene, VectorShape, canvas_vector, row};

use super::Ui;

/// Crafted connected 5×5 symmetric pixel motifs (`0` = empty, `1` = base tone, `2` = highlight).
const AGENT_MOTIFS: [[&str; 5]; 8] = [
    // 0: Visor Bot (build)
    ["01110", "12121", "11111", "01010", "11011"],
    // 1: Faceted Crystal (qa)
    ["00100", "01210", "12121", "01210", "00100"],
    // 2: Observer (review)
    ["10001", "11111", "12121", "01110", "00100"],
    // 3: Citadel Crown
    ["10101", "11211", "11111", "01210", "01110"],
    // 4: Core Processor
    ["01010", "11111", "01210", "11111", "01010"],
    // 5: Shield Crest
    ["11111", "12121", "11211", "01110", "00100"],
    // 6: Winged Star
    ["10001", "11011", "01210", "00100", "01010"],
    // 7: Orbit Node
    ["01110", "10201", "12021", "10201", "01110"],
];

const HUMAN_MOTIF: [&str; 5] = ["00200", "02220", "00200", "01110", "11111"];

#[derive(Clone, Copy)]
struct PixelTone {
    base: u32,
    hi: u32,
    bg: u32,
}

const DARK_TONES: [PixelTone; 6] = [
    PixelTone {
        base: 0xb8945e,
        hi: 0xe8cb99,
        bg: 0xd4b27c,
    },
    PixelTone {
        base: 0x5ca882,
        hi: 0x9de0be,
        bg: 0x72c29b,
    },
    PixelTone {
        base: 0x6b96d1,
        hi: 0xb1cff7,
        bg: 0x82aee8,
    },
    PixelTone {
        base: 0xb87d76,
        hi: 0xeab5ae,
        bg: 0xd3958e,
    },
    PixelTone {
        base: 0x61a5aa,
        hi: 0xa3dce0,
        bg: 0x7ec0c4,
    },
    PixelTone {
        base: 0x9485be,
        hi: 0xcbc0eb,
        bg: 0xb3a3d9,
    },
];

const LIGHT_TONES: [PixelTone; 6] = [
    PixelTone {
        base: 0x8c6733,
        hi: 0x5d4117,
        bg: 0xb8945e,
    },
    PixelTone {
        base: 0x2f7d58,
        hi: 0x1b5238,
        bg: 0x5ca882,
    },
    PixelTone {
        base: 0x3b68a6,
        hi: 0x214475,
        bg: 0x6b96d1,
    },
    PixelTone {
        base: 0x98564e,
        hi: 0x69342e,
        bg: 0xb87d76,
    },
    PixelTone {
        base: 0x34787d,
        hi: 0x1e5054,
        bg: 0x61a5aa,
    },
    PixelTone {
        base: 0x665694,
        hi: 0x433569,
        bg: 0x9485be,
    },
];

fn rgb(hex: u32) -> Color {
    Color::srgb(hex)
}

fn fnv1a_32(input: &str) -> u32 {
    let mut h: u32 = 2_166_136_261;
    for b in input.bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(16_777_619);
    }
    h
}

pub(super) fn motif_and_tone_index(handle: &str) -> (Option<usize>, usize) {
    let lower = handle.trim().to_ascii_lowercase();
    if lower == "human" {
        return (None, 0);
    }
    if lower.contains("build") || lower.contains("dev") || lower.contains("fix") {
        return (Some(0), 0);
    }
    if lower.contains("qa") || lower.contains("test") || lower.contains("verify") {
        return (Some(1), 1);
    }
    if lower.contains("review") || lower.contains("audit") || lower.contains("check") {
        return (Some(2), 2);
    }
    let h = fnv1a_32(&lower) as usize;
    (Some(h % AGENT_MOTIFS.len()), (h >> 4) % DARK_TONES.len())
}

fn build_pixel_scene(motif: &[&str; 5], base: Color, hi: Color) -> VectorScene {
    // 5×5 grid on a 21.3×21.3 coordinate space with crisp rounded micro-squares.
    let mut scene = VectorScene::new(21.3, 21.3);
    for (r, row_bits) in motif.iter().enumerate() {
        for (c, ch) in row_bits.bytes().enumerate() {
            if ch == b'0' {
                continue;
            }
            let x = 1.5 + c as f32 * 3.8;
            let y = 1.5 + r as f32 * 3.8;
            let fill = if ch == b'2' { hi } else { base };
            let svg_rect = format!(
                "M {:.2} {:.2} h 1.3 a 0.9 0.9 0 0 1 0.9 0.9 v 1.3 a 0.9 0.9 0 0 1 -0.9 0.9 h -1.3 a 0.9 0.9 0 0 1 -0.9 -0.9 v -1.3 a 0.9 0.9 0 0 1 0.9 -0.9 Z",
                x + 0.9,
                y
            );
            scene = scene.shape(VectorShape::svg(&svg_rect).fill_color(fill));
        }
    }
    scene
}

pub(super) fn pixel_avatar(ui: &Ui, handle: &str, box_size: f32, radius: f32) -> El {
    let (motif_idx, tone_idx) = motif_and_tone_index(handle);
    let (motif, base, hi, bg, border) = match motif_idx {
        None => (
            &HUMAN_MOTIF,
            if ui.dark {
                rgb(0x9da5b8)
            } else {
                rgb(0x525b70)
            },
            ui.foreground,
            ui.foreground.alpha(if ui.dark { 0.075 } else { 0.06 }),
            ui.foreground.alpha(if ui.dark { 0.16 } else { 0.14 }),
        ),
        Some(idx) => {
            let tone = if ui.dark {
                DARK_TONES[tone_idx]
            } else {
                LIGHT_TONES[tone_idx]
            };
            (
                &AGENT_MOTIFS[idx],
                rgb(tone.base),
                rgb(tone.hi),
                rgb(tone.bg).alpha(if ui.dark { 0.10 } else { 0.12 }),
                rgb(tone.bg).alpha(if ui.dark { 0.22 } else { 0.24 }),
            )
        }
    };
    let scene = build_pixel_scene(motif, base, hi);
    let glyph_size = (box_size * 0.64).round();
    row()
        .size(box_size, box_size)
        .shrink_by(0.)
        .center()
        .radius(radius)
        .fill(bg)
        .border(1., border)
        .child(
            canvas_vector(&scene, 0.0)
                .inert()
                .size(glyph_size, glyph_size),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn motifs_are_deterministic_and_symmetric() {
        assert_eq!(motif_and_tone_index("human").0, None);
        assert_eq!(motif_and_tone_index("build01"), (Some(0), 0));
        assert_eq!(motif_and_tone_index("qa01"), (Some(1), 1));
        assert_eq!(motif_and_tone_index("review01"), (Some(2), 2));
        assert_eq!(
            motif_and_tone_index("worker-x"),
            motif_and_tone_index("WORKER-X")
        );
        for motif in AGENT_MOTIFS.iter().chain(std::iter::once(&HUMAN_MOTIF)) {
            for row in motif {
                assert_eq!(row.len(), 5);
                let b = row.as_bytes();
                assert_eq!(b[0], b[4]);
                assert_eq!(b[1], b[3]);
            }
        }
    }
}
