//! Image preparation for compose attachments.
//!
//! Decode → optionally downscale → re-encode JPEG → return bytes +
//! dimensions. Targets Bluesky's per-blob limit (~1MB).
//!
//! We always re-encode to JPEG q=85 for simplicity: most photos already
//! are JPEG, the quality loss is imperceptible at this setting, and we
//! don't have to deal with format-specific cap juggling. PNG users who
//! want pixel-perfect transparency post elsewhere.

use anyhow::{Context, Result};
use base64::Engine;
use image::imageops::FilterType;
use image::{ImageDecoder, ImageEncoder, ImageReader};
use std::path::Path;

/// Bluesky's uploadBlob hard limit is 1,000,000 bytes. We aim for
/// ~960KB so a small amount of metadata / multipart wrapping never
/// pushes us over.
const MAX_BYTES: usize = 960 * 1024;
/// Longest-edge cap before downscaling. Bsky AppView re-thumbnails
/// anyway; sending much bigger just burns upload bandwidth.
const MAX_DIM: u32 = 2000;
const JPEG_QUALITY: u8 = 85;
const THUMB_DIM: u32 = 320;

#[derive(Clone, Debug, PartialEq)]
pub struct PreparedImage {
    /// JPEG bytes ready for uploadBlob.
    pub bytes: bytes::Bytes,
    pub mime: String,
    pub width: u32,
    pub height: u32,
    /// Small JPEG (≤320px on longest edge) as a base64 data URI suitable
    /// for an `<img src>` thumbnail in the compose UI.
    pub thumb_data_uri: String,
}

/// Read + prepare an image from disk for upload.
pub fn prepare_from_path(path: &Path) -> Result<PreparedImage> {
    let is_heic = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("heic"));
    if is_heic {
        return prepare_from_image(decode(&heic_to_jpeg(path)?)?);
    }
    let data = std::fs::read(path).with_context(|| format!("opening {}", path.display()))?;
    prepare_from_image(decode(&data).with_context(|| format!("decoding {}", path.display()))?)
}

/// Decode, turning the picture the way the camera was held. Phones store
/// that as an EXIF tag, which re-encoding drops.
fn decode(data: &[u8]) -> Result<image::DynamicImage> {
    let mut decoder = ImageReader::new(std::io::Cursor::new(data))
        .with_guessed_format()?
        .into_decoder()?;
    let orientation = decoder.orientation()?;
    let mut img = image::DynamicImage::from_decoder(decoder)?;
    img.apply_orientation(orientation);
    Ok(img)
}

/// iPhone photos are HEIC, which the `image` crate can't read; macOS
/// ships a converter.
#[cfg(target_os = "macos")]
fn heic_to_jpeg(path: &Path) -> Result<Vec<u8>> {
    let path = path.canonicalize()?;
    let out = std::env::temp_dir().join(format!("smooblue-{}.jpg", uuid::Uuid::new_v4()));
    let run = std::process::Command::new("/usr/bin/sips")
        .args(["-s", "format", "jpeg"])
        .arg(&path)
        .arg("--out")
        .arg(&out)
        .output()
        .context("running sips")?;
    let data = std::fs::read(&out);
    let _ = std::fs::remove_file(&out);
    anyhow::ensure!(run.status.success(), "couldn't convert this HEIC photo");
    data.context("couldn't convert this HEIC photo")
}

#[cfg(not(target_os = "macos"))]
fn heic_to_jpeg(_: &Path) -> Result<Vec<u8>> {
    anyhow::bail!("HEIC photos aren't supported on this system; convert to JPEG first")
}

/// Same as [`prepare_from_path`] but takes an already-decoded image.
pub fn prepare_from_image(img: image::DynamicImage) -> Result<PreparedImage> {
    let mut current = if img.width().max(img.height()) > MAX_DIM {
        downscale_to_max(&img, MAX_DIM)
    } else {
        img
    };

    let mut quality = JPEG_QUALITY;
    let mut bytes = encode_jpeg(&current, quality)?;

    // If still over the cap, step quality down first, then downscale 25%
    // per round once quality floors. Five passes is plenty.
    for _ in 0..5 {
        if bytes.len() <= MAX_BYTES {
            break;
        }
        if quality > 65 {
            quality = quality.saturating_sub(10);
        } else {
            let new_dim = ((current.width().max(current.height()) as f32) * 0.75) as u32;
            current = downscale_to_max(&current, new_dim.max(640));
        }
        bytes = encode_jpeg(&current, quality)?;
    }

    let thumb = downscale_to_max(&current, THUMB_DIM);
    let thumb_bytes = encode_jpeg(&thumb, 75)?;
    let thumb_data_uri = format!(
        "data:image/jpeg;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&thumb_bytes)
    );

    Ok(PreparedImage {
        bytes: bytes.into(),
        mime: "image/jpeg".into(),
        width: current.width(),
        height: current.height(),
        thumb_data_uri,
    })
}

fn downscale_to_max(img: &image::DynamicImage, max_dim: u32) -> image::DynamicImage {
    let (w, h) = (img.width(), img.height());
    if w <= max_dim && h <= max_dim {
        return img.clone();
    }
    let scale = max_dim as f32 / w.max(h) as f32;
    let nw = ((w as f32) * scale).round().max(1.0) as u32;
    let nh = ((h as f32) * scale).round().max(1.0) as u32;
    img.resize(nw, nh, FilterType::Lanczos3)
}

fn encode_jpeg(img: &image::DynamicImage, quality: u8) -> Result<Vec<u8>> {
    // JPEG has no transparency; lay see-through areas over white rather
    // than exposing whatever colour (usually black) sits underneath.
    let rgb = if img.color().has_alpha() {
        let rgba = img.to_rgba8();
        image::RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
            let [r, g, b, a] = rgba.get_pixel(x, y).0;
            let over = |c: u8| ((c as u32 * a as u32 + 255 * (255 - a as u32)) / 255) as u8;
            image::Rgb([over(r), over(g), over(b)])
        })
    } else {
        img.to_rgb8()
    };
    let mut buf = Vec::with_capacity(64 * 1024);
    let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, quality);
    encoder
        .write_image(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
        )
        .context("encoding jpeg")?;
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    fn synth(w: u32, h: u32) -> image::DynamicImage {
        let mut img = RgbImage::new(w, h);
        for y in 0..h {
            for x in 0..w {
                img.put_pixel(
                    x,
                    y,
                    Rgb([
                        ((x * 7) % 255) as u8,
                        ((y * 11) % 255) as u8,
                        ((x + y) % 255) as u8,
                    ]),
                );
            }
        }
        image::DynamicImage::ImageRgb8(img)
    }

    #[test]
    fn transparent_areas_become_white() {
        let img = image::DynamicImage::ImageRgba8(image::RgbaImage::new(32, 32));
        let out = prepare_from_image(img).unwrap();
        let px = decode(&out.bytes).unwrap().to_rgb8().get_pixel(16, 16).0;
        assert!(px.iter().all(|c| *c > 250), "{px:?}");
    }

    #[test]
    fn exif_rotation_is_applied() {
        let jpeg = encode_jpeg(&synth(40, 20), 90).unwrap();
        // APP1 with one IFD entry: Orientation (0x0112) = 6, rotate 90.
        let mut exif = b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01".to_vec();
        exif.extend([0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, 6, 0, 0, 0, 0, 0, 0]);
        let mut rotated = jpeg[..2].to_vec();
        rotated.extend([0xFF, 0xE1]);
        rotated.extend(((exif.len() + 2) as u16).to_be_bytes());
        rotated.extend(&exif);
        rotated.extend(&jpeg[2..]);
        let img = decode(&rotated).unwrap();
        assert_eq!((img.width(), img.height()), (20, 40));
    }

    #[test]
    fn prepare_downscales_oversize_images() {
        let huge = synth(4096, 3072);
        let prepped = prepare_from_image(huge).unwrap();
        assert!(prepped.width <= MAX_DIM);
        assert!(prepped.height <= MAX_DIM);
        assert!(
            prepped.bytes.len() <= MAX_BYTES,
            "got {} bytes",
            prepped.bytes.len()
        );
        assert_eq!(prepped.mime, "image/jpeg");
        assert!(prepped
            .thumb_data_uri
            .starts_with("data:image/jpeg;base64,"));
    }

    #[test]
    fn prepare_preserves_small_images() {
        let small = synth(800, 600);
        let prepped = prepare_from_image(small).unwrap();
        assert_eq!(prepped.width, 800);
        assert_eq!(prepped.height, 600);
        assert!(prepped.bytes.len() <= MAX_BYTES);
    }
}
