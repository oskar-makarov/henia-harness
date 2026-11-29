//! The pixels of a shot: PNG in and out, for the contrast rule and for cropping a window out
//! of a screen shot.

use std::io::Cursor;

/// An RGB image, 3 bytes a pixel, rows top to bottom.
#[derive(Debug, Clone, PartialEq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

impl Image {
    pub fn decode(png_bytes: &[u8]) -> Result<Image, String> {
        let mut decoder = png::Decoder::new(Cursor::new(png_bytes));
        decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        let mut reader = decoder
            .read_info()
            .map_err(|e| format!("The shot is not a PNG: {e}"))?;
        let size = reader
            .output_buffer_size()
            .ok_or("The shot is too large to read.")?;
        let mut buf = vec![0u8; size];
        let info = reader
            .next_frame(&mut buf)
            .map_err(|e| format!("The shot cannot be read: {e}"))?;
        let channels = match info.color_type {
            png::ColorType::Grayscale => 1,
            png::ColorType::GrayscaleAlpha => 2,
            png::ColorType::Rgb => 3,
            png::ColorType::Rgba => 4,
            png::ColorType::Indexed => return Err("The shot has an unexpected palette.".into()),
        };
        let (w, h) = (info.width as usize, info.height as usize);
        let mut rgb = Vec::with_capacity(w * h * 3);
        for y in 0..h {
            let row = &buf[y * info.line_size..y * info.line_size + w * channels];
            for px in row.chunks_exact(channels) {
                match channels {
                    1 | 2 => rgb.extend_from_slice(&[px[0], px[0], px[0]]),
                    _ => rgb.extend_from_slice(&px[..3]),
                }
            }
        }
        Ok(Image {
            width: info.width,
            height: info.height,
            rgb,
        })
    }

    pub fn encode(&self) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, self.width, self.height);
            encoder.set_color(png::ColorType::Rgb);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
            writer
                .write_image_data(&self.rgb)
                .map_err(|e| e.to_string())?;
        }
        Ok(out)
    }

    pub fn pixel(&self, x: u32, y: u32) -> [u8; 3] {
        let i = (y as usize * self.width as usize + x as usize) * 3;
        [self.rgb[i], self.rgb[i + 1], self.rgb[i + 2]]
    }

    /// A part of the image, clamped to it.
    pub fn crop(&self, x: i64, y: i64, width: i64, height: i64) -> Image {
        let x0 = x.clamp(0, self.width as i64) as u32;
        let y0 = y.clamp(0, self.height as i64) as u32;
        let x1 = (x + width).clamp(0, self.width as i64) as u32;
        let y1 = (y + height).clamp(0, self.height as i64) as u32;
        let (w, h) = (x1.saturating_sub(x0), y1.saturating_sub(y0));
        let mut rgb = Vec::with_capacity(w as usize * h as usize * 3);
        for row in y0..y1 {
            let start = (row as usize * self.width as usize + x0 as usize) * 3;
            rgb.extend_from_slice(&self.rgb[start..start + w as usize * 3]);
        }
        Image {
            width: w,
            height: h,
            rgb,
        }
    }
}

/// The width and height of a PNG, from its header alone.
pub fn png_size(png_bytes: &[u8]) -> Option<(u32, u32)> {
    if png_bytes.len() < 24 || &png_bytes[..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let w = u32::from_be_bytes(png_bytes[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(png_bytes[20..24].try_into().ok()?);
    Some((w, h))
}

/// WCAG relative luminance of an sRGB color.
pub fn luminance(c: [u8; 3]) -> f64 {
    let ch = |v: u8| {
        let s = f64::from(v) / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * ch(c[0]) + 0.7152 * ch(c[1]) + 0.0722 * ch(c[2])
}

/// WCAG contrast ratio of two colors, from 1 to 21.
pub fn contrast(a: [u8; 3], b: [u8; 3]) -> f64 {
    let (x, y) = (luminance(a), luminance(b));
    let (hi, lo) = if x > y { (x, y) } else { (y, x) };
    (hi + 0.05) / (lo + 0.05)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn solid(width: u32, height: u32, color: [u8; 3]) -> Image {
        Image {
            width,
            height,
            rgb: color
                .iter()
                .copied()
                .cycle()
                .take((width * height * 3) as usize)
                .collect(),
        }
    }

    pub fn paint(img: &mut Image, x: u32, y: u32, w: u32, h: u32, color: [u8; 3]) {
        for row in y..(y + h).min(img.height) {
            for col in x..(x + w).min(img.width) {
                let i = ((row * img.width + col) * 3) as usize;
                img.rgb[i..i + 3].copy_from_slice(&color);
            }
        }
    }

    #[test]
    fn a_png_goes_round_and_crops() {
        let mut img = solid(20, 10, [255, 255, 255]);
        paint(&mut img, 5, 2, 4, 3, [10, 20, 30]);
        let bytes = img.encode().unwrap();
        assert_eq!(png_size(&bytes), Some((20, 10)));
        let back = Image::decode(&bytes).unwrap();
        assert_eq!(back, img);
        let part = back.crop(4, 1, 6, 5);
        assert_eq!((part.width, part.height), (6, 5));
        assert_eq!(part.pixel(1, 1), [10, 20, 30]);
        assert_eq!(part.pixel(0, 0), [255, 255, 255]);
        assert_eq!(back.crop(18, 8, 10, 10).width, 2);
    }

    #[test]
    fn contrast_matches_wcag() {
        assert!((contrast([0, 0, 0], [255, 255, 255]) - 21.0).abs() < 0.01);
        assert!((contrast([118, 118, 118], [255, 255, 255]) - 4.54).abs() < 0.01);
        assert!((contrast([1, 2, 3], [1, 2, 3]) - 1.0).abs() < 1e-9);
    }
}
