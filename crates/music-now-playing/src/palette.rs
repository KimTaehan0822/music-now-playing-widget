//! Widget colors picked from an album cover.

use serde::Serialize;
use std::collections::HashMap;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::core::Result;

/// "#RRGGBB" colors. Text is always readable on `background` (WCAG 4.5:1), `accent` stands out from it (3:1).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Palette {
    pub background: String,
    pub accent: String,
    pub text: String,
}

const SIZE: u32 = 24;

type Rgb = [u8; 3];
const WHITE: Rgb = [255; 3];
const BLACK: Rgb = [0; 3];

impl Palette {
    /// None when the bytes are not an image Windows can read. The calling thread needs COM.
    pub(crate) fn from_image(image: &[u8]) -> Option<Self> {
        if image.is_empty() {
            return None;
        }
        let small = unsafe { shrink(image) }.ok()?;

        // Group similar pixels (top 4 bits per channel) and keep each group's average color, in order of appearance.
        let mut index = HashMap::new();
        let mut groups: Vec<(u32, [u32; 3])> = Vec::new();
        for bgra in small.chunks_exact(4).filter(|p| p[3] >= 128) {
            let c = [bgra[2], bgra[1], bgra[0]];
            let at = *index.entry(c.map(|v| v >> 4)).or_insert_with(|| {
                groups.push((0, [0; 3]));
                groups.len() - 1
            });
            groups[at].0 += 1;
            (0..3).for_each(|i| groups[at].1[i] += c[i] as u32);
        }
        let colors: Vec<(u32, Rgb)> = groups.iter().map(|(n, sum)| (*n, sum.map(|s| (s / n) as u8))).collect();

        let bg = first_max(colors.iter().map(|(n, c)| (*n as f64, *c)))?;
        let picked = first_max(
            colors.iter().filter(|(_, c)| distance(*c, bg) > 60.0).map(|(n, c)| (saturation(*c) * (*n as f64).sqrt(), *c)),
        )
        .unwrap_or(bg);

        // Too close to the background: blend toward white or black (whichever contrasts more) until it stands out.
        let away = if contrast(WHITE, bg) >= contrast(BLACK, bg) { WHITE } else { BLACK };
        let accent = (0..=10).map(|t| mix(picked, away, t as f64 / 10.0)).find(|c| contrast(*c, bg) >= 3.0).unwrap_or(away);

        Some(Self { background: hex(bg), accent: hex(accent), text: hex(away) })
    }
}

/// The image as SIZE x SIZE BGRA pixels, decoded by Windows.
unsafe fn shrink(image: &[u8]) -> Result<Vec<u8>> {
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = wic.CreateStream()?;
        stream.InitializeFromMemory(image)?;
        let frame = wic.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?.GetFrame(0)?;
        let bgra = wic.CreateFormatConverter()?;
        bgra.Initialize(&frame, &GUID_WICPixelFormat32bppBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
        let scaler = wic.CreateBitmapScaler()?;
        scaler.Initialize(&bgra, SIZE, SIZE, WICBitmapInterpolationModeFant)?;
        let mut pixels = vec![0; (SIZE * SIZE * 4) as usize];
        scaler.CopyPixels(std::ptr::null(), SIZE * 4, &mut pixels)?;
        Ok(pixels)
    }
}

fn first_max(items: impl Iterator<Item = (f64, Rgb)>) -> Option<Rgb> {
    items.reduce(|best, x| if x.0 > best.0 { x } else { best }).map(|b| b.1)
}

fn contrast(a: Rgb, b: Rgb) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

fn luminance(c: Rgb) -> f64 {
    let [r, g, b] = c.map(|v| {
        let s = v as f64 / 255.0;
        if s <= 0.03928 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

fn distance(a: Rgb, b: Rgb) -> f64 {
    a.iter().zip(b).map(|(a, b)| (*a as f64 - b as f64).powi(2)).sum::<f64>().sqrt()
}

fn saturation(c: Rgb) -> f64 {
    let (max, min) = (c.into_iter().max().unwrap_or(0), c.into_iter().min().unwrap_or(0));
    if max == 0 { 0.0 } else { (max - min) as f64 / max as f64 }
}

fn mix(a: Rgb, b: Rgb, t: f64) -> Rgb {
    std::array::from_fn(|i| (a[i] as f64 + (b[i] as f64 - a[i] as f64) * t).round_ties_even() as u8)
}

fn hex([r, g, b]: Rgb) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};

    fn rgb(hex: &str) -> Rgb {
        std::array::from_fn(|i| u8::from_str_radix(&hex[1 + i * 2..3 + i * 2], 16).unwrap())
    }

    /// A 24-bit BMP, 64 x 64.
    fn palette(color_at: impl Fn(u32) -> Rgb) -> Palette {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let mut bmp = b"BM".to_vec();
        for v in [54 + 64 * 64 * 3, 0, 54, 40, 64, 64, 1 | 24 << 16, 0, 0, 0, 0, 0, 0u32] {
            bmp.extend(v.to_le_bytes());
        }
        for i in 0..64 * 64 {
            let [r, g, b] = color_at(i % 64);
            bmp.extend([b, g, r]);
        }
        Palette::from_image(&bmp).unwrap()
    }

    #[test]
    fn solid_colors_meet_contrast() {
        for hex in ["#000000", "#FFFFFF", "#808080", "#1DB954", "#FFE600", "#0A1F6B"] {
            let p = palette(|_| rgb(hex));
            assert_eq!(hex, p.background);
            assert!(contrast(rgb(&p.text), rgb(&p.background)) >= 4.5, "{p:?}");
            assert!(contrast(rgb(&p.accent), rgb(&p.background)) >= 3.0, "{p:?}");
        }
    }

    #[test]
    fn background_is_the_larger_area() {
        let p = palette(|x| if x < 48 { rgb("#14204A") } else { rgb("#FF7A00") });
        assert!(distance(rgb(&p.background), rgb("#14204A")) < 30.0, "{p:?}");
        let [r, g, b] = rgb(&p.accent);
        assert!(r > g && g > b, "{p:?}");
    }

    #[test]
    fn text_is_white_on_dark_and_black_on_light() {
        assert_eq!("#FFFFFF", palette(|_| rgb("#101010")).text);
        assert_eq!("#000000", palette(|_| rgb("#F0F0F0")).text);
    }

    #[test]
    fn bad_bytes_give_none() {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        assert_eq!(None, Palette::from_image(&[1, 2, 3]));
        assert_eq!(None, Palette::from_image(&[]));
    }

    #[test]
    fn contrast_known_values() {
        assert!((contrast(BLACK, WHITE) - 21.0).abs() < 0.01);
        assert!((contrast(WHITE, BLACK) - 21.0).abs() < 0.01);
    }
}
