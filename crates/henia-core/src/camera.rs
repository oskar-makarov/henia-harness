//! The camera: a webcam, or a phone used as one. Only single shots or a short burst on
//! the agent's request, each allowed by the user; nothing records in the background, and
//! the shots stay in the session's folder until the model the user chose reads them.

use std::path::{Path, PathBuf};
use std::time::Duration;

use henia_protocol::CaptureShot;
use image::{imageops::FilterType, RgbImage};

use crate::now_ms;

/// The longest side of a shot as saved: enough to read an LED or a small display, small
/// enough for the model.
const MAX_SIDE: u32 = 1600;
pub const MAX_SHOTS: u32 = 8;

#[derive(Debug, Clone, PartialEq)]
pub struct CameraInfo {
    pub index: u32,
    pub name: String,
    pub detail: String,
}

/// A part of the frame, each value a fraction of the width or height (0 to 1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Crop {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Crop {
    pub fn checked(self) -> Result<Self, String> {
        let ok = |v: f64| (0.0..=1.0).contains(&v);
        if ok(self.x)
            && ok(self.y)
            && self.width > 0.01
            && self.height > 0.01
            && self.x + self.width <= 1.0001
            && self.y + self.height <= 1.0001
        {
            Ok(self)
        } else {
            Err(
                "crop takes x, y, width and height as fractions of the frame (0 to 1), \
                 inside it: {x:0.25, y:0.25, width:0.5, height:0.5} is the middle."
                    .into(),
            )
        }
    }

    /// The pixels of this part in a frame of `w` by `h`.
    pub fn pixels(self, w: u32, h: u32) -> (u32, u32, u32, u32) {
        let x = ((self.x * w as f64) as u32).min(w.saturating_sub(1));
        let y = ((self.y * h as f64) as u32).min(h.saturating_sub(1));
        let cw = ((self.width * w as f64).round() as u32).clamp(1, w - x);
        let ch = ((self.height * h as f64).round() as u32).clamp(1, h - y);
        (x, y, cw, ch)
    }
}

/// Crops and scales a frame and saves it as a PNG.
pub fn save(
    frame: RgbImage,
    crop: Option<Crop>,
    path: &Path,
    at: u64,
) -> Result<CaptureShot, String> {
    let mut frame = frame;
    if let Some(crop) = crop {
        let (x, y, w, h) = crop.pixels(frame.width(), frame.height());
        frame = image::imageops::crop_imm(&frame, x, y, w, h).to_image();
    }
    let (w, h) = (frame.width(), frame.height());
    if w.max(h) > MAX_SIDE {
        let scale = MAX_SIDE as f64 / w.max(h) as f64;
        frame = image::imageops::resize(
            &frame,
            ((w as f64 * scale).round() as u32).max(1),
            ((h as f64 * scale).round() as u32).max(1),
            FilterType::Triangle,
        );
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    frame
        .save_with_format(path, image::ImageFormat::Png)
        .map_err(|e| format!("Cannot save the shot: {e}"))?;
    Ok(CaptureShot {
        path: path.display().to_string(),
        width: frame.width(),
        height: frame.height(),
        at,
    })
}

const NO_CAMERA: &str = "No camera found. Plug in a webcam, or use a phone as one (an app \
     like Iriun, DroidCam or Camo, with its PC part running), then list the cameras again.";

/// The cameras the system sees. One in an error state (a phone app not running) is left
/// out by the system itself.
pub async fn list() -> Result<Vec<CameraInfo>, String> {
    tokio::task::spawn_blocking(|| {
        let cameras = nokhwa::query(nokhwa::utils::ApiBackend::Auto)
            .map_err(|e| format!("Cannot list cameras: {e}"))?;
        Ok(cameras
            .into_iter()
            .enumerate()
            .map(|(i, c)| CameraInfo {
                index: match c.index() {
                    nokhwa::utils::CameraIndex::Index(n) => *n,
                    _ => i as u32,
                },
                name: c.human_name(),
                detail: c.description().to_string(),
            })
            .collect())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Takes `count` shots `interval` apart from camera `index` and saves them in `folder`.
/// The camera is on only for this: opened, a few frames dropped while it adjusts its
/// exposure, the shots, closed.
pub async fn capture(
    index: u32,
    count: u32,
    interval: Duration,
    crop: Option<Crop>,
    folder: PathBuf,
) -> Result<(String, Vec<CaptureShot>), String> {
    let count = count.clamp(1, MAX_SHOTS);
    tokio::task::spawn_blocking(move || {
        use nokhwa::pixel_format::RgbFormat;
        use nokhwa::utils::{CameraIndex, RequestedFormat, RequestedFormatType};
        let cameras = nokhwa::query(nokhwa::utils::ApiBackend::Auto).unwrap_or_default();
        if cameras.is_empty() {
            return Err(NO_CAMERA.to_string());
        }
        let name = cameras
            .iter()
            .find(|c| matches!(c.index(), CameraIndex::Index(n) if *n == index))
            .map(|c| c.human_name())
            .ok_or_else(|| {
                format!(
                    "There is no camera {index}. The cameras: {}.",
                    cameras
                        .iter()
                        .map(|c| format!("{} {}", c.index(), c.human_name()))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })?;
        let format =
            RequestedFormat::new::<RgbFormat>(RequestedFormatType::AbsoluteHighestResolution);
        let mut camera = nokhwa::Camera::new(CameraIndex::Index(index), format)
            .map_err(|e| format!("Cannot open {name}: {e}. Another app may be using it."))?;
        camera
            .open_stream()
            .map_err(|e| format!("Cannot start {name}: {e}. Another app may be using it."))?;
        let result = (|| {
            // The first frames are dark while the camera sets its exposure.
            for _ in 0..6 {
                let _ = camera.frame();
            }
            let stamp = now_ms();
            let mut shots = Vec::new();
            for n in 0..count {
                if n > 0 {
                    std::thread::sleep(interval);
                }
                let frame = camera
                    .frame()
                    .map_err(|e| format!("{name} gave no frame: {e}"))?;
                let image = frame
                    .decode_image::<RgbFormat>()
                    .map_err(|e| format!("Cannot read the frame of {name}: {e}"))?;
                let path = folder.join(format!("shot-{stamp}-{}.png", n + 1));
                shots.push(save(image, crop, &path, now_ms())?);
            }
            Ok(shots)
        })();
        let _ = camera.stop_stream();
        result.map(|shots| (name, shots))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crops_and_scales_a_frame() {
        let dir = tempfile::tempdir().unwrap();
        let mut frame = RgbImage::new(4000, 2000);
        // A red square in the middle.
        for x in 1800..2200 {
            for y in 800..1200 {
                frame.put_pixel(x, y, image::Rgb([255, 0, 0]));
            }
        }
        let whole = save(frame.clone(), None, &dir.path().join("a.png"), 1).unwrap();
        assert_eq!((whole.width, whole.height), (1600, 800));
        let crop = Crop {
            x: 0.45,
            y: 0.4,
            width: 0.1,
            height: 0.2,
        }
        .checked()
        .unwrap();
        assert_eq!(crop.pixels(4000, 2000), (1800, 800, 400, 400));
        let part = save(frame, Some(crop), &dir.path().join("b.png"), 2).unwrap();
        assert_eq!((part.width, part.height), (400, 400));
        let back = image::open(&part.path).unwrap().to_rgb8();
        assert_eq!(back.get_pixel(200, 200), &image::Rgb([255, 0, 0]));
        assert!(Crop {
            x: 0.8,
            y: 0.0,
            width: 0.5,
            height: 0.5
        }
        .checked()
        .is_err());
        assert!(Crop {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.5
        }
        .checked()
        .is_err());
    }
}
