//! Thumbnail PNGs decoded once into image handles for the preview pane and the result rows.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use cosmic::widget::image::Handle;

use crate::thumbnails::{Rgba, fit_box, fit_within};

/// Decoded thumbnails kept; a 256 px one is about 256 KiB.
const CAPACITY: usize = 64;
/// The longer side of a row's picture: the row's 32 px icon at scale 2.
const ROW_PIXELS: u32 = 64;

/// One file's thumbnail at both sizes it is drawn. The small one keeps a row cheap to redraw.
#[derive(Debug, Clone)]
pub struct Thumb {
    pub pane: Handle,
    pub row: Handle,
}

/// The handles for a thumbnail PNG: decoded on first use and kept while the file is unchanged,
/// so showing the same file again neither reads nor decodes it.
#[derive(Default)]
pub struct ThumbCache {
    handles: HashMap<(PathBuf, SystemTime, u64), Thumb>,
}

impl ThumbCache {
    /// `None` when the file is missing or is not a PNG this can read.
    pub fn thumb(&mut self, png: &Path) -> Option<Thumb> {
        let meta = std::fs::metadata(png).ok()?;
        let key = (png.to_path_buf(), meta.modified().ok()?, meta.len());
        if let Some(h) = self.handles.get(&key) {
            return Some(h.clone());
        }
        let (w, h, rgba) = decode_rgba(png)?;
        let small = fit_within(
            Rgba {
                w,
                h,
                px: rgba.clone(),
            },
            ROW_PIXELS,
        );
        let thumb = Thumb {
            pane: Handle::from_rgba(w, h, rgba),
            row: Handle::from_rgba(small.w, small.h, small.px),
        };
        if self.handles.len() >= CAPACITY {
            self.handles.clear();
        }
        self.handles.insert(key, thumb.clone());
        Some(thumb)
    }
}

/// Pictures kept: a screenful of rows, the pane's, and some to go back to. One is at most
/// about 230 KiB.
const PICTURE_CAPACITY: usize = 24;

/// Copied images' pictures by row key, oldest dropped first.
#[derive(Default)]
pub struct PictureCache {
    entries: VecDeque<(String, Thumb)>,
}

impl PictureCache {
    pub fn get(&self, key: &str) -> Option<Thumb> {
        self.entries
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, h)| h.clone())
    }

    pub fn insert(&mut self, key: String, picture: Thumb) {
        self.entries.retain(|(k, _)| *k != key);
        if self.entries.len() >= PICTURE_CAPACITY {
            self.entries.pop_front();
        }
        self.entries.push_back((key, picture));
    }
}

/// The PNG at `path` decoded once: scaled down to fit `box_w`×`box_h` for the pane, and the
/// row's picture made from that.
/// `None` when the file is missing or not a PNG this can read.
pub fn picture(path: &Path, box_w: u32, box_h: u32) -> Option<Thumb> {
    let (w, h, px) = decode_rgba(path)?;
    let img = fit_box(Rgba { w, h, px }, box_w, box_h);
    let pane = Handle::from_rgba(img.w, img.h, img.px.clone());
    let row = fit_within(img, ROW_PIXELS);
    Some(Thumb {
        pane,
        row: Handle::from_rgba(row.w, row.h, row.px),
    })
}

/// Width, height and RGBA bytes of a PNG of any color type or depth.
fn decode_rgba(path: &Path) -> Option<(u32, u32, Vec<u8>)> {
    let mut decoder = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path).ok()?));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    buf.truncate(info.buffer_size());
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::Rgb => buf
            .chunks_exact(3)
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        png::ColorType::Grayscale => buf.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::GrayscaleAlpha => buf
            .chunks_exact(2)
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        png::ColorType::Indexed => return None,
    };
    Some((info.width, info.height, rgba))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn write_png(path: &Path, w: u32, h: u32, color: png::ColorType, data: &[u8]) {
        let mut enc = png::Encoder::new(std::fs::File::create(path).unwrap(), w, h);
        enc.set_color(color);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().unwrap().write_image_data(data).unwrap();
    }

    #[test]
    fn rgb_and_gray_pixels_come_out_as_opaque_rgba() {
        let dir = TempDir::new().unwrap();
        let rgb = dir.path().join("rgb.png");
        write_png(&rgb, 2, 1, png::ColorType::Rgb, &[10, 20, 30, 40, 50, 60]);
        assert_eq!(
            decode_rgba(&rgb),
            Some((2, 1, vec![10, 20, 30, 255, 40, 50, 60, 255]))
        );
        let gray = dir.path().join("gray.png");
        write_png(&gray, 1, 2, png::ColorType::GrayscaleAlpha, &[7, 100, 9, 0]);
        assert_eq!(
            decode_rgba(&gray),
            Some((1, 2, vec![7, 7, 7, 100, 9, 9, 9, 0]))
        );
    }

    fn dims(h: &Handle) -> (u32, u32) {
        match h {
            Handle::Rgba { width, height, .. } => (*width, *height),
            _ => panic!("not raw pixels"),
        }
    }

    #[test]
    fn a_picture_is_scaled_once_to_the_pane_box_and_never_enlarged() {
        let dir = TempDir::new().unwrap();
        let mut at = |name: &str, w: u32, h: u32| {
            let path = dir.path().join(name);
            write_png(
                &path,
                w,
                h,
                png::ColorType::Rgba,
                &vec![9; (w * h * 4) as usize],
            );
            picture(&path, 340, 170).map(|p| (dims(&p.pane), dims(&p.row)))
        };
        // One decode gives the pane size and the 64 px row size made from it.
        // 1600x900: the height limits (170/900); 706x196: the width limits (340/706).
        assert_eq!(at("a.png", 1600, 900), Some(((302, 170), (64, 36))));
        assert_eq!(at("b.png", 706, 196), Some(((340, 94), (64, 18))));
        assert_eq!(at("c.png", 100, 50), Some(((100, 50), (64, 32))));
        assert_eq!(at("d.png", 40, 20), Some(((40, 20), (40, 20))));
    }

    #[test]
    fn a_broken_or_missing_picture_has_no_handle() {
        let dir = TempDir::new().unwrap();
        let junk = dir.path().join("1.blob");
        std::fs::write(&junk, "not a png").unwrap();
        assert!(picture(&junk, 340, 170).is_none());
        assert!(picture(&dir.path().join("2.blob"), 340, 170).is_none());
    }

    #[test]
    fn the_picture_cache_forgets_the_oldest_past_its_capacity() {
        let mut cache = PictureCache::default();
        let one = Handle::from_rgba(1, 1, vec![0, 0, 0, 255]);
        let pic = Thumb {
            pane: one.clone(),
            row: one,
        };
        for i in 0..=PICTURE_CAPACITY {
            cache.insert(format!("clip:{i}"), pic.clone());
        }
        assert!(cache.get("clip:0").is_none());
        assert!(cache.get("clip:1").is_some());
        assert!(cache.get(&format!("clip:{PICTURE_CAPACITY}")).is_some());
        // Inserting a key again keeps one copy and makes it the newest.
        cache.insert("clip:1".into(), pic.clone());
        cache.insert("clip:new".into(), pic);
        assert!(cache.get("clip:1").is_some());
        assert!(cache.get("clip:2").is_none());
    }

    #[test]
    fn a_missing_or_broken_file_has_no_handle() {
        let dir = TempDir::new().unwrap();
        let mut cache = ThumbCache::default();
        assert!(cache.thumb(&dir.path().join("none.png")).is_none());
        let junk = dir.path().join("junk.png");
        std::fs::write(&junk, "not a png").unwrap();
        assert!(cache.thumb(&junk).is_none());
    }

    #[test]
    fn a_row_gets_a_small_picture_and_the_pane_the_whole_one() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("wide.png");
        write_png(&path, 256, 128, png::ColorType::Rgba, &[9; 256 * 128 * 4]);
        let thumb = ThumbCache::default().thumb(&path).unwrap();
        let size = |h: &Handle| match h {
            Handle::Rgba { width, height, .. } => (*width, *height),
            _ => panic!("not raw pixels"),
        };
        assert_eq!(size(&thumb.row), (64, 32));
        assert_eq!(size(&thumb.pane), (256, 128));
    }

    #[test]
    fn an_unchanged_file_is_decoded_once_and_a_rewritten_one_again() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("t.png");
        write_png(&path, 1, 1, png::ColorType::Rgba, &[1, 2, 3, 4]);
        let mut cache = ThumbCache::default();
        let first = cache.thumb(&path).unwrap().pane;
        assert_eq!(cache.thumb(&path).unwrap().pane.id(), first.id());
        write_png(&path, 2, 1, png::ColorType::Rgba, &[1, 2, 3, 4, 5, 6, 7, 8]);
        assert_ne!(cache.thumb(&path).unwrap().pane.id(), first.id());
    }
}
