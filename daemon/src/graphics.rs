//! Inline images have bounded, session-local storage. A stream sends a bitmap
//! once per visible run. Public snapshots and reconnects are self-contained.
use crate::queries::Replies;
use retty_vt::Screen;
use serde::{Deserialize, Serialize};
use std::{io, sync::Arc};

mod iterm;
mod kitty;
mod sixel;

pub const MAX_PIXELS: usize = 1_048_576;
pub const MAX_COMPRESSED_BYTES: usize = 2 * 1024 * 1024;
const MAX_IMAGES: usize = 32;

/// Encoding of [`Bitmap::rgba`] bytes.
///
/// Protocol 24 passes compressed PNG/JPEG inline images verbatim from the daemon
/// to Desktop so the remote daemon avoids decoding and base64-RGBA blowup.
/// Sixel, raw Kitty RGB/RGBA, and `< 24` daemons use `Rgba`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageEncoding {
    #[default]
    Rgba,
    Png,
    Jpeg,
}

impl ImageEncoding {
    fn is_rgba(&self) -> bool {
        matches!(self, Self::Rgba)
    }

    pub(crate) fn as_u8(self) -> u8 {
        match self {
            Self::Rgba => 0,
            Self::Png => 1,
            Self::Jpeg => 2,
        }
    }

    pub(crate) fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Rgba),
            1 => Some(Self::Png),
            2 => Some(Self::Jpeg),
            _ => None,
        }
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    #[serde(default, skip_serializing_if = "ImageEncoding::is_rgba")]
    pub format: ImageEncoding,
    #[serde(with = "wire")]
    pub rgba: Vec<u8>,
}
impl std::fmt::Debug for Bitmap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Bitmap({}x{}, {:?})",
            self.width, self.height, self.format
        )
    }
}

mod wire {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use serde::{Deserialize, Deserializer, Serializer, de::Error};
    pub fn serialize<S: Serializer>(data: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(data))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let encoded = String::deserialize(d)?;
        if encoded.len() > (super::MAX_PIXELS * 4).div_ceil(3) * 4 {
            return Err(D::Error::custom("oversized bitmap"));
        }
        STANDARD.decode(encoded).map_err(D::Error::custom)
    }
}

impl Bitmap {
    pub(crate) fn decoded_byte_len(&self) -> Option<usize> {
        (self.width as usize)
            .checked_mul(self.height as usize)?
            .checked_mul(4)
    }

    pub(crate) fn valid(&self) -> bool {
        if !(1..=4096).contains(&self.width) || !(1..=4096).contains(&self.height) {
            return false;
        }
        let Some(decoded_len) = self.decoded_byte_len() else {
            return false;
        };
        if decoded_len > MAX_PIXELS * 4 {
            return false;
        }
        match self.format {
            ImageEncoding::Rgba => self.rgba.len() == decoded_len,
            ImageEncoding::Png => {
                !self.rgba.is_empty()
                    && self.rgba.len() <= MAX_COMPRESSED_BYTES
                    && validate_png_header(&self.rgba) == Some((self.width, self.height))
            }
            ImageEncoding::Jpeg => {
                !self.rgba.is_empty()
                    && self.rgba.len() <= MAX_COMPRESSED_BYTES
                    && validate_jpeg_header(&self.rgba) == Some((self.width, self.height))
            }
        }
    }
}

const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

/// Reads raw IHDR `(width, height)` from a PNG header without applying dimension bounds,
/// allowing Kitty to distinguish `ENOSPC` (oversized dimensions) from `EINVAL`.
pub(super) fn parse_png_ihdr_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || &bytes[..8] != PNG_SIGNATURE {
        return None;
    }
    if u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) != 13
        || &bytes[12..16] != b"IHDR"
    {
        return None;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    Some((width, height))
}

/// Validates a PNG byte stream's signature, IHDR header, dimensions (`1..=4096`, `<= MAX_PIXELS`),
/// and chunk framing (`IDAT` + `IEND` within bounds, `<= MAX_COMPRESSED_BYTES`).
pub(crate) fn validate_png_header(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 33 || bytes.len() > MAX_COMPRESSED_BYTES {
        return None;
    }
    let (width, height) = parse_png_ihdr_dimensions(bytes)?;
    if width == 0
        || height == 0
        || width > 4096
        || height > 4096
        || (width as usize).checked_mul(height as usize)? > MAX_PIXELS
    {
        return None;
    }
    let bit_depth = bytes[24];
    let color_type = bytes[25];
    let compression = bytes[26];
    let filter = bytes[27];
    let interlace = bytes[28];
    let valid_depth = match color_type {
        0 => matches!(bit_depth, 1 | 2 | 4 | 8 | 16),
        2 | 4 | 6 => matches!(bit_depth, 8 | 16),
        3 => matches!(bit_depth, 1 | 2 | 4 | 8),
        _ => false,
    };
    if !valid_depth || compression != 0 || filter != 0 || interlace > 1 {
        return None;
    }
    let mut pos = 8usize;
    let mut saw_idat = false;
    let mut saw_iend = false;
    let mut chunks = 0usize;
    while pos < bytes.len() {
        if bytes.len() - pos < 12 || chunks >= 4096 {
            return None;
        }
        chunks += 1;
        let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
            as usize;
        let kind = &bytes[pos + 4..pos + 8];
        let next = pos.checked_add(12)?.checked_add(len)?;
        if next > bytes.len() {
            return None;
        }
        if kind == b"IDAT" {
            saw_idat = true;
        } else if kind == b"IEND" {
            if len != 0 {
                return None;
            }
            saw_iend = true;
            break;
        }
        pos = next;
    }
    (saw_idat && saw_iend).then_some((width, height))
}

/// Validates a JPEG byte stream's SOI marker, segment framing, SOF dimensions (`1..=4096`,
/// `<= MAX_PIXELS`), and presence of an SOS scan header (`<= MAX_COMPRESSED_BYTES`).
pub(crate) fn validate_jpeg_header(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 20 || bytes.len() > MAX_COMPRESSED_BYTES {
        return None;
    }
    if bytes[0] != 0xFF || bytes[1] != 0xD8 || bytes[2] != 0xFF {
        return None;
    }
    let mut pos = 2usize;
    let mut dims: Option<(u32, u32)> = None;
    let mut segments = 0usize;
    while pos < bytes.len() {
        if segments >= 1024 {
            return None;
        }
        segments += 1;
        if bytes[pos] != 0xFF {
            return None;
        }
        while pos < bytes.len() && bytes[pos] == 0xFF {
            pos += 1;
        }
        if pos >= bytes.len() {
            return None;
        }
        let marker = bytes[pos];
        pos += 1;
        match marker {
            // Standalone markers without a length payload.
            0x01 | 0xD0..=0xD7 | 0xD8 => continue,
            // EOI or stuffed zero before SOS -> invalid/empty scan.
            0xD9 | 0x00 => return None,
            // SOS: must follow a valid SOF, and its header length must fit.
            0xDA => {
                if bytes.len() - pos < 2 {
                    return None;
                }
                let seg_len = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as usize;
                if seg_len < 2 || pos.checked_add(seg_len)? > bytes.len() {
                    return None;
                }
                return dims;
            }
            _ => {
                if bytes.len() - pos < 2 {
                    return None;
                }
                let seg_len = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as usize;
                if seg_len < 2 || pos.checked_add(seg_len)? > bytes.len() {
                    return None;
                }
                // SOF0..SOF15 except DHT (0xC4), JPG (0xC8), DAC (0xCC).
                if matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) {
                    if seg_len < 8 {
                        return None;
                    }
                    let precision = bytes[pos + 2];
                    let height = u32::from(u16::from_be_bytes([bytes[pos + 3], bytes[pos + 4]]));
                    let width = u32::from(u16::from_be_bytes([bytes[pos + 5], bytes[pos + 6]]));
                    let components = bytes[pos + 7];
                    if !matches!(precision, 8 | 12) || !matches!(components, 1 | 3 | 4) {
                        return None;
                    }
                    if width == 0
                        || height == 0
                        || width > 4096
                        || height > 4096
                        || (width as usize).checked_mul(height as usize)? > MAX_PIXELS
                    {
                        return None;
                    }
                    dims = Some((width, height));
                }
                pos += seg_len;
            }
        }
    }
    None
}

/// Validates a PNG or JPEG byte buffer without decoding pixels, returning a passthrough [`Bitmap`].
pub(super) fn validate_compressed_image(bytes: Vec<u8>, allow_jpeg: bool) -> Option<Bitmap> {
    if bytes.len() > MAX_COMPRESSED_BYTES {
        return None;
    }
    if bytes.starts_with(PNG_SIGNATURE) {
        let (width, height) = validate_png_header(&bytes)?;
        return Some(Bitmap {
            width,
            height,
            format: ImageEncoding::Png,
            rgba: bytes,
        });
    }
    if allow_jpeg && bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        let (width, height) = validate_jpeg_header(&bytes)?;
        return Some(Bitmap {
            width,
            height,
            format: ImageEncoding::Jpeg,
            rgba: bytes,
        });
    }
    None
}

#[derive(Debug, PartialEq)]
enum Command {
    Show {
        id: u32,
        bitmap: Bitmap,
        cols: u16,
        rows: u16,
        advance: bool,
        layout: PictureLayout,
    },
    Delete(Option<u32>),
}

/// Display requests that cannot be represented by the legacy cell-only fields.
///
/// `cols` and `rows` remain populated with an 8x16-cell fallback for older
/// peers. New renderers resolve automatic and pixel dimensions against their
/// real cell metrics, so font zoom does not change the image's aspect ratio.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PictureLayout {
    pub auto_width: bool,
    pub auto_height: bool,
    pub pixel_width: Option<u32>,
    pub pixel_height: Option<u32>,
    pub preserve_aspect: bool,
}

impl PictureLayout {
    fn is_legacy(&self) -> bool {
        *self == Self::default()
    }

    fn valid(&self) -> bool {
        self.pixel_width.is_none_or(|v| (1..=4096).contains(&v))
            && self.pixel_height.is_none_or(|v| (1..=4096).contains(&v))
            && !(self.auto_width && self.pixel_width.is_some())
            && !(self.auto_height && self.pixel_height.is_some())
    }

    fn dynamic_height(&self) -> bool {
        self.auto_height || self.pixel_height.is_some()
    }

    fn resolve(
        &self,
        bitmap: &Bitmap,
        cols: u16,
        rows: u16,
        cell_width: f64,
        cell_height: f64,
    ) -> Option<(f64, f64)> {
        if !bitmap.valid()
            || !self.valid()
            || !cell_width.is_finite()
            || !cell_height.is_finite()
            || cell_width <= 0.0
            || cell_height <= 0.0
        {
            return None;
        }
        let mut width = self
            .pixel_width
            .map(f64::from)
            .or_else(|| (!self.auto_width).then_some(f64::from(cols) * cell_width));
        let mut height = self
            .pixel_height
            .map(f64::from)
            .or_else(|| (!self.auto_height).then_some(f64::from(rows) * cell_height));
        let aspect = f64::from(bitmap.width) / f64::from(bitmap.height);
        match (&mut width, &mut height) {
            (None, None) => {
                width = Some(f64::from(bitmap.width));
                height = Some(f64::from(bitmap.height));
            }
            (None, Some(height)) => width = Some(*height * aspect),
            (Some(width), None) => height = Some(*width / aspect),
            (Some(width), Some(height)) if self.preserve_aspect => {
                let scale =
                    (*width / f64::from(bitmap.width)).min(*height / f64::from(bitmap.height));
                *width = f64::from(bitmap.width) * scale;
                *height = f64::from(bitmap.height) * scale;
            }
            (Some(_), Some(_)) => {}
        }
        let (width, height) = (width?, height?);
        (width.is_finite()
            && height.is_finite()
            && width > 0.0
            && height > 0.0
            && width <= f64::from(u32::MAX)
            && height <= f64::from(u32::MAX))
        .then_some((width, height))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Picture {
    pub serial: u64,
    pub row: i32,
    pub col: u16,
    pub cols: u16,
    pub rows: u16,
    #[serde(default, skip_serializing_if = "PictureLayout::is_legacy")]
    pub layout: PictureLayout,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitmap: Option<Arc<Bitmap>>,
}

impl Picture {
    /// Full, unclipped display size in physical UI pixels.
    pub fn display_size(&self, cell_width: f32, cell_height: f32) -> Option<(f32, f32)> {
        let bitmap = self.bitmap.as_ref()?;
        let (width, height) = self.layout.resolve(
            bitmap,
            self.cols,
            self.rows,
            f64::from(cell_width),
            f64::from(cell_height),
        )?;
        Some((width as f32, height as f32))
    }

    fn vertical_span(&self) -> i32 {
        // Pixel-based heights depend on the renderer's zoom. Keep a bounded,
        // conservative placement in snapshots; the UI performs exact clipping.
        if self.layout.dynamic_height() {
            4096
        } else {
            i32::from(self.rows)
        }
    }
}

fn fallback_dimensions(
    bitmap: &Bitmap,
    cols: u16,
    rows: u16,
    layout: PictureLayout,
) -> Option<(u16, u16)> {
    let (width, height) = layout.resolve(bitmap, cols, rows, 8.0, 16.0)?;
    let width_cells = (width / 8.0).ceil();
    let height_cells = (height / 16.0).ceil();
    if width_cells > 4096.0 || height_cells > 4096.0 {
        return None;
    }
    let cols = u16::try_from(width_cells as u32).ok()?;
    let rows = u16::try_from(height_cells as u32).ok()?;
    Some((cols.max(1), rows.max(1)))
}

pub(crate) fn hydrate(items: &mut [Picture], previous: &[Picture]) -> io::Result<()> {
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "invalid terminal image");
    if items.len() > MAX_IMAGES {
        return Err(bad());
    }
    let mut bytes = 0;
    for p in items.iter_mut() {
        if p.bitmap.is_none() {
            p.bitmap = previous
                .iter()
                .find(|v| v.serial == p.serial)
                .and_then(|v| v.bitmap.clone());
        }
        let b = p.bitmap.as_ref().ok_or_else(bad)?;
        if !b.valid()
            || !p.layout.valid()
            || p.display_size(8.0, 16.0).is_none()
            || p.row.unsigned_abs() > 4096
            || p.col >= 400
            || p.cols > 4096
            || p.rows > 4096
            || p.rows == 0
            || p.cols == 0
        {
            return Err(bad());
        }
        bytes += b.decoded_byte_len().ok_or_else(bad)?;
        if bytes > MAX_PIXELS * 4 {
            return Err(bad());
        }
    }
    Ok(())
}

pub(crate) fn pictures_meta_eq(a: &[Picture], b: &[Picture]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b.iter()).all(|(x, y)| {
            x.serial == y.serial
                && x.row == y.row
                && x.col == y.col
                && x.cols == y.cols
                && x.rows == y.rows
                && x.layout == y.layout
        })
}

/// Encodes visible pictures into a compact raw-binary payload (zero base64 overhead).
/// Any picture whose `serial` is in `known_serials` omits its bitmap bytes so the peer
/// hydrates the existing `Arc<Bitmap>` from its cache.
pub(crate) fn encode_pictures_binary(
    items: &[Picture],
    known_serials: &[u64],
    out: &mut Vec<u8>,
) -> io::Result<()> {
    let count = u16::try_from(items.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "too many pictures"))?;
    if usize::from(count) > MAX_IMAGES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "too many pictures",
        ));
    }
    out.extend_from_slice(&count.to_be_bytes());
    for p in items {
        out.extend_from_slice(&p.serial.to_be_bytes());
        out.extend_from_slice(&p.row.to_be_bytes());
        out.extend_from_slice(&p.col.to_be_bytes());
        out.extend_from_slice(&p.cols.to_be_bytes());
        out.extend_from_slice(&p.rows.to_be_bytes());
        let include_bitmap = p.bitmap.is_some() && !known_serials.contains(&p.serial);
        let mut flags = 0u8;
        if p.layout.auto_width {
            flags |= 1 << 0;
        }
        if p.layout.auto_height {
            flags |= 1 << 1;
        }
        if p.layout.preserve_aspect {
            flags |= 1 << 2;
        }
        if p.layout.pixel_width.is_some() {
            flags |= 1 << 3;
        }
        if p.layout.pixel_height.is_some() {
            flags |= 1 << 4;
        }
        if include_bitmap {
            flags |= 1 << 5;
        }
        out.push(flags);
        if let Some(pw) = p.layout.pixel_width {
            out.extend_from_slice(&pw.to_be_bytes());
        }
        if let Some(ph) = p.layout.pixel_height {
            out.extend_from_slice(&ph.to_be_bytes());
        }
        if include_bitmap && let Some(b) = p.bitmap.as_ref() {
            let data_len = u32::try_from(b.rgba.len()).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "picture data length overflow")
            })?;
            out.push(b.format.as_u8());
            out.extend_from_slice(&b.width.to_be_bytes());
            out.extend_from_slice(&b.height.to_be_bytes());
            out.extend_from_slice(&data_len.to_be_bytes());
            out.extend_from_slice(&b.rgba);
        }
    }
    Ok(())
}

/// Decodes a raw-binary pictures section produced by [`encode_pictures_binary`].
pub(crate) fn decode_pictures_binary(data: &[u8]) -> io::Result<Vec<Picture>> {
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "invalid binary terminal image");
    if data.len() < 2 {
        return Err(bad());
    }
    let count = usize::from(u16::from_be_bytes([data[0], data[1]]));
    if count > MAX_IMAGES {
        return Err(bad());
    }
    let mut pos = 2usize;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        if data.len().saturating_sub(pos) < 19 {
            return Err(bad());
        }
        let serial = u64::from_be_bytes(data[pos..pos + 8].try_into().unwrap());
        let row = i32::from_be_bytes(data[pos + 8..pos + 12].try_into().unwrap());
        let col = u16::from_be_bytes([data[pos + 12], data[pos + 13]]);
        let cols = u16::from_be_bytes([data[pos + 14], data[pos + 15]]);
        let rows = u16::from_be_bytes([data[pos + 16], data[pos + 17]]);
        let flags = data[pos + 18];
        pos += 19;
        if flags & 0b1100_0000 != 0 {
            return Err(bad());
        }
        let pixel_width = if flags & (1 << 3) != 0 {
            if data.len().saturating_sub(pos) < 4 {
                return Err(bad());
            }
            let v = u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap());
            pos += 4;
            Some(v)
        } else {
            None
        };
        let pixel_height = if flags & (1 << 4) != 0 {
            if data.len().saturating_sub(pos) < 4 {
                return Err(bad());
            }
            let v = u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap());
            pos += 4;
            Some(v)
        } else {
            None
        };
        let bitmap = if flags & (1 << 5) != 0 {
            if data.len().saturating_sub(pos) < 13 {
                return Err(bad());
            }
            let format = ImageEncoding::from_u8(data[pos]).ok_or_else(bad)?;
            let width = u32::from_be_bytes(data[pos + 1..pos + 5].try_into().unwrap());
            let height = u32::from_be_bytes(data[pos + 5..pos + 9].try_into().unwrap());
            let data_len = u32::from_be_bytes(data[pos + 9..pos + 13].try_into().unwrap()) as usize;
            pos += 13;
            let max_len = match format {
                ImageEncoding::Rgba => MAX_PIXELS * 4,
                ImageEncoding::Png | ImageEncoding::Jpeg => MAX_COMPRESSED_BYTES,
            };
            if data_len > max_len || data.len().saturating_sub(pos) < data_len {
                return Err(bad());
            }
            let rgba = data[pos..pos + data_len].to_vec();
            pos += data_len;
            Some(Arc::new(Bitmap {
                width,
                height,
                format,
                rgba,
            }))
        } else {
            None
        };
        out.push(Picture {
            serial,
            row,
            col,
            cols,
            rows,
            layout: PictureLayout {
                auto_width: flags & (1 << 0) != 0,
                auto_height: flags & (1 << 1) != 0,
                pixel_width,
                pixel_height,
                preserve_aspect: flags & (1 << 2) != 0,
            },
            bitmap,
        });
    }
    if pos != data.len() {
        return Err(bad());
    }
    Ok(out)
}

struct Stored {
    alt: bool,
    id: u32,
    picture: Picture,
}

#[derive(Default)]
pub struct Graphics {
    kitty: kitty::Kitty,
    images: Vec<Stored>,
    serial: u64,
}

impl Graphics {
    pub fn kitty(&mut self, screen: &mut Screen, data: &[u8], replies: &mut Replies) {
        let (cmd, reply) = self.kitty.feed(data);
        if let Some(bytes) = reply {
            replies.status(&bytes);
        }
        if let Some(cmd) = cmd {
            self.apply(screen, cmd);
        }
    }

    pub fn sixel(&mut self, screen: &mut Screen, params: &[u16], data: &[u8]) {
        if let Some(bitmap) = sixel::decode(params, data) {
            self.apply(
                screen,
                Command::Show {
                    id: 0,
                    bitmap,
                    cols: 0,
                    rows: 0,
                    advance: true,
                    layout: PictureLayout {
                        auto_width: true,
                        auto_height: true,
                        ..PictureLayout::default()
                    },
                },
            );
        }
    }

    pub fn osc(&mut self, screen: &mut Screen, params: &[&[u8]]) {
        if matches!(params.first(), Some(&b"1337"))
            && let Some(cmd) = iterm::decode(params)
        {
            self.apply(screen, cmd);
        }
    }

    fn apply(&mut self, screen: &mut Screen, cmd: Command) {
        let alt = screen.alternate_screen();
        let Command::Show {
            id,
            bitmap,
            cols,
            rows,
            advance,
            layout,
        } = cmd
        else {
            if let Command::Delete(id) = cmd {
                self.images
                    .retain(|s| s.alt != alt || id.is_some_and(|id| id != s.id));
            }
            return;
        };
        if !bitmap.valid() || !layout.valid() {
            return;
        }
        let Some((cols, rows)) = fallback_dimensions(&bitmap, cols, rows, layout) else {
            return;
        };
        let (row, col) = screen.cursor_position();
        let col = col.min(screen.size().1.get() - 1);
        let line = screen.scrollback_len() as i32 + i32::from(row);
        self.images
            .retain(|s| s.alt != alt || (s.picture.row, s.picture.col) != (line, col));
        let mut bytes = bitmap.decoded_byte_len().unwrap_or(0);
        for item in &self.images {
            bytes += item
                .picture
                .bitmap
                .as_ref()
                .and_then(|b| b.decoded_byte_len())
                .unwrap_or(0);
        }
        while bytes > 4 * MAX_PIXELS || self.images.len() >= MAX_IMAGES {
            bytes -= self
                .images
                .remove(0)
                .picture
                .bitmap
                .and_then(|b| b.decoded_byte_len())
                .unwrap_or(0);
        }
        self.serial = self.serial.wrapping_add(1);
        self.images.push(Stored {
            alt,
            id,
            picture: Picture {
                serial: self.serial,
                row: line,
                col,
                rows,
                cols,
                layout,
                bitmap: Some(Arc::new(bitmap)),
            },
        });
        if advance {
            let advance = rows.min(screen.size().0.get().saturating_sub(1));
            screen.advance_image(advance);
            // Image cursor advances happen from inside a callback, without
            // invoking the parser's usual scroll notification recursively.
            let delta = line + i32::from(advance)
                - i32::from(screen.cursor_position().0)
                - screen.scrollback_len() as i32;
            self.scroll(alt, delta.max(0));
        }
    }

    pub fn scroll(&mut self, alt: bool, count: i32) {
        self.images.retain_mut(|s| {
            if s.alt == alt {
                s.picture.row -= count;
            }
            s.picture.row + s.picture.vertical_span() > 0
        });
    }

    pub fn clear(&mut self, alt: bool) {
        self.images.retain(|s| s.alt != alt);
    }

    pub fn visible(&self, screen: &Screen) -> Vec<Picture> {
        let top = screen.scrollback_len().saturating_sub(screen.scrollback()) as i32;
        self.images
            .iter()
            .filter(|s| s.alt == screen.alternate_screen())
            .filter_map(|s| {
                let mut p = s.picture.clone();
                p.row -= top;
                (p.row < i32::from(screen.size().0.get())
                    && p.row + p.vertical_span() > 0
                    && p.col < screen.size().1.get())
                .then_some(p)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(serial: u64) -> Picture {
        Picture {
            serial,
            row: 0,
            col: 0,
            cols: 1,
            rows: 1,
            layout: PictureLayout::default(),
            bitmap: Some(Arc::new(Bitmap {
                width: 1,
                height: 1,
                format: ImageEncoding::Rgba,
                rgba: vec![0; 4],
            })),
        }
    }
    #[test]
    fn reject_oversized_and_missing_image_references() {
        let mut missing = sample(1);
        missing.bitmap = None;
        assert!(hydrate(std::slice::from_mut(&mut missing), &[sample(2)]).is_err());
        let mut bad = sample(1);
        Arc::make_mut(bad.bitmap.as_mut().unwrap()).width = u32::MAX;
        assert!(hydrate(&mut [bad], &[]).is_err());
        assert!(hydrate(&mut vec![sample(1); MAX_IMAGES + 1], &[]).is_err());
    }

    #[test]
    fn sixel_scroll_and_alternate_screen_isolation() {
        use crate::events::Events;
        let mut p = retty_vt::Parser::new_with_callbacks(
            4.try_into().unwrap(),
            20.try_into().unwrap(),
            4,
            Events::default(),
        );
        let images = |p: &retty_vt::Parser<Events>| p.callbacks().graphics.visible(p.screen());
        p.process(b"\x1b[2;2H\x1bPq#1;2;100;0;0!8~\x1b\\");
        let visible = images(&p);
        assert_eq!((visible[0].row, visible[0].col), (1, 1));
        p.process(b"\x1b[?1049h");
        assert!(images(&p).is_empty());
        p.process(b"\x1b[?1049l\x1b[4;1H\n");
        assert_eq!(images(&p)[0].row, 0);
        p.process(b"\n");
        // Automatic pixel heights are zoom-dependent, so the snapshot may carry
        // this conservative off-screen placement. The UI clips its negative row.
        assert!(images(&p).iter().all(|picture| picture.row < 0));
        p.screen_mut().set_scrollback(2);
        assert_eq!(images(&p)[0].row, 1);
    }

    #[test]
    fn fixed_protocol_samples_keep_position_scale_and_clear() {
        use crate::events::Events;
        use base64::{Engine as _, engine::general_purpose::STANDARD};

        let png = STANDARD
            .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGNgZGJmAQAAGQAL51pGpAAAAABJRU5ErkJggg==")
            .unwrap();
        let kitty = format!(
            "\x1b_Ga=T,i=1,f=32,s=2,v=1,c=4,r=2,C=1,q=2;{}\x1b\\",
            STANDARD.encode([0, 255, 0, 255, 0, 255, 0, 255])
        );
        let sixel = "\x1bP0;1;0q\"1;1;2;6#1;2;0;100;0!2~\x1b\\".to_string();
        let iterm = format!(
            "\x1b]1337;File=inline=1;width=16px;height=16px;preserveAspectRatio=1:{}\x07",
            STANDARD.encode(png)
        );
        for (sequence, source, one, two) in [
            (kitty, (2, 1), (40.0, 40.0), (80.0, 80.0)),
            (sixel, (2, 6), (2.0, 6.0), (2.0, 6.0)),
            (iterm, (1, 1), (16.0, 16.0), (16.0, 16.0)),
        ] {
            let mut parser = retty_vt::Parser::new_with_callbacks(
                6.try_into().unwrap(),
                20.try_into().unwrap(),
                8,
                Events::default(),
            );
            // Split every protocol at every byte boundary, not just Kitty m=1 chunks.
            for byte in b"\x1b[2;3H".iter().chain(sequence.as_bytes()) {
                parser.process(std::slice::from_ref(byte));
            }
            let visible = parser.callbacks().graphics.visible(parser.screen());
            assert_eq!(visible.len(), 1);
            let picture = &visible[0];
            assert_eq!((picture.row, picture.col), (1, 2));
            let bitmap = picture.bitmap.as_ref().unwrap();
            assert_eq!((bitmap.width, bitmap.height), source);
            assert_eq!(picture.display_size(10.0, 20.0), Some(one));
            assert_eq!(picture.display_size(20.0, 40.0), Some(two));

            parser.set_size(5.try_into().unwrap(), 18.try_into().unwrap());
            let resized = parser.callbacks().graphics.visible(parser.screen());
            assert_eq!((resized[0].row, resized[0].col), (1, 2));
            assert_eq!(resized[0].display_size(20.0, 40.0), Some(two));
            parser.set_size(6.try_into().unwrap(), 20.try_into().unwrap());
            let restored = parser.callbacks().graphics.visible(parser.screen());
            assert_eq!((restored[0].row, restored[0].col), (1, 2));

            parser.process(b"\x1b[2Jafter");
            assert!(
                parser
                    .callbacks()
                    .graphics
                    .visible(parser.screen())
                    .is_empty()
            );
            assert!(parser.screen().contents().contains("after"));
        }
    }

    #[test]
    fn kitty_placements_are_independent_and_delete_without_residue() {
        use crate::events::Events;
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let mut parser = retty_vt::Parser::new_with_callbacks(
            5.try_into().unwrap(),
            20.try_into().unwrap(),
            0,
            Events::default(),
        );
        parser.process(
            format!(
                "\x1b_Ga=t,i=7,f=32,s=1,v=1,q=2;{}\x1b\\",
                STANDARD.encode([1, 2, 3, 4])
            )
            .as_bytes(),
        );
        for row in [1, 3] {
            parser.process(format!("\x1b[{row};1H\x1b_Ga=p,i=7,c=1,r=1,C=1,q=2\x1b\\").as_bytes());
        }
        let graphics = &parser.callbacks().graphics;
        assert_eq!(graphics.images.len(), 2);
        assert_eq!(
            graphics.images[0].picture.bitmap,
            graphics.images[1].picture.bitmap
        );

        parser.process(b"\x1b_Ga=d,d=i,i=7,q=2\x1b\\");
        assert!(parser.callbacks().graphics.images.is_empty());
        parser.process(b"\x1b_Ga=p,i=7,c=1,r=1,C=1,q=2\x1b\\");
        assert_eq!(parser.callbacks().graphics.images.len(), 1);
        parser.process(b"\x1b_Ga=d,d=a,q=2\x1b\\");
        assert!(parser.callbacks().graphics.images.is_empty());
        parser.process(b"\x1b[1;1Hafter");
        assert!(parser.screen().contents().starts_with("after"));
    }

    #[test]
    fn snapshots_round_trip_layout_and_incremental_pixel_references() {
        let mut picture = sample(42);
        picture.row = -2;
        picture.col = 3;
        picture.layout = PictureLayout {
            auto_width: true,
            auto_height: true,
            preserve_aspect: true,
            ..PictureLayout::default()
        };
        let encoded = serde_json::to_string(&[picture]).unwrap();
        let mut restored: Vec<Picture> = serde_json::from_str(&encoded).unwrap();
        hydrate(&mut restored, &[]).unwrap();
        assert_eq!(restored[0].serial, 42);
        assert_eq!(restored[0].display_size(10.0, 20.0), Some((1.0, 1.0)));

        let previous = restored.clone();
        restored[0].bitmap = None;
        hydrate(&mut restored, &previous).unwrap();
        assert!(Arc::ptr_eq(
            restored[0].bitmap.as_ref().unwrap(),
            previous[0].bitmap.as_ref().unwrap()
        ));

        // Old snapshots have no layout member and retain their explicit cells.
        let legacy = r#"[{"serial":1,"row":0,"col":0,"cols":2,"rows":3,"bitmap":{"width":1,"height":1,"rgba":"AAAAAA=="}}]"#;
        let mut legacy: Vec<Picture> = serde_json::from_str(legacy).unwrap();
        hydrate(&mut legacy, &[]).unwrap();
        assert_eq!(legacy[0].layout, PictureLayout::default());
        assert_eq!(legacy[0].display_size(10.0, 20.0), Some((20.0, 60.0)));
    }

    #[test]
    fn invalid_graphics_never_swallow_following_text() {
        use crate::events::Events;
        for sequence in [
            &b"\x1b_Ga=T,f=32,s=1,v=1;!!!!\x1b\\after"[..],
            &b"\x1bPq!@\x1b\\after"[..],
            &b"\x1b]1337;File=inline=1:*\x07after"[..],
            // CAN aborts a truncated graphics string; the next bytes are text.
            &b"\x1b_Ga=T,f=100;truncated\x18after"[..],
        ] {
            let mut parser = retty_vt::Parser::new_with_callbacks(
                4.try_into().unwrap(),
                20.try_into().unwrap(),
                0,
                Events::default(),
            );
            parser.process(sequence);
            assert!(parser.callbacks().graphics.images.is_empty());
            assert!(parser.screen().contents().contains("after"));
        }
    }

    #[test]
    fn consecutive_images_obey_the_shared_position_limit() {
        use crate::events::Events;
        let mut parser = retty_vt::Parser::new_with_callbacks(
            8.try_into().unwrap(),
            40.try_into().unwrap(),
            0,
            Events::default(),
        );
        for index in 0..MAX_IMAGES + 4 {
            {
                let (screen, events) = parser.screen_and_callbacks_mut();
                events.graphics.apply(
                    screen,
                    Command::Show {
                        id: 0,
                        bitmap: Bitmap {
                            width: 1,
                            height: 1,
                            format: ImageEncoding::Rgba,
                            rgba: vec![0, 0, 0, 255],
                        },
                        cols: 1,
                        rows: 1,
                        advance: false,
                        layout: PictureLayout::default(),
                    },
                );
            }
            parser.process(format!("\x1b[{};{}H", index % 8 + 1, index / 8 + 1).as_bytes());
        }
        let images = &parser.callbacks().graphics.images;
        assert_eq!(images.len(), MAX_IMAGES);
        assert_eq!(images.first().unwrap().picture.serial, 5);
        assert_eq!(
            images.last().unwrap().picture.serial,
            (MAX_IMAGES + 4) as u64
        );
    }

    #[test]
    fn hydration_rejects_invalid_layouts_and_aggregate_pixel_bytes() {
        let mut invalid = sample(1);
        invalid.layout.pixel_width = Some(0);
        assert!(hydrate(&mut [invalid], &[]).is_err());
        let mut conflict = sample(1);
        conflict.layout.auto_width = true;
        conflict.layout.pixel_width = Some(1);
        assert!(hydrate(&mut [conflict], &[]).is_err());

        let large = || {
            let mut picture = sample(1);
            picture.bitmap = Some(Arc::new(Bitmap {
                width: 1024,
                height: 1024,
                format: ImageEncoding::Rgba,
                rgba: vec![0; MAX_PIXELS * 4],
            }));
            picture
        };
        assert!(hydrate(&mut [large(), large()], &[]).is_err());
    }

    #[test]
    fn raw_png_and_jpeg_validators_and_binary_picture_codec_enforce_bounds() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let png = STANDARD
            .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGNgZGJmAQAAGQAL51pGpAAAAABJRU5ErkJggg==")
            .unwrap();
        assert_eq!(validate_png_header(&png), Some((1, 1)));
        // Truncated PNG (missing IEND) is rejected.
        assert_eq!(validate_png_header(&png[..png.len() - 4]), None);
        // Oversized dimensions in IHDR are rejected.
        let mut wide = png.clone();
        wide[16..20].copy_from_slice(&4097u32.to_be_bytes());
        assert_eq!(validate_png_header(&wide), None);
        let mut mega = png.clone();
        mega[16..20].copy_from_slice(&1025u32.to_be_bytes());
        mega[20..24].copy_from_slice(&1024u32.to_be_bytes());
        assert_eq!(validate_png_header(&mega), None);

        // Minimal valid JPEG header + SOF0 + SOS + EOI.
        let mut jpeg = vec![
            0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x11, 0x08, 0x00, 0x10, 0x00, 0x20, 0x03, 0x01, 0x11,
            0x00, 0x02, 0x11, 0x01, 0x03, 0x11, 0x01, 0xFF, 0xDA, 0x00, 0x08, 0x01, 0x01, 0x00,
            0x00, 0x3F, 0x00, 0x00, 0xFF, 0xD9,
        ];
        assert_eq!(validate_jpeg_header(&jpeg), Some((32, 16)));
        // Missing SOS fails.
        assert_eq!(validate_jpeg_header(&jpeg[..21]), None);
        // Oversized JPEG dimensions fail.
        jpeg[7..9].copy_from_slice(&1025u16.to_be_bytes());
        jpeg[9..11].copy_from_slice(&1024u16.to_be_bytes());
        assert_eq!(validate_jpeg_header(&jpeg), None);

        // Binary picture round-trip carries raw PNG verbatim (no base64) and hydrates cached serials.
        let pic = Picture {
            serial: 77,
            row: 3,
            col: 5,
            cols: 2,
            rows: 1,
            layout: PictureLayout {
                pixel_width: Some(16),
                pixel_height: Some(16),
                preserve_aspect: true,
                ..PictureLayout::default()
            },
            bitmap: Some(Arc::new(Bitmap {
                width: 1,
                height: 1,
                format: ImageEncoding::Png,
                rgba: png.clone(),
            })),
        };
        let mut bin_full = Vec::new();
        encode_pictures_binary(std::slice::from_ref(&pic), &[], &mut bin_full).unwrap();
        assert_eq!(
            bin_full.len(),
            2 + 19 + 8 + 13 + png.len(),
            "binary picture must carry raw PNG without base64 blowup"
        );
        let mut decoded = decode_pictures_binary(&bin_full).unwrap();
        hydrate(&mut decoded, &[]).unwrap();
        assert_eq!(
            decoded[0].bitmap.as_ref().unwrap().format,
            ImageEncoding::Png
        );
        assert_eq!(decoded[0].bitmap.as_ref().unwrap().rgba, png);

        // Second frame with same serial omits bitmap bytes and reuses Arc via hydrate.
        let mut bin_ref = Vec::new();
        encode_pictures_binary(&[pic], &[77], &mut bin_ref).unwrap();
        assert_eq!(bin_ref.len(), 2 + 19 + 8);
        let mut decoded_ref = decode_pictures_binary(&bin_ref).unwrap();
        assert!(decoded_ref[0].bitmap.is_none());
        hydrate(&mut decoded_ref, &decoded).unwrap();
        assert!(Arc::ptr_eq(
            decoded_ref[0].bitmap.as_ref().unwrap(),
            decoded[0].bitmap.as_ref().unwrap()
        ));

        // Aggregate decoded pixel budget rejects > MAX_PIXELS * 4 even when compressed bytes are tiny.
        let mut huge_png = Vec::new();
        huge_png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&1024u32.to_be_bytes());
        ihdr.extend_from_slice(&1024u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        huge_png.extend_from_slice(&13u32.to_be_bytes());
        huge_png.extend_from_slice(b"IHDR");
        huge_png.extend_from_slice(&ihdr);
        huge_png.extend_from_slice(&0u32.to_be_bytes());
        huge_png.extend_from_slice(&1u32.to_be_bytes());
        huge_png.extend_from_slice(b"IDAT");
        huge_png.push(0);
        huge_png.extend_from_slice(&0u32.to_be_bytes());
        huge_png.extend_from_slice(&0u32.to_be_bytes());
        huge_png.extend_from_slice(b"IEND");
        huge_png.extend_from_slice(&0u32.to_be_bytes());
        let huge_pic = || Picture {
            serial: 99,
            row: 0,
            col: 0,
            cols: 10,
            rows: 10,
            layout: PictureLayout::default(),
            bitmap: Some(Arc::new(Bitmap {
                width: 1024,
                height: 1024,
                format: ImageEncoding::Png,
                rgba: huge_png.clone(),
            })),
        };
        assert!(hydrate(&mut [huge_pic()], &[]).is_ok());
        assert!(hydrate(&mut [huge_pic(), huge_pic()], &[]).is_err());
    }
}
