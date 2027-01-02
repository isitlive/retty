//! Keep Rune pixel handles stable across adjacent frames. The cache belongs to
//! the session, not the parser (managed viewports replace their parser).
use crate::graphics::{Bitmap, ImageEncoding, MAX_PIXELS, Picture};
use rune::{El, Pixels, Spring, el};
use std::{cell::RefCell, sync::Arc};

#[derive(Default)]
pub(crate) struct Cache {
    pub remote: Vec<Picture>,
    textures: RefCell<Vec<(Arc<Bitmap>, Option<Pixels>)>>,
}

fn decode_bitmap_pixels(bitmap: &Bitmap) -> Option<Pixels> {
    match bitmap.format {
        ImageEncoding::Rgba => {
            let expected = (bitmap.width as usize)
                .checked_mul(bitmap.height as usize)?
                .checked_mul(4)?;
            if expected == 0 || bitmap.rgba.len() != expected {
                return None;
            }
            Some(Pixels::from_rgba(
                bitmap.width,
                bitmap.height,
                bitmap.rgba.clone(),
            ))
        }
        ImageEncoding::Png | ImageEncoding::Jpeg => {
            let (w, h, rgba) =
                rune::image::decode_embedded_raster_rgba(&bitmap.rgba, 4096, MAX_PIXELS as u64)?;
            if w != bitmap.width || h != bitmap.height {
                return None;
            }
            Some(Pixels::from_rgba(w, h, rgba))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Placement {
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    image_left: f32,
    image_top: f32,
    image_width: f32,
    image_height: f32,
}

/// Clip in display space, not in whole terminal rows. The nested element keeps
/// the original scale while its parent exposes only the viewport intersection.
fn placement(
    picture: &Picture,
    cell: f32,
    line_height: f32,
    viewport: (u16, u16),
    row_shift: u16,
) -> Option<Placement> {
    let (image_width, image_height) = picture.display_size(cell, line_height)?;
    let image_left = f32::from(picture.col) * cell;
    let image_top = (picture.row as f32 - f32::from(row_shift)) * line_height;
    let viewport_width = f32::from(viewport.1) * cell;
    let viewport_height = f32::from(viewport.0) * line_height;
    let left = image_left.max(0.0);
    let top = image_top.max(0.0);
    let right = (image_left + image_width).min(viewport_width);
    let bottom = (image_top + image_height).min(viewport_height);
    let width = right - left;
    let height = bottom - top;
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return None;
    }
    Some(Placement {
        left,
        top,
        width,
        height,
        image_left: image_left - left,
        image_top: image_top - top,
        image_width,
        image_height,
    })
}

impl Cache {
    pub fn draw(
        &self,
        mut body: El,
        items: &[Picture],
        cell: f32,
        line_height: f32,
        viewport: (u16, u16),
        row_shift: u16,
    ) -> El {
        let mut textures = self.textures.borrow_mut();
        textures.retain(|(old, _)| {
            items
                .iter()
                .any(|p| p.bitmap.as_ref().is_some_and(|b| Arc::ptr_eq(b, old)))
        });
        if items.is_empty() {
            return body;
        }
        body = body.clip_rounded(0.);
        for p in items {
            let Some(bitmap) = p.bitmap.as_ref() else {
                continue;
            };
            let Some(rect) = placement(p, cell, line_height, viewport, row_shift) else {
                continue;
            };
            let idx = textures
                .iter()
                .position(|(old, _)| Arc::ptr_eq(bitmap, old))
                .unwrap_or_else(|| {
                    let data = decode_bitmap_pixels(bitmap);
                    textures.push((bitmap.clone(), data));
                    textures.len() - 1
                });
            let Some(pixels) = textures[idx].1.as_ref() else {
                continue;
            };
            body = body.child(
                el().key(format!("terminal-picture-{}", p.serial))
                    .motion(Spring::NONE)
                    .absolute(rect.left, rect.top)
                    .size(rect.width, rect.height)
                    .clip_rounded(0.)
                    .child(
                        el().motion(Spring::NONE)
                            .absolute(rect.image_left, rect.image_top)
                            .size(rect.image_width, rect.image_height)
                            .pixels(pixels),
                    ),
            );
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graphics::PictureLayout;

    fn picture(row: i32, col: u16, layout: PictureLayout) -> Picture {
        Picture {
            serial: 1,
            row,
            col,
            cols: 9,
            rows: 3,
            layout,
            bitmap: Some(Arc::new(Bitmap {
                width: 72,
                height: 48,
                format: ImageEncoding::Rgba,
                rgba: vec![255; 72 * 48 * 4],
            })),
        }
    }

    #[test]
    fn automatic_size_tracks_real_cell_metrics_at_one_and_two_times_zoom() {
        let picture = picture(
            0,
            0,
            PictureLayout {
                auto_width: true,
                auto_height: true,
                ..PictureLayout::default()
            },
        );
        assert_eq!(picture.display_size(8.0, 16.0), Some((72.0, 48.0)));
        assert_eq!(picture.display_size(16.0, 32.0), Some((72.0, 48.0)));
        let shifted = placement(&picture, 16.0, 32.0, (2, 5), 1).unwrap();
        assert_eq!((shifted.top, shifted.image_top), (0.0, -32.0));
        let clipped = placement(&picture, 16.0, 32.0, (2, 5), 0).unwrap();
        assert_eq!((clipped.width, clipped.height), (72.0, 48.0));
        assert_eq!((clipped.image_width, clipped.image_height), (72.0, 48.0));
    }

    #[test]
    fn explicit_cells_scale_with_zoom_and_aspect_fit_does_not_distort() {
        let cells = picture(0, 0, PictureLayout::default());
        assert_eq!(cells.display_size(8.0, 16.0), Some((72.0, 48.0)));
        assert_eq!(cells.display_size(16.0, 32.0), Some((144.0, 96.0)));

        let fitted = picture(
            0,
            0,
            PictureLayout {
                preserve_aspect: true,
                ..PictureLayout::default()
            },
        );
        assert_eq!(fitted.display_size(8.0, 16.0), Some((72.0, 48.0)));
        let mut wide = fitted.clone();
        wide.cols = 18;
        assert_eq!(wide.display_size(8.0, 16.0), Some((72.0, 48.0)));
    }

    #[test]
    fn one_automatic_axis_preserves_source_aspect_ratio() {
        let picture = picture(
            0,
            0,
            PictureLayout {
                auto_height: true,
                ..PictureLayout::default()
            },
        );
        assert_eq!(picture.display_size(10.0, 20.0), Some((90.0, 60.0)));
    }

    #[test]
    fn partial_scroll_and_pane_edges_clip_pixels_without_rescaling() {
        let p = picture(-1, 8, PictureLayout::default());
        let rect = placement(&p, 10.0, 20.0, (4, 10), 0).unwrap();
        assert_eq!((rect.left, rect.top), (80.0, 0.0));
        assert_eq!((rect.width, rect.height), (20.0, 40.0));
        assert_eq!((rect.image_left, rect.image_top), (0.0, -20.0));
        assert_eq!((rect.image_width, rect.image_height), (90.0, 60.0));

        assert!(placement(&p, 10.0, 20.0, (1, 8), 0).is_none());
        let above = picture(-4, 0, PictureLayout::default());
        assert!(placement(&above, 10.0, 20.0, (4, 10), 0).is_none());
    }

    #[test]
    fn invalid_metrics_do_not_create_non_finite_layouts() {
        let picture = picture(0, 0, PictureLayout::default());
        assert!(placement(&picture, 0.0, 20.0, (4, 10), 0).is_none());
        assert!(placement(&picture, f32::NAN, 20.0, (4, 10), 0).is_none());
    }

    #[test]
    fn desktop_decodes_raw_png_jpeg_and_legacy_rgba_bitmaps() {
        // Real 4x3 PNG encoded with Rune's PNG encoder and decoded on Desktop.
        let rgba: Vec<u8> = (0..(4 * 3))
            .flat_map(|i| [(i * 17) as u8, (i * 31) as u8, (i * 47) as u8, 255])
            .collect();
        let png_bytes = rune::encode_png_rgba8(4, 3, &rgba).unwrap();
        let png_bitmap = Bitmap {
            width: 4,
            height: 3,
            format: ImageEncoding::Png,
            rgba: png_bytes,
        };
        let png_px = decode_bitmap_pixels(&png_bitmap).expect("valid PNG must decode");
        assert_eq!(png_px.size(), (4, 3));

        // Real 1x1 baseline grayscale JPEG (SOI + DQT + SOF0 + DHT + SOS + scan + EOI).
        let jpeg_bytes: Vec<u8> = vec![
            0xFF, 0xD8, // SOI
            0xFF, 0xDB, 0x00, 0x43, 0x00, // DQT table 0 (64 bytes of 1s)
            1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
            1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
            1, 1, 1, 1, 1, 1, 0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x00, 0x01, 0x00, 0x01, 0x01, 0x01,
            0x11, 0x00, // SOF0 1x1 1-comp
            0xFF, 0xC4, 0x00, 0x14, 0x00, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0x00, // DHT DC0: 0 -> sym 0
            0xFF, 0xC4, 0x00, 0x14, 0x10, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0x00, // DHT AC0: 0 -> EOB
            0xFF, 0xDA, 0x00, 0x08, 0x01, 0x01, 0x00, 0x00, 0x3F, 0x00, // SOS
            0x00, // DC=0, AC=EOB (bits 00...)
            0xFF, 0xD9, // EOI
        ];
        let jpeg_bitmap = Bitmap {
            width: 1,
            height: 1,
            format: ImageEncoding::Jpeg,
            rgba: jpeg_bytes,
        };
        let jpeg_px = decode_bitmap_pixels(&jpeg_bitmap).expect("valid JPEG must decode");
        assert_eq!(jpeg_px.size(), (1, 1));

        // Legacy Protocol < 24 RGBA bitmap still decodes cleanly.
        let rgba_bitmap = Bitmap {
            width: 4,
            height: 3,
            format: ImageEncoding::Rgba,
            rgba,
        };
        let rgba_px = decode_bitmap_pixels(&rgba_bitmap).expect("legacy RGBA must decode");
        assert_eq!(rgba_px.size(), (4, 3));

        // Corrupt compressed payload fails gracefully without panicking.
        let corrupt = Bitmap {
            width: 4,
            height: 3,
            format: ImageEncoding::Png,
            rgba: b"not-a-valid-png".to_vec(),
        };
        assert!(decode_bitmap_pixels(&corrupt).is_none());
    }

    #[test]
    fn protocol_24_1024x1024_png_wire_size_and_desktop_decode() {
        // Realistic 1024x1024 synthetic UI/chart image (banded colors + grid lines).
        let mut rgba = vec![0u8; 1024 * 1024 * 4];
        for y in 0..1024usize {
            for x in 0..1024usize {
                let idx = (y * 1024 + x) * 4;
                let grid = (x % 64 == 0) || (y % 64 == 0);
                rgba[idx] = if grid { 60 } else { (x / 4) as u8 };
                rgba[idx + 1] = if grid { 80 } else { (y / 4) as u8 };
                rgba[idx + 2] = if grid { 120 } else { ((x ^ y) / 8) as u8 };
                rgba[idx + 3] = 255;
            }
        }
        let png_bytes = rune::encode_png_rgba8(1024, 1024, &rgba).unwrap();

        // Legacy Protocol 23 wire size: RGBA base64 inside JSON Picture.
        let legacy_pic = Picture {
            serial: 1,
            row: 0,
            col: 0,
            cols: 80,
            rows: 40,
            layout: PictureLayout::default(),
            bitmap: Some(Arc::new(Bitmap {
                width: 1024,
                height: 1024,
                format: ImageEncoding::Rgba,
                rgba,
            })),
        };
        let p23_json_bytes = serde_json::to_vec(&legacy_pic).unwrap().len();

        // Protocol 24 raw binary attachment wire size (header + raw PNG, zero base64):
        // 5-byte outer + 31-byte P24 header + 4-byte pic_len + 2-byte count + 19-byte meta + 13-byte bitmap hdr + png.len()
        let p24_wire_bytes = 5 + 31 + 4 + 2 + 19 + 13 + png_bytes.len();

        // Desktop decodes compressed PNG back into exact 1024x1024 Pixels.
        let p24_bitmap = Bitmap {
            width: 1024,
            height: 1024,
            format: ImageEncoding::Png,
            rgba: png_bytes.clone(),
        };
        let decoded = decode_bitmap_pixels(&p24_bitmap).expect("1024x1024 PNG must decode");
        assert_eq!(decoded.size(), (1024, 1024));
        eprintln!(
            "[BENCH-PNG-1024] p23_rgba_base64_json={} B, p24_raw_png_bin={} B (png={} B), ratio={:.1}x",
            p23_json_bytes,
            p24_wire_bytes,
            png_bytes.len(),
            p23_json_bytes as f64 / p24_wire_bytes as f64
        );
        assert!(
            p24_wire_bytes * 50 < p23_json_bytes,
            "expected >50x wire reduction on 1024x1024 PNG (p23={p23_json_bytes}, p24={p24_wire_bytes})"
        );
    }
}
