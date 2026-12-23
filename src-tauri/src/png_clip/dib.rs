//! Packed Win32 bitmaps are transient. Only PNG crosses the worker boundary.
use std::io::{self, Write};

use super::{
    decode, invalid_png, pixel_rgba, ContractResult, MAX_DECODE_BYTES, MAX_PIXELS, MAX_PNG_BYTES,
    MAX_SIDE,
};

const INFO: usize = 40;
const V4: usize = 108;
const V5: usize = 124;
pub(crate) const MAX_DIB_BYTES: usize = MAX_DECODE_BYTES + V5 + 15; // HGLOBAL alignment slack

enum Layout<'a> {
    UnsupportedMasks,
    Indexed {
        bits: usize,
        palette: &'a [u8],
    },
    Rgb16 {
        green_bits: u32,
    },
    TrueColor {
        step: usize,
        rgb: [usize; 3],
        alpha: bool,
    },
}

impl Layout<'_> {
    fn convert(&self, source: &[u8], row: &mut [u8]) -> Option<()> {
        let dst = row.as_chunks_mut::<4>().0.iter_mut();
        match *self {
            Self::UnsupportedMasks => return None,
            Self::Indexed { bits, palette } => {
                // Packed indices are high-bit first. Do not interpret row padding.
                for (x, pixel) in dst.enumerate() {
                    let shift = 8 - bits - (x * bits % 8);
                    let index = (source[x * bits / 8] >> shift) as usize & ((1 << bits) - 1);
                    let color = palette.get(index * 4..index * 4 + 4)?;
                    pixel.copy_from_slice(&[color[2], color[1], color[0], 255]);
                }
            }
            Self::Rgb16 { green_bits } => {
                let green_mask = (1 << green_bits) - 1;
                for (pixel, bytes) in dst.zip(source.as_chunks::<2>().0) {
                    let value = u16::from_le_bytes(*bytes);
                    let scale = |n: u16, max: u16| ((n * 255 + max / 2) / max) as u8;
                    pixel.copy_from_slice(&[
                        scale((value >> (5 + green_bits)) & 31, 31),
                        scale((value >> 5) & green_mask, green_mask),
                        scale(value & 31, 31),
                        255,
                    ]);
                }
            }
            Self::TrueColor {
                step,
                rgb: [r, g, b],
                alpha,
            } => {
                for (pixel, src) in dst.zip(source.chunks_exact(step)) {
                    pixel.copy_from_slice(&[
                        src[r],
                        src[g],
                        src[b],
                        if alpha { src[3] } else { 255 },
                    ]);
                }
            }
        }
        Some(())
    }
}

struct Bitmap<'a> {
    width: u32,
    height: u32,
    top_down: bool,
    stride: usize,
    layout: Layout<'a>,
    pixels: &'a [u8],
    prefix: &'a [u8],
}

// A rare layout is safe to omit only once its masks, extent and metadata are
// known to be valid. Empty, intersecting and discontinuous masks are corrupt.
fn valid_masks(bits: usize, masks: [u32; 3], alpha: u32) -> bool {
    let mut assigned = 0;
    for mask in masks.into_iter().chain((alpha != 0).then_some(alpha)) {
        if mask == 0 || (bits == 16 && mask > 0xffff) || mask & assigned != 0 {
            return false;
        }
        let run = mask >> mask.trailing_zeros();
        if run & run.wrapping_add(1) != 0 {
            return false;
        }
        assigned |= mask;
    }
    true
}

fn parse(bytes: &[u8], require_v5: bool) -> Option<Bitmap<'_>> {
    if !(INFO..=MAX_DIB_BYTES).contains(&bytes.len()) {
        return None;
    }
    let word = |i: usize| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
    let header = word(0) as usize;
    if !matches!(header, INFO | V4 | V5) || header > bytes.len() || (require_v5 && header != V5) {
        return None;
    }
    let width = word(4);
    let signed_height = word(8) as i32;
    let height = signed_height.unsigned_abs();
    if !(1..=MAX_SIDE).contains(&width)
        || !(1..=MAX_SIDE).contains(&height)
        || u64::from(width) * u64::from(height) > MAX_PIXELS
    {
        return None;
    }
    let planes_and_bits = word(12);
    if planes_and_bits as u16 != 1 {
        return None;
    }
    // No linked or embedded color profiles.
    if header >= V4 && !matches!(word(56), 0 | 0x73524742 | 0x57696e20) {
        return None;
    }
    // Accept the four Win32 rendering intents and zero (unspecified).
    if header == V5
        && (!matches!(word(108), 0 | 1 | 2 | 4 | 8)
            || word(112) != 0
            || word(116) != 0
            || word(120) != 0)
    {
        return None;
    }

    let bits = (planes_and_bits >> 16) as usize;
    let compression = word(16);
    let mut offset = header;
    let used = word(32) as usize;
    let important = word(36) as usize;
    let alpha = if header >= V4 { word(52) } else { 0 };
    if compression != 3 && alpha != 0 && (bits != 32 || alpha != 0xff000000) {
        return None;
    }

    // BI_BITFIELDS stores three DWORDs after INFO, inline masks in V4/V5.
    let masks = if compression == 3 && header == INFO {
        offset += 12;
        bytes.get(..offset)?;
        [word(40), word(44), word(48)]
    } else if compression == 3 && header >= V4 {
        [word(40), word(44), word(48)]
    } else {
        [0; 3]
    };
    let layout = match (bits, compression) {
        (1 | 4 | 8, 0) => {
            let colors = if used == 0 { 1 << bits } else { used };
            if colors > 1 << bits || important > colors {
                return None;
            }
            offset += colors * 4;
            Layout::Indexed {
                bits,
                palette: bytes.get(header..offset)?,
            }
        }
        (16, 0) => Layout::Rgb16 { green_bits: 5 },
        (16, 3) => match masks {
            [0x7c00, 0x03e0, 0x001f] if alpha == 0 => Layout::Rgb16 { green_bits: 5 },
            [0xf800, 0x07e0, 0x001f] if alpha == 0 => Layout::Rgb16 { green_bits: 6 },
            _ if valid_masks(bits, masks, alpha) => Layout::UnsupportedMasks,
            _ => return None,
        },
        (24, 0) => Layout::TrueColor {
            step: 3,
            rgb: [2, 1, 0],
            alpha: false,
        },
        // BI_RGB bytes are BGR, even if a V4/V5 header has stale RGB masks.
        // Honor an explicit alpha byte independently of the color masks.
        (32, 0) => Layout::TrueColor {
            step: 4,
            rgb: [2, 1, 0],
            alpha: alpha != 0,
        },
        (32, 3) => {
            let color = |rgb| Layout::TrueColor {
                step: 4,
                rgb,
                alpha: alpha != 0,
            };
            match masks {
                [0xff0000, 0xff00, 0xff] if matches!(alpha, 0 | 0xff000000) => color([2, 1, 0]),
                [0xff, 0xff00, 0xff0000] if matches!(alpha, 0 | 0xff000000) => color([0, 1, 2]),
                _ if valid_masks(bits, masks, alpha) => Layout::UnsupportedMasks,
                _ => return None,
            }
        }
        _ => return None,
    };
    // The optional true-color optimization table follows any external masks.
    // It contributes to the pixel offset, never to the row length or pixel values.
    let prefix = bytes.get(..offset)?;
    if bits >= 16 {
        if important > used || used as u64 > (1u64 << bits) {
            return None;
        }
        offset = offset.checked_add(used.checked_mul(4)?)?;
    }
    // The dimension and pixel caps above bound all row arithmetic, including padding.
    let stride = (width as usize * bits).div_ceil(32) * 4;
    let len = stride * height as usize;
    if word(20) != 0 && word(20) as usize != len {
        return None;
    }
    let pixels = bytes.get(offset..offset.checked_add(len)?)?;
    Some(Bitmap {
        width,
        height,
        top_down: signed_height < 0,
        stride,
        layout,
        pixels,
        prefix,
    })
}

/// Keep required palettes and masks but don't allocate for optimization tables
/// or trailing HGLOBAL slack. The owned copy is itself a valid packed DIB.
pub(crate) fn copy_packed(bytes: &[u8], require_v5: bool) -> Option<Vec<u8>> {
    let image = parse(bytes, require_v5)?;
    let mut copy = Vec::new();
    copy.try_reserve_exact(image.prefix.len() + image.pixels.len())
        .ok()?;
    copy.extend_from_slice(image.prefix);
    if !matches!(image.layout, Layout::Indexed { .. }) {
        copy[32..40].fill(0);
    }
    copy.extend_from_slice(image.pixels);
    Some(copy)
}

#[derive(Default)]
pub(super) struct PngOutput(pub(super) Vec<u8>);

impl Write for PngOutput {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_PNG_BYTES - self.0.len() {
            return Err(io::Error::other("PNG exceeds clipboard limit"));
        }
        let needed = self.0.len() + bytes.len();
        if needed > self.0.capacity() {
            // Vec's default doubling can exceed the payload cap on the final chunk.
            let capacity = needed.next_power_of_two().min(MAX_PNG_BYTES);
            self.0
                .try_reserve_exact(capacity - self.0.len())
                .map_err(io::Error::other)?;
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) enum Conversion {
    Png(Vec<u8>),
    Unsupported,
}

pub(crate) fn to_png(bytes: &[u8], require_v5: bool) -> Option<Conversion> {
    let image = parse(bytes, require_v5)?;
    if matches!(image.layout, Layout::UnsupportedMasks) {
        return Some(Conversion::Unsupported);
    }
    let mut out = PngOutput::default();
    let mut encoder = png::Encoder::new(&mut out, image.width, image.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_compression(png::Compression::Fastest);
    let mut writer = encoder.write_header().ok()?;
    let mut stream = writer.stream_writer().ok()?;
    // Stream one scanline at a time: the input can already occupy 64 MiB.
    let mut row = vec![0; image.width as usize * 4];
    for y in 0..image.height {
        let source_y = if image.top_down {
            y
        } else {
            image.height - 1 - y
        };
        let start = source_y as usize * image.stride;
        let source = &image.pixels[start..start + image.stride];
        image.layout.convert(source, &mut row)?;
        stream.write_all(&row).ok()?;
    }
    stream.finish().ok()?;
    writer.finish().ok()?;
    Some(Conversion::Png(out.0))
}

/// Keep the original PNG for alpha-aware readers. Older DIB readers get a
/// bottom-up 24-bit first frame composited over white, with zeroed padding.
pub(crate) fn from_png(data: &[u8]) -> ContractResult<Vec<u8>> {
    let mut dib = Vec::new();
    decode(data, |frame, pixels| {
        let stride = (frame.width as usize * 3).next_multiple_of(4);
        let size = stride * frame.height as usize;
        dib.try_reserve_exact(INFO + size)
            .map_err(|_| invalid_png())?;
        dib.resize(INFO + size, 0);
        dib[..4].copy_from_slice(&(INFO as u32).to_le_bytes());
        dib[4..8].copy_from_slice(&frame.width.to_le_bytes());
        dib[8..12].copy_from_slice(&frame.height.to_le_bytes());
        dib[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib[14..16].copy_from_slice(&24u16.to_le_bytes());
        dib[20..24].copy_from_slice(&(size as u32).to_le_bytes());
        let channels = frame.color_type.samples();
        for (src, dst) in pixels
            .chunks_exact(frame.line_size)
            .zip(dib[INFO..].rchunks_exact_mut(stride))
        {
            for (pixel, bgr) in src
                .chunks_exact(channels)
                .zip(dst.as_chunks_mut::<3>().0.iter_mut())
            {
                let [r, g, b, a] = pixel_rgba(frame.color_type, pixel)?;
                bgr.copy_from_slice(&[b, g, r].map(|c| {
                    let alpha = u32::from(a);
                    ((u32::from(c) * alpha + 255 * (255 - alpha) + 127) / 255) as u8
                }));
            }
        }
        Ok(())
    })?;
    Ok(dib)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoded_bytes_and_capacity_are_bounded_during_writes() {
        let mut out = PngOutput::default();
        let block = [0; 4097];
        while out.0.len() < MAX_PNG_BYTES {
            let n = block.len().min(MAX_PNG_BYTES - out.0.len());
            out.write_all(&block[..n]).unwrap();
        }
        assert!(out.write_all(&[1]).is_err());
        assert_eq!(out.0.len(), MAX_PNG_BYTES);
        assert!(out.0.capacity() <= MAX_PNG_BYTES);
    }

    #[test]
    fn incompressible_bitmap_stops_at_the_png_limit() {
        // The packed input is in bounds, but nine MiB of synthetic noise won't
        // fit the eight MiB PNG budget. Exercise the encoder's actual error path.
        let mut bytes = vec![0u8; INFO + 2048 * 1536 * 3];
        bytes[0] = INFO as u8;
        bytes[4..8].copy_from_slice(&2048u32.to_le_bytes());
        bytes[8..12].copy_from_slice(&1536u32.to_le_bytes());
        bytes[12] = 1;
        bytes[14] = 24;
        let mut state = 1u32;
        for chunk in bytes[INFO..].as_chunks_mut::<4>().0 {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            chunk.copy_from_slice(&state.to_le_bytes());
        }
        assert_eq!(
            copy_packed(&bytes, false).map(|data| data.len()),
            Some(bytes.len())
        );
        assert!(to_png(&bytes, false).is_none());
    }

    #[test]
    fn bitfields_and_rgb_ignore_reserved_bytes_and_hglobal_slack() {
        for (compression, masks, pixel) in [
            (0, vec![], [30, 20, 10, 0]),
            (3, vec![0xff0000u32, 0xff00, 0xff], [30, 20, 10, 55]),
            (3, vec![0xffu32, 0xff00, 0xff0000], [10, 20, 30, 99]),
        ] {
            let mut bytes = vec![0; INFO];
            bytes[0] = INFO as u8;
            bytes[4] = 1;
            bytes[8] = 1;
            bytes[12] = 1;
            bytes[14] = 32;
            bytes[16] = compression;
            bytes.extend(masks.into_iter().flat_map(u32::to_le_bytes));
            bytes.extend(pixel);
            let expected = bytes.len();
            bytes.extend([0xee; 8]);
            assert_eq!(
                copy_packed(&bytes, false).map(|data| data.len()),
                Some(expected)
            );
            let Some(Conversion::Png(png)) = to_png(&bytes, false) else {
                panic!("expected PNG");
            };
            decode(&png, |_, data| {
                assert_eq!(data, [10, 20, 30, 255]);
                Ok(())
            })
            .unwrap();
        }
    }

    #[test]
    fn locked_copy_omits_optimization_table_but_keeps_masks_pixels_and_required_palette() {
        let mut bytes = vec![0; INFO];
        bytes[0] = INFO as u8;
        bytes[4] = 1;
        bytes[8] = 1;
        bytes[12] = 1;
        bytes[14] = 16;
        bytes[16] = 3;
        bytes.extend(
            [0xf800u32, 0x07e0, 0x001f]
                .into_iter()
                .flat_map(u32::to_le_bytes),
        );
        let prefix = bytes.clone();
        bytes[32..36].copy_from_slice(&65536u32.to_le_bytes());
        bytes[36] = 1;
        bytes.resize(bytes.len() + 65536 * 4, 0xee);
        bytes.extend_from_slice(&[0, 0xf8, 0, 0]);
        let packed = copy_packed(&bytes, false).unwrap();
        assert_eq!(&packed[..52], prefix);
        assert_eq!(&packed[52..], [0, 0xf8, 0, 0]);
        assert!(matches!(to_png(&packed, false), Some(Conversion::Png(_))));
        bytes.extend_from_slice(&[0; 4]);
        bytes[32..36].copy_from_slice(&65537u32.to_le_bytes());
        assert!(copy_packed(&bytes, false).is_none());

        let mut indexed = prefix[..40].to_vec();
        indexed[14] = 8;
        indexed[16] = 0;
        indexed[32] = 1;
        indexed.extend_from_slice(&[3, 2, 1, 0, 0, 0, 0, 0]);
        assert_eq!(copy_packed(&indexed, false), Some(indexed));
    }

    #[test]
    fn compatibility_copy_flattens_alpha_over_white_and_zeros_padding() {
        let mut png = Vec::new();
        let mut encoder = png::Encoder::new(&mut png, 1, 2);
        encoder.set_color(png::ColorType::Rgba);
        let mut writer = encoder.write_header().unwrap();
        writer
            .write_image_data(&[9, 8, 7, 0, 255, 0, 0, 128])
            .unwrap();
        writer.finish().unwrap();
        let dib = from_png(&png).unwrap();
        assert_eq!(copy_packed(&dib, false).map(|data| data.len()), Some(48));
        assert_eq!(&dib[40..], [127, 127, 255, 0, 255, 255, 255, 0]);
    }
}
