use crate::config::AppConfig;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, RgbaImage};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub const CUSTOM: usize = 3;
const MAX_EDGE: u32 = 2560;

pub fn cache_path() -> PathBuf {
    AppConfig::config_path().with_file_name("studio-wallpaper.png")
}

// Keep only a display-sized copy. No source path or photo metadata is persisted.
pub fn load(source: &Path, save_to: Option<&Path>) -> Result<RgbaImage, String> {
    let mut reader = ImageReader::open(source)
        .and_then(|r| r.with_guessed_format())
        .map_err(|_| "无法打开背景图片")?;
    if !matches!(
        reader.format(),
        Some(ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP)
    ) {
        return Err("请使用 PNG、JPG 或 WebP 图片".into());
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    limits.max_alloc = Some(224 * 1024 * 1024);
    reader.limits(limits);
    let invalid = "图片损坏或分辨率过高，请换一张";
    let mut decoder = reader.into_decoder().map_err(|_| invalid)?;
    if decoder.total_bytes() > 224 * 1024 * 1024 {
        return Err(invalid.into());
    }
    let orientation = decoder.orientation().ok();
    let mut im = DynamicImage::from_decoder(decoder).map_err(|_| invalid)?;
    if let Some(o) = orientation {
        im.apply_orientation(o);
    }
    if im.width().max(im.height()) > MAX_EDGE {
        im = im.thumbnail(MAX_EDGE, MAX_EDGE);
    }
    let pixels = im.into_rgba8();
    if let Some(dest) = save_to {
        let tmp = dest.with_extension(format!("{}.tmp", std::process::id()));
        let save = || -> image::ImageResult<()> {
            if let Some(dir) = dest.parent() {
                fs::create_dir_all(dir)?;
            }
            pixels.save_with_format(&tmp, ImageFormat::Png)?;
            fs::rename(&tmp, dest)?;
            Ok(())
        };
        if save().is_err() {
            let _ = fs::remove_file(&tmp);
            return Err("无法保存自定义背景，请检查可用空间及文件权限".into());
        }
    }
    Ok(pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wallpaper_copy_survives_move_and_bad_replacement() {
        let dir = std::env::temp_dir().join(format!(
            "vigil-bg-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_micros()
        ));
        fs::create_dir(&dir).unwrap();
        let source = dir.join("自选图片.png");
        let cache = dir.join("profile").join("custom.png");
        RgbaImage::from_pixel(5120, 640, image::Rgba([1, 7, 31, 255]))
            .save(&source)
            .unwrap();
        let expected = load(&source, Some(&cache)).unwrap();
        assert_eq!(expected.dimensions(), (2560, 320));
        assert_eq!(image::image_dimensions(&source).unwrap(), (5120, 640));
        fs::rename(&source, dir.join("moved.png")).unwrap();
        assert_eq!(load(&cache, None).unwrap(), expected);
        fs::write(&source, b"not a photo").unwrap();
        assert!(load(&source, Some(&cache)).is_err());
        assert_eq!(load(&cache, None).unwrap(), expected);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn wallpaper_supported_formats() {
        let dir = std::env::temp_dir().join(format!(
            "vigil-formats-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_micros()
        ));
        fs::create_dir(&dir).unwrap();
        for ext in ["jpg", "png", "webp"] {
            let path = dir.join(format!("test.{ext}"));
            image::RgbImage::new(32, 16).save(&path).unwrap();
            assert_eq!(load(&path, None).unwrap().dimensions(), (32, 16));
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
