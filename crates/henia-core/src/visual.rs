//! Visual regression: `visual_baseline` captures a project's key screens, `visual_compare`
//! captures them again and finds what changed. A screen is a route shown at a window size,
//! in a color scheme and an optional locale, the same targets as `app_view`.
//!
//! The comparison is a pixel diff in the YIQ color space with a tolerance for anti-aliasing
//! (the way pixelmatch does it), grouped into regions of a minimum size, with the elements
//! under each region. Capturing goes through [`Driver`], so a native driver can take the
//! web one's place.
//!
//! Baselines belong to the original project (a copy shares them), outside the repository
//! in Henia's data by default, or in `.henia/baselines` when the user chooses. Every compare
//! run keeps its shots apart, so accepting takes exactly what the user saw.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use futures_util::future::BoxFuture;
use henia_protocol::{
    AppTheme, ToolResult, UiRect, VisualMode, VisualRegion, VisualScreen, VisualState, VisualTarget,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const BASELINE: &str = "visual_baseline";
pub const COMPARE: &str = "visual_compare";
/// The project's list of key screens.
pub const SCREENS_FILE: &str = ".henia/screens.json";
/// Baselines kept in the repository.
pub const REPO_DIR: &str = ".henia/baselines";
/// Shots in one call at most.
const MAX_SHOTS: usize = 24;
/// Routes found by looking at the code or the page, at most.
const MAX_ROUTES: usize = 6;
/// Compare runs kept per project.
const KEEP_RUNS: usize = 30;

// ---------------------------------------------------------------------------------------
// Images

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    /// RGBA, row by row.
    pub rgba: Vec<u8>,
}

impl Image {
    pub fn new(width: u32, height: u32, color: [u8; 4]) -> Self {
        Self {
            width,
            height,
            rgba: color.repeat((width * height) as usize),
        }
    }

    fn at(&self, x: u32, y: u32) -> usize {
        ((y * self.width + x) * 4) as usize
    }

    pub fn put(&mut self, x: u32, y: u32, color: [u8; 4]) {
        if x < self.width && y < self.height {
            let i = self.at(x, y);
            self.rgba[i..i + 4].copy_from_slice(&color);
        }
    }

    pub fn fill(&mut self, x: u32, y: u32, width: u32, height: u32, color: [u8; 4]) {
        for yy in y..(y + height).min(self.height) {
            for xx in x..(x + width).min(self.width) {
                self.put(xx, yy, color);
            }
        }
    }
}

/// Shots are at most 4000 pixels a side; a baseline file may claim anything.
const MAX_SIDE: u32 = 8000;

pub fn decode(bytes: &[u8]) -> Result<Image, String> {
    let limits = png::Limits {
        bytes: (MAX_SIDE as usize) * (MAX_SIDE as usize) * 4,
    };
    let mut decoder = png::Decoder::new_with_limits(std::io::Cursor::new(bytes), limits);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(|e| format!("Not a PNG: {e}"))?;
    // Measured before anything is allocated: a baseline in the repository can claim any size.
    let (width, height) = (reader.info().width, reader.info().height);
    if width > MAX_SIDE || height > MAX_SIDE {
        return Err(format!(
            "The image is {width}x{height}: at most {MAX_SIDE} pixels a side."
        ));
    }
    let size = reader
        .output_buffer_size()
        .filter(|&n| n <= (MAX_SIDE as usize) * (MAX_SIDE as usize) * 4)
        .ok_or("The PNG is too large.")?;
    let mut buf = vec![0; size];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| format!("The PNG cannot be read: {e}"))?;
    let data = &buf[..info.buffer_size()];
    let pixels = (info.width * info.height) as usize;
    let rgba = match info.color_type {
        png::ColorType::Rgba => data.to_vec(),
        png::ColorType::Rgb => data
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        png::ColorType::Grayscale => data.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::GrayscaleAlpha => data
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        png::ColorType::Indexed => return Err("An indexed PNG was not expanded.".into()),
    };
    if rgba.len() != pixels * 4 {
        return Err("The PNG has an unexpected size.".into());
    }
    Ok(Image {
        width: info.width,
        height: info.height,
        rgba,
    })
}

pub fn encode(image: &Image) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, image.width, image.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
        writer
            .write_image_data(&image.rgba)
            .map_err(|e| e.to_string())?;
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------
// The pixel diff

#[derive(Debug, Clone, Copy)]
pub struct Options {
    /// From 0 to 1: how different two colors may be and still count as the same. 0.1 is
    /// pixelmatch's default.
    pub threshold: f64,
    /// A region with fewer changed pixels is noise.
    pub min_pixels: u32,
    /// Changes closer than this, in pixels, are one region.
    pub gap: u32,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            threshold: 0.1,
            min_pixels: 12,
            gap: 8,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Diff {
    /// Changed pixels that are not anti-aliasing.
    pub changed: u32,
    /// Pixels that differ only by anti-aliasing.
    pub antialiased: u32,
    /// Each region's box and changed pixels, largest first.
    pub regions: Vec<(UiRect, u32)>,
    /// Width and height compared: the larger of the two images.
    pub width: u32,
    pub height: u32,
    /// Changed pixels, row by row.
    pub mask: Vec<bool>,
}

fn blend(c: f64, a: f64) -> f64 {
    255.0 + (c - 255.0) * a
}

fn yiq(p: &[u8]) -> (f64, f64, f64) {
    let a = f64::from(p[3]) / 255.0;
    let (r, g, b) = if p[3] < 255 {
        (
            blend(f64::from(p[0]), a),
            blend(f64::from(p[1]), a),
            blend(f64::from(p[2]), a),
        )
    } else {
        (f64::from(p[0]), f64::from(p[1]), f64::from(p[2]))
    };
    (
        r * 0.298_895_31 + g * 0.586_622_47 + b * 0.114_482_23,
        r * 0.595_977_99 - g * 0.274_176_10 - b * 0.321_801_89,
        r * 0.211_470_17 - g * 0.522_617_11 + b * 0.311_146_94,
    )
}

/// The squared YIQ distance, negative when the first is brighter; only the brightness
/// difference with `y_only`.
fn delta(a: &[u8], b: &[u8], y_only: bool) -> f64 {
    if a == b {
        return 0.0;
    }
    let (y1, i1, q1) = yiq(a);
    let (y2, i2, q2) = yiq(b);
    let y = y1 - y2;
    if y_only {
        return y;
    }
    let (i, q) = (i1 - i2, q1 - q2);
    let d = 0.5053 * y * y + 0.299 * i * i + 0.1957 * q * q;
    if y1 > y2 {
        -d
    } else {
        d
    }
}

fn pixel(img: &Image, x: u32, y: u32) -> &[u8] {
    let i = img.at(x, y);
    &img.rgba[i..i + 4]
}

fn neighbours(img: &Image, x: u32, y: u32) -> (u32, u32, u32, u32, u32) {
    let x0 = x.saturating_sub(1);
    let y0 = y.saturating_sub(1);
    let x2 = (x + 1).min(img.width - 1);
    let y2 = (y + 1).min(img.height - 1);
    let edge = u32::from(x == x0 || x == x2 || y == y0 || y == y2);
    (x0, y0, x2, y2, edge)
}

/// More than two neighbours of exactly the same color.
fn many_siblings(img: &Image, x: u32, y: u32) -> bool {
    let (x0, y0, x2, y2, mut same) = neighbours(img, x, y);
    let here = pixel(img, x, y);
    for xx in x0..=x2 {
        for yy in y0..=y2 {
            if (xx, yy) == (x, y) {
                continue;
            }
            if pixel(img, xx, yy) == here {
                same += 1;
                if same > 2 {
                    return true;
                }
            }
        }
    }
    false
}

/// Whether the pixel looks like the soft edge of a shape: between its darkest and its
/// brightest neighbours, which are plain areas in both images.
fn antialiased(img: &Image, x: u32, y: u32, other: &Image) -> bool {
    let (x0, y0, x2, y2, mut zeroes) = neighbours(img, x, y);
    let here = pixel(img, x, y);
    let (mut min, mut max) = (0.0_f64, 0.0_f64);
    let (mut min_at, mut max_at) = (None, None);
    for xx in x0..=x2 {
        for yy in y0..=y2 {
            if (xx, yy) == (x, y) {
                continue;
            }
            let d = delta(here, pixel(img, xx, yy), true);
            if d == 0.0 {
                zeroes += 1;
                if zeroes > 2 {
                    return false;
                }
            } else if d < min {
                min = d;
                min_at = Some((xx, yy));
            } else if d > max {
                max = d;
                max_at = Some((xx, yy));
            }
        }
    }
    let (Some((mx, my)), Some((nx, ny))) = (min_at, max_at) else {
        return false;
    };
    let plain = |(px, py): (u32, u32)| {
        px < other.width
            && py < other.height
            && many_siblings(img, px, py)
            && many_siblings(other, px, py)
    };
    plain((mx, my)) || plain((nx, ny))
}

/// Compares two shots. Pixels outside the smaller one count as changed.
pub fn diff(before: &Image, after: &Image, opts: Options) -> Diff {
    let width = before.width.max(after.width);
    let height = before.height.max(after.height);
    let max_delta = 35_215.0 * opts.threshold * opts.threshold;
    let mut mask = vec![false; (width * height) as usize];
    let (mut changed, mut antialiased_count) = (0u32, 0u32);
    for y in 0..height {
        for x in 0..width {
            let inside = x < before.width.min(after.width) && y < before.height.min(after.height);
            let differs = if inside {
                let d = delta(pixel(before, x, y), pixel(after, x, y), false);
                if d.abs() <= max_delta {
                    false
                } else if antialiased(before, x, y, after) || antialiased(after, x, y, before) {
                    antialiased_count += 1;
                    false
                } else {
                    true
                }
            } else {
                true
            };
            if differs {
                mask[(y * width + x) as usize] = true;
                changed += 1;
            }
        }
    }
    let regions = regions(&mask, width, height, opts);
    Diff {
        changed,
        antialiased: antialiased_count,
        regions,
        width,
        height,
        mask,
    }
}

/// Groups changed pixels into boxes: cells of `gap` pixels, joined when they touch, then
/// boxes that overlap or nearly touch joined again. Boxes under `min_pixels` are dropped.
/// A box of changed pixels: left, top, right, bottom and how many.
type Found = (u32, u32, u32, u32, u32);

pub fn regions(mask: &[bool], width: u32, height: u32, opts: Options) -> Vec<(UiRect, u32)> {
    let cell = opts.gap.max(1);
    let (cw, ch) = (width.div_ceil(cell), height.div_ceil(cell));
    // Changed pixels and their box in each cell.
    let mut cells: Vec<Option<Found>> = vec![None; (cw * ch) as usize];
    for y in 0..height {
        for x in 0..width {
            if !mask[(y * width + x) as usize] {
                continue;
            }
            let c = &mut cells[((y / cell) * cw + x / cell) as usize];
            *c = Some(match *c {
                None => (x, y, x, y, 1),
                Some((x0, y0, x1, y1, n)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y), n + 1),
            });
        }
    }
    let mut seen = vec![false; cells.len()];
    let mut boxes: Vec<Found> = Vec::new();
    for start in 0..cells.len() {
        if seen[start] || cells[start].is_none() {
            continue;
        }
        seen[start] = true;
        let mut stack = vec![start];
        let mut acc: Option<Found> = None;
        while let Some(i) = stack.pop() {
            let Some((x0, y0, x1, y1, n)) = cells[i] else {
                continue;
            };
            acc = Some(match acc {
                None => (x0, y0, x1, y1, n),
                Some((a0, b0, a1, b1, m)) => {
                    (a0.min(x0), b0.min(y0), a1.max(x1), b1.max(y1), m + n)
                }
            });
            let (cx, cy) = (i as u32 % cw, i as u32 / cw);
            for dy in -1i64..=1 {
                for dx in -1i64..=1 {
                    let (nx, ny) = (i64::from(cx) + dx, i64::from(cy) + dy);
                    if nx < 0 || ny < 0 || nx >= i64::from(cw) || ny >= i64::from(ch) {
                        continue;
                    }
                    let j = (ny as u32 * cw + nx as u32) as usize;
                    if !seen[j] && cells[j].is_some() {
                        seen[j] = true;
                        stack.push(j);
                    }
                }
            }
        }
        if let Some(found) = acc {
            boxes.push(found);
        }
    }
    // Boxes that overlap or are closer than the gap are one change.
    let near = |a: &Found, b: &Found| {
        let g = opts.gap;
        a.0 <= b.2 + g && b.0 <= a.2 + g && a.1 <= b.3 + g && b.1 <= a.3 + g
    };
    loop {
        let mut merged = false;
        'outer: for i in 0..boxes.len() {
            for j in i + 1..boxes.len() {
                if near(&boxes[i], &boxes[j]) {
                    let b = boxes.remove(j);
                    let a = &mut boxes[i];
                    *a = (
                        a.0.min(b.0),
                        a.1.min(b.1),
                        a.2.max(b.2),
                        a.3.max(b.3),
                        a.4 + b.4,
                    );
                    merged = true;
                    break 'outer;
                }
            }
        }
        if !merged {
            break;
        }
    }
    let mut out: Vec<(UiRect, u32)> = boxes
        .into_iter()
        .filter(|b| b.4 >= opts.min_pixels)
        .map(|(x0, y0, x1, y1, n)| {
            (
                UiRect {
                    x: f64::from(x0),
                    y: f64::from(y0),
                    width: f64::from(x1 - x0 + 1),
                    height: f64::from(y1 - y0 + 1),
                },
                n,
            )
        })
        .collect();
    out.sort_by_key(|r| std::cmp::Reverse(r.1));
    out.truncate(20);
    out
}

/// The new shot faded, its changed pixels in red and each region outlined.
pub fn diff_image(after: &Image, diff: &Diff) -> Image {
    let mut out = Image::new(diff.width, diff.height, [255, 255, 255, 255]);
    for y in 0..diff.height {
        for x in 0..diff.width {
            let i = out.at(x, y);
            if diff.mask[(y * diff.width + x) as usize] {
                out.rgba[i..i + 4].copy_from_slice(&[230, 40, 70, 255]);
            } else if x < after.width && y < after.height {
                let p = pixel(after, x, y);
                let gray =
                    (f64::from(p[0]) * 0.3 + f64::from(p[1]) * 0.59 + f64::from(p[2]) * 0.11) as u8;
                // A light gray picture of the page, so the red stands out.
                let faded = 255 - ((255 - u32::from(gray)) * 30 / 100) as u8;
                out.rgba[i..i + 4].copy_from_slice(&[faded, faded, faded, 255]);
            }
        }
    }
    for (rect, _) in &diff.regions {
        let (x0, y0) = (rect.x as u32, rect.y as u32);
        let (w, h) = (rect.width as u32, rect.height as u32);
        let pad = 3;
        let (bx, by) = (x0.saturating_sub(pad), y0.saturating_sub(pad));
        let (bw, bh) = (w + pad * 2, h + pad * 2);
        let color = [214, 20, 140, 255];
        out.fill(bx, by, bw, 2, color);
        out.fill(bx, (by + bh).saturating_sub(2), bw, 2, color);
        out.fill(bx, by, 2, bh, color);
        out.fill((bx + bw).saturating_sub(2), by, 2, bh, color);
    }
    out
}

// ---------------------------------------------------------------------------------------
// Screens

/// A screen's file name: route, size, theme and locale.
pub fn key(target: &VisualTarget) -> String {
    let route = route_of(&target.url).unwrap_or_else(|| target.name.clone());
    let mut name: String = route
        .trim_matches('/')
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    while name.contains("--") {
        name = name.replace("--", "-");
    }
    let name = name.trim_matches('-');
    let name = if name.is_empty() { "home" } else { name };
    let theme = match target.theme {
        AppTheme::Light => "light",
        AppTheme::Dark => "dark",
    };
    let mut out = format!("{name}_{}x{}_{theme}", target.width, target.height);
    if let Some(locale) = &target.locale {
        out.push('_');
        out.extend(
            locale
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-'),
        );
    }
    out
}

/// The path, query and fragment of a URL: `/settings?tab=a`.
fn route_of(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let at = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let route = &rest[at..];
    Some(if route.is_empty() {
        "/".into()
    } else {
        route.into()
    })
}

fn safe_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

/// `.henia/screens.json`.
#[derive(Debug, Default, Deserialize)]
pub struct ScreensFile {
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub sizes: Vec<String>,
    #[serde(default)]
    pub themes: Vec<String>,
    #[serde(default)]
    pub locale: Option<String>,
    #[serde(default)]
    pub screens: Vec<ScreenSpec>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ScreenSpec {
    #[serde(default)]
    pub name: Option<String>,
    /// A path on the app (`/settings`) or a whole address on its origin.
    #[serde(default, alias = "url", alias = "path")]
    pub route: Option<String>,
    #[serde(default)]
    pub sizes: Vec<String>,
    #[serde(default)]
    pub themes: Vec<String>,
    #[serde(default)]
    pub locale: Option<String>,
}

pub fn screens_file(project: &Path) -> Result<Option<ScreensFile>, String> {
    let Ok(text) = std::fs::read_to_string(project.join(SCREENS_FILE)) else {
        return Ok(None);
    };
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|e| format!("{SCREENS_FILE} cannot be read: {e}"))
}

/// Routes the app's code names: React Router and Vue Router paths, Next.js `app` and
/// `pages`, SvelteKit `routes`. Routes with parameters are left out.
pub fn discover_routes(project: &Path) -> Vec<String> {
    static PATH: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let path_re = PATH.get_or_init(|| {
        regex::Regex::new(r#"\bpath\s*[:=]\s*\{?\s*["'`](/[A-Za-z0-9_\-/]*)["'`]"#).unwrap()
    });
    let mut found = BTreeSet::new();
    found.insert("/".to_string());
    let walker = ignore::WalkBuilder::new(project)
        .hidden(true)
        .max_depth(Some(8))
        .build();
    for entry in walker.flatten().take(5000) {
        let path = entry.path();
        let Ok(rel) = path.strip_prefix(project) else {
            continue;
        };
        let rel = rel.to_string_lossy().replace('\\', "/");
        if rel.contains("node_modules/") || rel.contains("/dist/") || rel.contains("/target/") {
            continue;
        }
        let ext = rel.rsplit('.').next().unwrap_or_default();
        if !matches!(ext, "tsx" | "ts" | "jsx" | "js" | "vue" | "svelte") {
            continue;
        }
        // File system routes.
        let fs_route = |dir: &str, page: &[&str]| -> Option<String> {
            let at = rel.find(dir)?;
            let tail = &rel[at + dir.len()..];
            let (folder, file) = tail.rsplit_once('/').unwrap_or(("", tail));
            let stem = file.rsplit_once('.').map(|(s, _)| s).unwrap_or(file);
            let route = if page.contains(&stem) {
                folder.to_string()
            } else if page.is_empty() {
                if stem == "index" {
                    folder.to_string()
                } else if folder.is_empty() {
                    stem.to_string()
                } else {
                    format!("{folder}/{stem}")
                }
            } else {
                return None;
            };
            // Route groups `(name)` take no part of the address.
            let parts: Vec<&str> = route
                .split('/')
                .filter(|p| !p.is_empty() && !(p.starts_with('(') && p.ends_with(')')))
                .collect();
            Some(format!("/{}", parts.join("/")))
        };
        let from_fs =
            if rel.starts_with("app/") || rel.contains("/app/") && rel.contains("src/app/") {
                fs_route("app/", &["page"])
            } else if (rel.starts_with("pages/") || rel.starts_with("src/pages/"))
                && !rel.contains("/api/")
                && !rel.contains("/_")
            {
                fs_route("pages/", &[])
            } else if rel.contains("src/routes/") {
                fs_route("src/routes/", &["+page"])
            } else {
                None
            };
        if let Some(route) = from_fs {
            found.insert(route);
            continue;
        }
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        if text.len() > 400_000 {
            continue;
        }
        for cap in path_re.captures_iter(&text) {
            found.insert(cap[1].to_string());
        }
    }
    let mut out: Vec<String> = found
        .into_iter()
        .filter(|r| !r.contains([':', '[', '*']))
        .map(|r| {
            if r.len() > 1 {
                r.trim_end_matches('/').to_string()
            } else {
                r
            }
        })
        .collect();
    out.dedup();
    // The home page first, then the shortest.
    out.sort_by_key(|r| (r != "/", r.len(), r.clone()));
    out.truncate(MAX_ROUTES);
    out
}

/// A route or address on the app's origin. Any other origin is refused: the user allowed
/// this one app.
pub fn address(origin: &str, route: &str) -> Result<String, String> {
    let route = route.trim();
    if route.contains("://") {
        if crate::browser::origin(route).as_deref() != Some(origin) {
            return Err(format!(
                "{route} is not on the app's origin {origin}: visual checks stay on the open app."
            ));
        }
        return Ok(route.to_string());
    }
    let route = if route.starts_with('/') {
        route.to_string()
    } else {
        format!("/{route}")
    };
    Ok(format!("{origin}{route}"))
}

/// Every route at every size and theme.
pub fn targets(
    origin: &str,
    specs: &[ScreenSpec],
    sizes: &[(u32, u32)],
    themes: &[AppTheme],
    locale: Option<&str>,
) -> Result<Vec<VisualTarget>, String> {
    let mut out = Vec::new();
    for spec in specs {
        let route = spec.route.clone().unwrap_or_else(|| "/".into());
        let url = address(origin, &route)?;
        let mut own_sizes = Vec::new();
        for size in &spec.sizes {
            own_sizes.push(crate::app_eyes::parse_size(size)?);
        }
        let mut own_themes = Vec::new();
        for theme in &spec.themes {
            own_themes.push(crate::app_eyes::parse_theme(theme)?);
        }
        let name = spec.name.clone().unwrap_or_else(|| route.clone());
        for &(width, height) in if own_sizes.is_empty() {
            sizes
        } else {
            &own_sizes
        } {
            for &theme in if own_themes.is_empty() {
                themes
            } else {
                &own_themes
            } {
                out.push(VisualTarget {
                    name: name.clone(),
                    url: url.clone(),
                    width,
                    height,
                    theme,
                    locale: spec
                        .locale
                        .clone()
                        .or_else(|| locale.map(str::to_string))
                        .filter(|l| !l.is_empty()),
                });
            }
        }
    }
    let mut seen = BTreeSet::new();
    out.retain(|t| seen.insert(key(t)));
    if out.len() > MAX_SHOTS {
        return Err(format!(
            "{} shots asked for, at most {MAX_SHOTS} at a time: fewer screens, sizes or themes.",
            out.len()
        ));
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------
// Storage

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Manifest {
    screens: Vec<Entry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    key: String,
    target: VisualTarget,
    #[serde(default)]
    captured_at: u64,
}

/// Where a project's baselines and runs are.
#[derive(Debug, Clone)]
pub struct Store {
    pub project: String,
    pub in_repo: bool,
    pub baselines: PathBuf,
    pub runs: PathBuf,
}

impl Store {
    /// The original project's store: a copy shares its baselines.
    pub fn of(data_dir: &Path, project: &str, in_repo: bool) -> Self {
        let origin = crate::workspace::origin_of(project).unwrap_or_else(|| project.to_string());
        let id = crate::rules::sha256(&origin.to_lowercase().replace('\\', "/"));
        let home = data_dir.join("visual").join(&id[..16]);
        let baselines = if in_repo {
            Path::new(&origin).join(REPO_DIR)
        } else {
            home.join("baseline")
        };
        Self {
            project: origin,
            in_repo,
            baselines,
            runs: home.join("runs"),
        }
    }

    fn manifest(&self) -> Manifest {
        std::fs::read_to_string(self.baselines.join("manifest.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    /// The baseline folder, made if needed. In the repository it must be a real folder
    /// inside the project: a link out of it is refused, so nothing is written elsewhere.
    fn ready(&self) -> Result<(), String> {
        if self.in_repo {
            let mut at = PathBuf::from(&self.project);
            for part in [".henia", "baselines"] {
                at.push(part);
                if at
                    .symlink_metadata()
                    .is_ok_and(|m| m.file_type().is_symlink())
                {
                    return Err(format!(
                        "{} is a link: baselines are not written through it.",
                        at.display()
                    ));
                }
            }
        }
        std::fs::create_dir_all(&self.baselines).map_err(|e| e.to_string())?;
        if self.in_repo {
            let real = self.baselines.canonicalize().map_err(|e| e.to_string())?;
            let root = Path::new(&self.project)
                .canonicalize()
                .map_err(|e| e.to_string())?;
            if !real.starts_with(root) {
                return Err("The baseline folder is outside the project.".into());
            }
        }
        Ok(())
    }

    /// Writes a file of the baseline folder: into a new file next to it, then renamed over
    /// the old name, so a link put in its place is replaced and never followed.
    fn put(&self, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
        self.ready()?;
        let target = self.baselines.join(name);
        let temp = self.baselines.join(format!(".{}.tmp", crate::new_id()));
        std::fs::write(&temp, bytes).map_err(|e| e.to_string())?;
        if target
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_symlink())
        {
            let _ = std::fs::remove_file(&target);
        }
        std::fs::rename(&temp, &target).map_err(|e| {
            let _ = std::fs::remove_file(&temp);
            e.to_string()
        })?;
        Ok(target)
    }

    fn save_manifest(&self, manifest: &Manifest) -> Result<(), String> {
        let text = serde_json::to_string_pretty(manifest).map_err(|e| e.to_string())?;
        self.put("manifest.json", text.as_bytes()).map(|_| ())
    }

    /// The screens that have a baseline.
    pub fn baselined(&self) -> Vec<VisualTarget> {
        self.manifest()
            .screens
            .into_iter()
            .filter(|e| self.baselines.join(format!("{}.png", e.key)).is_file())
            .map(|e| e.target)
            .collect()
    }

    fn run_dir(&self, run_id: &str) -> Result<PathBuf, String> {
        if !safe_name(run_id) {
            return Err("Not a run of visual_compare.".into());
        }
        Ok(self.runs.join(run_id))
    }

    fn new_run(&self) -> Result<(String, PathBuf), String> {
        let id = format!(
            "{}-{}",
            chrono::Utc::now().format("%Y%m%d%H%M%S"),
            &crate::new_id()[..8]
        );
        let dir = self.run_dir(&id)?;
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        // Old runs go.
        if let Ok(read) = std::fs::read_dir(&self.runs) {
            let mut runs: Vec<PathBuf> = read.flatten().map(|e| e.path()).collect();
            runs.sort();
            while runs.len() > KEEP_RUNS {
                let old = runs.remove(0);
                let _ = std::fs::remove_dir_all(old);
            }
        }
        Ok((id, dir))
    }

    /// Makes shots of a run the baseline of their screens: the given keys, or every new and
    /// changed one.
    pub fn accept(&self, run_id: &str, keys: &[String]) -> Result<Vec<String>, String> {
        let dir = self.run_dir(run_id)?;
        let run: Vec<VisualScreen> = std::fs::read_to_string(dir.join("run.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .ok_or("This run of visual_compare is no longer kept.")?;
        let mut manifest = self.manifest();
        let mut accepted = Vec::new();
        for screen in run {
            let wanted = if keys.is_empty() {
                matches!(screen.state, VisualState::Changed | VisualState::New)
            } else {
                keys.contains(&screen.key)
            };
            if !wanted || !safe_name(&screen.key) {
                continue;
            }
            let shot = dir.join(format!("{}.png", screen.key));
            if !shot.is_file() {
                continue;
            }
            let bytes = std::fs::read(&shot).map_err(|e| e.to_string())?;
            self.put(&format!("{}.png", screen.key), &bytes)?;
            manifest.screens.retain(|e| e.key != screen.key);
            manifest.screens.push(Entry {
                key: screen.key.clone(),
                target: screen.target.clone(),
                captured_at: now_ms(),
            });
            accepted.push(screen.key);
        }
        if keys.iter().any(|k| !accepted.contains(k)) {
            return Err("Some of these screens are not in the run.".into());
        }
        self.save_manifest(&manifest)?;
        Ok(accepted)
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------------------
// Capturing

/// What visual checks need from whatever shows the app: a shot of a screen and the
/// elements under some boxes of the last shot. The web eyes are one; a native driver can
/// be another.
pub trait Driver: Send + Sync {
    /// Shows the target (address, size, theme, locale) and returns a PNG of it.
    fn shoot<'a>(&'a self, target: &'a VisualTarget) -> BoxFuture<'a, Result<Vec<u8>, String>>;
    /// For each box, selectors of the smallest elements under it, at most a few.
    fn elements<'a>(
        &'a self,
        rects: &'a [UiRect],
    ) -> BoxFuture<'a, Result<Vec<Vec<String>>, String>>;
}

/// Finds, for each box, the smallest visible elements that overlap it most.
const ELEMENTS: &str = r#"(boxes) => {
  const name = (e) => {
    if (e.id) return '#' + CSS.escape(e.id);
    const tag = e.tagName.toLowerCase();
    const cls = [...e.classList].filter((c) => !/^[0-9]|[:[\]]/.test(c)).slice(0, 2).map((c) => '.' + CSS.escape(c)).join('');
    const parent = e.parentElement;
    if (!parent || parent === document.body || parent === document.documentElement) return tag + cls;
    const pid = parent.id ? '#' + CSS.escape(parent.id) : parent.tagName.toLowerCase() + [...parent.classList].slice(0, 1).map((c) => '.' + CSS.escape(c)).join('');
    return pid + ' > ' + tag + cls;
  };
  const all = [...document.querySelectorAll('body *')].filter((e) => {
    const r = e.getBoundingClientRect();
    if (r.width < 1 || r.height < 1) return false;
    const s = getComputedStyle(e);
    return s.visibility !== 'hidden' && s.display !== 'none' && +s.opacity > 0;
  }).map((e) => ({ e, r: e.getBoundingClientRect() }));
  return boxes.map((b) => {
    const hits = [];
    for (const { e, r } of all) {
      const w = Math.min(r.right, b.x + b.width) - Math.max(r.left, b.x);
      const h = Math.min(r.bottom, b.y + b.height) - Math.max(r.top, b.y);
      if (w <= 0 || h <= 0) continue;
      const area = r.width * r.height;
      if (area > b.width * b.height * 6 + 4000) continue;
      hits.push({ e, area, cover: (w * h) / (b.width * b.height) });
    }
    hits.sort((a, b2) => b2.cover - a.cover || a.area - b2.area);
    const out = [];
    for (const { e } of hits) {
      if (out.some((o) => o.e.contains(e) || e.contains(o.e))) continue;
      out.push({ e });
      if (out.length >= 3) break;
    }
    return out.map(({ e }) => name(e));
  });
}"#;

/// The web eyes as a driver.
pub struct WebDriver<'a>(pub &'a crate::app_eyes::Eyes);

impl Driver for WebDriver<'_> {
    fn shoot<'a>(&'a self, target: &'a VisualTarget) -> BoxFuture<'a, Result<Vec<u8>, String>> {
        Box::pin(async move {
            let eyes = self.0;
            eyes.set_view(crate::app_eyes::View {
                width: target.width,
                height: target.height,
                theme: target.theme,
                locale: target.locale.clone(),
            });
            // Loaded again even when it is already there: the screen as the app builds it
            // now, not as an earlier state left it.
            eyes.navigate(&target.url).await?;
            eyes.shot().await
        })
    }

    fn elements<'a>(
        &'a self,
        rects: &'a [UiRect],
    ) -> BoxFuture<'a, Result<Vec<Vec<String>>, String>> {
        Box::pin(async move {
            let boxes = serde_json::to_string(rects).map_err(|e| e.to_string())?;
            let found = self.0.script(&format!("({ELEMENTS})({boxes})")).await?;
            Ok(serde_json::from_value(found).unwrap_or_default())
        })
    }
}

/// Captures the targets as the new baseline.
pub async fn baseline(
    driver: &dyn Driver,
    store: &Store,
    targets: &[VisualTarget],
) -> Result<ToolResult, String> {
    let (run_id, dir) = store.new_run()?;
    let mut manifest = store.manifest();
    let mut screens = Vec::new();
    for target in targets {
        let key = key(target);
        let mut screen = VisualScreen {
            key: key.clone(),
            target: target.clone(),
            state: VisualState::New,
            baseline_path: None,
            current_path: None,
            diff_path: None,
            changed_percent: 0.0,
            regions: Vec::new(),
            error: None,
        };
        match driver.shoot(target).await {
            Ok(png) => {
                let run_shot = dir.join(format!("{key}.png"));
                std::fs::write(&run_shot, &png).map_err(|e| e.to_string())?;
                let base = store.put(&format!("{key}.png"), &png)?;
                manifest.screens.retain(|e| e.key != key);
                manifest.screens.push(Entry {
                    key: key.clone(),
                    target: target.clone(),
                    captured_at: now_ms(),
                });
                screen.baseline_path = Some(base.display().to_string());
                screen.current_path = Some(run_shot.display().to_string());
            }
            Err(error) => {
                screen.state = VisualState::Failed;
                screen.error = Some(error);
            }
        }
        screens.push(screen);
    }
    store.save_manifest(&manifest)?;
    finish(store, run_id, &dir, VisualMode::Baseline, screens)
}

/// Captures the targets again and compares each with its baseline.
pub async fn compare(
    driver: &dyn Driver,
    store: &Store,
    targets: &[VisualTarget],
    opts: Options,
) -> Result<ToolResult, String> {
    let (run_id, dir) = store.new_run()?;
    let mut screens = Vec::new();
    for target in targets {
        screens.push(compare_one(driver, store, &dir, target, opts).await);
    }
    finish(store, run_id, &dir, VisualMode::Compare, screens)
}

fn finish(
    store: &Store,
    run_id: String,
    dir: &Path,
    mode: VisualMode,
    screens: Vec<VisualScreen>,
) -> Result<ToolResult, String> {
    let text = serde_json::to_string(&screens).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("run.json"), text).map_err(|e| e.to_string())?;
    Ok(ToolResult::Visual {
        mode,
        run_id,
        project: store.project.clone(),
        in_repo: store.in_repo,
        screens,
    })
}

async fn compare_one(
    driver: &dyn Driver,
    store: &Store,
    dir: &Path,
    target: &VisualTarget,
    opts: Options,
) -> VisualScreen {
    let key = key(target);
    let base_path = store.baselines.join(format!("{key}.png"));
    let mut screen = VisualScreen {
        key: key.clone(),
        target: target.clone(),
        state: VisualState::New,
        baseline_path: base_path.is_file().then(|| base_path.display().to_string()),
        current_path: None,
        diff_path: None,
        changed_percent: 0.0,
        regions: Vec::new(),
        error: None,
    };
    let fail = |mut screen: VisualScreen, error: String| {
        screen.state = VisualState::Failed;
        screen.error = Some(error);
        screen
    };
    let png = match driver.shoot(target).await {
        Ok(png) => png,
        Err(error) => return fail(screen, error),
    };
    let shot = dir.join(format!("{key}.png"));
    if let Err(error) = std::fs::write(&shot, &png) {
        return fail(screen, error.to_string());
    }
    screen.current_path = Some(shot.display().to_string());
    let Ok(before_bytes) = std::fs::read(&base_path) else {
        return screen;
    };
    let (before, after) = match (decode(&before_bytes), decode(&png)) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(e), _) | (_, Err(e)) => return fail(screen, e),
    };
    let found = diff(&before, &after, opts);
    if found.regions.is_empty() {
        screen.state = VisualState::Same;
        return screen;
    }
    screen.state = VisualState::Changed;
    screen.changed_percent =
        f64::from(found.changed) * 100.0 / f64::from((found.width * found.height).max(1));
    let rects: Vec<UiRect> = found.regions.iter().map(|(r, _)| *r).collect();
    let elements = driver.elements(&rects).await.unwrap_or_default();
    screen.regions = found
        .regions
        .iter()
        .enumerate()
        .map(|(i, (rect, pixels))| VisualRegion {
            rect: *rect,
            pixels: *pixels,
            elements: elements.get(i).cloned().unwrap_or_default(),
        })
        .collect();
    let diff_path = dir.join(format!("{key}.diff.png"));
    if let Ok(bytes) = encode(&diff_image(&after, &found)) {
        if std::fs::write(&diff_path, bytes).is_ok() {
            screen.diff_path = Some(diff_path.display().to_string());
        }
    }
    screen
}

/// What the model reads.
pub fn model_text(result: &ToolResult) -> String {
    let ToolResult::Visual {
        mode,
        run_id,
        screens,
        in_repo,
        ..
    } = result
    else {
        return String::new();
    };
    let count = |s: VisualState| screens.iter().filter(|x| x.state == s).count();
    let mut out = match mode {
        VisualMode::Baseline => format!(
            "Baseline of {} screens captured{}.",
            screens.len() - count(VisualState::Failed),
            if *in_repo { " in .henia/baselines" } else { "" }
        ),
        VisualMode::Compare => format!(
            "Compared {} screens: {} changed, {} the same, {} without a baseline, {} failed. Run {run_id}.",
            screens.len(),
            count(VisualState::Changed),
            count(VisualState::Same),
            count(VisualState::New),
            count(VisualState::Failed)
        ),
    };
    for s in screens {
        let state = match s.state {
            VisualState::New => "new",
            VisualState::Same => "same",
            VisualState::Changed => "changed",
            VisualState::Failed => "failed",
        };
        out.push_str(&format!("\n- {} [{state}] {}", s.key, s.target.url));
        if s.state == VisualState::Changed {
            out.push_str(&format!(", {:.2}% of pixels", s.changed_percent));
        }
        if let Some(error) = &s.error {
            out.push_str(&format!(": {error}"));
        }
        for r in &s.regions {
            out.push_str(&format!(
                "\n  region @{:.0},{:.0} {:.0}x{:.0} ({} px){}",
                r.rect.x,
                r.rect.y,
                r.rect.width,
                r.rect.height,
                r.pixels,
                if r.elements.is_empty() {
                    String::new()
                } else {
                    format!(": {}", r.elements.join(", "))
                }
            ));
        }
        if let Some(path) = &s.diff_path {
            out.push_str(&format!("\n  diff image: {path}"));
        }
    }
    if *mode == VisualMode::Compare && count(VisualState::Changed) > 0 {
        out.push_str("\nIf a change is intended, tell the user: they accept it as the new baseline in the card.");
    }
    out
}

pub fn baseline_def() -> henia_provider::ToolDef {
    henia_provider::ToolDef {
        name: BASELINE.into(),
        description: "Capture the key screens of the open app as the visual baseline of the project, to compare later with visual_compare. Screens come from `screens` (routes on the app's origin), else from .henia/screens.json, else Henia finds routes in the app's router and links. Each route is shot at each of `sizes` (default 1920x1080 and 1100x720) and `themes` (default light and dark). Open the app with app_open first (the `app` group of load_tools, if it is not on yet).".into(),
        parameters: json!({ "type": "object", "properties": {
            "screens": { "type": "array", "items": { "type": "string" }, "description": "Routes like / or /settings." },
            "sizes": { "type": "array", "items": { "type": "string" } },
            "themes": { "type": "array", "items": { "type": "string", "enum": ["light", "dark"] } },
            "locale": { "type": "string" }
        } }),
    }
}

pub fn compare_def() -> henia_provider::ToolDef {
    henia_provider::ToolDef {
        name: COMPARE.into(),
        description: "Capture the baseline screens of the open app again and compare them pixel by pixel: per screen the changed regions (anti-aliasing ignored, tiny specks dropped), a diff image with the changes outlined, and the elements under each region. Use after a UI change to see what else moved. `screens` narrows it to some routes or screen keys.".into(),
        parameters: json!({ "type": "object", "properties": {
            "screens": { "type": "array", "items": { "type": "string" } }
        } }),
    }
}

/// The parts of the arguments both tools take.
pub fn wanted(args: &Value) -> Vec<String> {
    args["screens"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHITE: [u8; 4] = [255, 255, 255, 255];
    const BLACK: [u8; 4] = [0, 0, 0, 255];

    fn target(url: &str, w: u32, h: u32, theme: AppTheme) -> VisualTarget {
        VisualTarget {
            name: url.into(),
            url: url.into(),
            width: w,
            height: h,
            theme,
            locale: None,
        }
    }

    #[test]
    fn same_images_have_no_regions() {
        let a = Image::new(40, 30, WHITE);
        let d = diff(&a, &a.clone(), Options::default());
        assert_eq!((d.changed, d.regions.len()), (0, 0));
    }

    #[test]
    fn a_moved_box_is_one_region_and_far_changes_are_two() {
        // An icon moved 4 px: its two changed edges are close enough to be one change.
        let mut a = Image::new(200, 120, WHITE);
        a.fill(20, 20, 10, 20, BLACK);
        let mut b = Image::new(200, 120, WHITE);
        b.fill(24, 20, 10, 20, BLACK);
        // Far away, a second change.
        b.fill(150, 90, 20, 10, [0, 120, 255, 255]);
        let d = diff(&a, &b, Options::default());
        assert_eq!(d.regions.len(), 2, "{:?}", d.regions);
        let first = d.regions.iter().find(|(r, _)| r.x < 100.0).unwrap().0;
        assert_eq!(
            (first.x, first.y, first.width, first.height),
            (20.0, 20.0, 14.0, 20.0)
        );
        let second = d.regions.iter().find(|(r, _)| r.x >= 100.0).unwrap();
        assert_eq!(second.1, 200);
    }

    #[test]
    fn specks_are_dropped_and_soft_edges_are_not_changes() {
        let a = Image::new(60, 60, WHITE);
        let mut b = a.clone();
        b.put(10, 10, BLACK);
        b.put(11, 10, BLACK);
        let d = diff(&a, &b, Options::default());
        assert_eq!(d.changed, 2);
        assert!(d.regions.is_empty(), "under the minimum size");
        // A slightly lighter color counts as the same.
        let mut c = a.clone();
        c.fill(0, 0, 60, 60, [250, 250, 250, 255]);
        assert_eq!(diff(&a, &c, Options::default()).changed, 0);
        // An edge pixel between a dark and a light plain area in both: anti-aliasing.
        let mut d1 = Image::new(9, 9, WHITE);
        d1.fill(0, 0, 4, 9, BLACK);
        let mut d2 = d1.clone();
        d2.put(4, 4, [128, 128, 128, 255]);
        let found = diff(&d1, &d2, Options::default());
        assert_eq!((found.changed, found.antialiased), (0, 1));
    }

    #[test]
    fn different_sizes_count_the_extra_area() {
        let a = Image::new(50, 50, WHITE);
        let b = Image::new(50, 60, WHITE);
        let d = diff(&a, &b, Options::default());
        assert_eq!(d.changed, 500);
        assert_eq!(d.regions[0].0.y, 50.0);
    }

    #[test]
    fn png_round_trip_and_diff_image() {
        let mut a = Image::new(30, 20, WHITE);
        a.fill(5, 5, 10, 5, [10, 200, 30, 255]);
        let bytes = encode(&a).unwrap();
        assert_eq!(decode(&bytes).unwrap(), a);
        let d = diff(&Image::new(30, 20, WHITE), &a, Options::default());
        let img = diff_image(&a, &d);
        // Changed pixels are red, the rest faded.
        assert_eq!(
            &img.rgba[img.at(6, 6)..img.at(6, 6) + 4],
            &[230, 40, 70, 255]
        );
        assert_eq!(
            &img.rgba[img.at(25, 18)..img.at(25, 18) + 4],
            &[255, 255, 255, 255]
        );
    }

    #[test]
    fn keys_and_addresses() {
        let t = target(
            "http://localhost:5173/settings/profile?x=1",
            1100,
            720,
            AppTheme::Dark,
        );
        assert_eq!(key(&t), "settings-profile-x-1_1100x720_dark");
        let home = target("http://localhost:5173/", 1920, 1080, AppTheme::Light);
        assert_eq!(key(&home), "home_1920x1080_light");
        assert_eq!(
            address("http://localhost:5173", "settings").unwrap(),
            "http://localhost:5173/settings"
        );
        assert!(address("http://localhost:5173", "https://evil.example/").is_err());
        let all = targets(
            "http://localhost:5173",
            &[
                ScreenSpec {
                    route: Some("/".into()),
                    ..Default::default()
                },
                ScreenSpec {
                    route: Some("/a".into()),
                    themes: vec!["dark".into()],
                    ..Default::default()
                },
            ],
            &[(1920, 1080), (1100, 720)],
            &[AppTheme::Light, AppTheme::Dark],
            Some("ru"),
        )
        .unwrap();
        assert_eq!(all.len(), 6);
        assert!(all.iter().all(|t| t.locale.as_deref() == Some("ru")));
    }

    #[test]
    fn routes_from_the_code() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        std::fs::create_dir_all(src.join("routes/about")).unwrap();
        std::fs::write(
            src.join("App.tsx"),
            r#"<Route path="/settings" element={<S/>}/><Route path="/user/:id"/> const r = [{ path: '/help' }];"#,
        )
        .unwrap();
        std::fs::write(src.join("routes/about/+page.svelte"), "").unwrap();
        let routes = discover_routes(dir.path());
        assert_eq!(routes[0], "/");
        for r in ["/settings", "/help", "/about"] {
            assert!(routes.contains(&r.to_string()), "{routes:?}");
        }
        assert!(!routes.iter().any(|r| r.contains(':')));
    }

    fn fixture(name: &str) -> Image {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/visual")
            .join(name);
        decode(&std::fs::read(path).unwrap()).unwrap()
    }

    #[test]
    fn fixture_shots_anti_aliasing_is_ignored_and_real_changes_are_found() {
        let card = fixture("card.png");
        // The same card with its soft edges smoothed differently, as another renderer would.
        let shifted = diff(&card, &fixture("card-aa.png"), Options::default());
        assert!(shifted.antialiased > 0, "{shifted:?}");
        assert!(shifted.regions.is_empty(), "{:?}", shifted.regions);
        // A button moved down and a badge added: two regions where they are.
        let changed = diff(&card, &fixture("card-changed.png"), Options::default());
        assert_eq!(changed.regions.len(), 2, "{:?}", changed.regions);
        let near = |r: &UiRect, x: f64, y: f64| {
            r.x <= x && x <= r.x + r.width && r.y <= y && y <= r.y + r.height
        };
        assert!(
            changed.regions.iter().any(|(r, _)| near(r, 88.0, 150.0)),
            "the button"
        );
        assert!(
            changed.regions.iter().any(|(r, _)| near(r, 257.0, 46.0)),
            "the badge"
        );
        let img = diff_image(&fixture("card-changed.png"), &changed);
        assert_eq!((img.width, img.height), (320, 200));
    }

    struct Fake {
        frames: std::sync::Mutex<Vec<Image>>,
    }

    impl Driver for Fake {
        fn shoot<'a>(&'a self, _: &'a VisualTarget) -> BoxFuture<'a, Result<Vec<u8>, String>> {
            Box::pin(async move {
                let img = self.frames.lock().unwrap().remove(0);
                encode(&img)
            })
        }
        fn elements<'a>(
            &'a self,
            rects: &'a [UiRect],
        ) -> BoxFuture<'a, Result<Vec<Vec<String>>, String>> {
            Box::pin(async move { Ok(rects.iter().map(|_| vec!["#title".to_string()]).collect()) })
        }
    }

    #[tokio::test]
    async fn baseline_compare_and_accept() {
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let store = Store::of(data.path(), &project.path().display().to_string(), false);
        let t = target("http://localhost:1/", 100, 80, AppTheme::Light);
        let plain = Image::new(100, 80, WHITE);
        let mut moved = plain.clone();
        moved.fill(10, 10, 40, 12, BLACK);
        let fake = Fake {
            frames: std::sync::Mutex::new(vec![plain.clone(), plain.clone(), moved.clone(), moved]),
        };
        baseline(&fake, &store, std::slice::from_ref(&t))
            .await
            .unwrap();
        assert_eq!(store.baselined().len(), 1);

        let same = compare(&fake, &store, std::slice::from_ref(&t), Options::default())
            .await
            .unwrap();
        let ToolResult::Visual { screens, .. } = &same else {
            panic!()
        };
        assert_eq!(screens[0].state, VisualState::Same);

        let changed = compare(&fake, &store, std::slice::from_ref(&t), Options::default())
            .await
            .unwrap();
        let ToolResult::Visual {
            screens, run_id, ..
        } = &changed
        else {
            panic!()
        };
        assert_eq!(screens[0].state, VisualState::Changed);
        assert_eq!(screens[0].regions[0].elements, ["#title"]);
        assert!(screens[0].diff_path.is_some());
        assert!(model_text(&changed).contains("1 changed"));

        // Accepting makes the new shot the baseline: the next compare is the same.
        assert!(store.accept(run_id, &["nope".into()]).is_err());
        assert!(store.accept("../x", &[]).is_err());
        assert_eq!(store.accept(run_id, &[]).unwrap(), [screens[0].key.clone()]);
        let again = compare(&fake, &store, std::slice::from_ref(&t), Options::default())
            .await
            .unwrap();
        let ToolResult::Visual { screens, .. } = &again else {
            panic!()
        };
        assert_eq!(screens[0].state, VisualState::Same);
    }
}
