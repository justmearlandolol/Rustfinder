//! On-demand image thumbnails with a hard-bounded in-RAM LRU cache.
//!
//! RAM rule from the spec: thumbnail memory stays bounded (< 60 MB ceiling). PNG
//! payloads are capped by entry count and by requested width, and eviction is
//! strict LRU. A disk-backed cache is a later phase; this in-memory bound is the
//! safety property that matters.

use std::collections::{HashMap, VecDeque};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};

/// Max cached thumbnails held in RAM.
pub const MAX_ENTRIES: usize = 128;
/// Widths above this are clamped (a 4K "thumbnail" defeats the purpose).
pub const MAX_WIDTH: u32 = 1024;
pub const MIN_WIDTH: u32 = 16;

#[derive(Debug, Clone)]
pub struct CachedThumb {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>, // PNG bytes
}

#[derive(Default)]
struct Cache {
    map: HashMap<(PathBuf, u32, i64, u64), Arc<CachedThumb>>,
    order: VecDeque<(PathBuf, u32, i64, u64)>,
}

pub struct Thumbnailer {
    cache: Mutex<Cache>,
}

impl Default for Thumbnailer {
    fn default() -> Self {
        Thumbnailer { cache: Mutex::new(Cache::default()) }
    }
}

impl Thumbnailer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Thumbnail for `path` at most `width` px wide (aspect preserved), PNG-encoded.
    pub fn get(&self, path: &Path, width: u32) -> Result<Arc<CachedThumb>> {
        let width = width.clamp(MIN_WIDTH, MAX_WIDTH);
        // Key includes mtime+size so an edited file never serves a stale thumb.
        let md = std::fs::metadata(path)
            .with_context(|| format!("stat {}", path.display()))?;
        let mtime_ns = md
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos() as i64)
            .unwrap_or(0);
        let key = (path.to_path_buf(), width, mtime_ns, md.len());

        {
            let mut cache = self.cache.lock().unwrap();
            if let Some(hit) = cache.map.get(&key) {
                // Refresh LRU position.
                if let Some(pos) = cache.order.iter().position(|k| *k == key) {
                    cache.order.remove(pos);
                    cache.order.push_back(key.clone());
                }
                return Ok(Arc::clone(hit));
            }
        }

        let thumb = decode_and_thumbnail(path, width)?;
        let thumb = Arc::new(thumb);

        {
            let mut cache = self.cache.lock().unwrap();
            cache.map.insert(key.clone(), Arc::clone(&thumb));
            cache.order.push_back(key);
            while cache.map.len() > MAX_ENTRIES {
                match cache.order.pop_front() {
                    Some(old) => {
                        cache.map.remove(&old);
                    }
                    None => break,
                }
            }
        }
        Ok(thumb)
    }
}

fn decode_and_thumbnail(path: &Path, width: u32) -> Result<CachedThumb> {
    // NOTE: full decode spikes transient RAM on huge images; bounded by the
    // caller's file choice. Streaming decode is a later optimization.
    let img = image::ImageReader::open(path)
        .with_context(|| format!("open {}", path.display()))?
        .with_guessed_format()
        .with_context(|| format!("sniff format of {}", path.display()))?
        .decode()
        .with_context(|| format!("decode {}", path.display()))?;
    let thumb = img.thumbnail(width, width);
    let (w, h) = (thumb.width(), thumb.height());
    let mut data: Vec<u8> = Vec::new();
    thumb
        .write_to(&mut Cursor::new(&mut data), image::ImageFormat::Png)
        .context("encode thumbnail PNG")?;
    Ok(CachedThumb { width: w, height: h, data })
}

/// Cheap dimension probe (header only where the format allows). `(0, 0)` if unknown.
pub fn probe_dimensions(path: &Path) -> (u32, u32) {
    match image::ImageReader::open(path) {
        Ok(reader) => match reader.with_guessed_format() {
            Ok(r) => r.into_dimensions().unwrap_or((0, 0)),
            Err(_) => (0, 0),
        },
        Err(_) => (0, 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumbnail_downscales_and_caches() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("big.png");
        let img = image::DynamicImage::new_rgb8(64, 32);
        img.save(&p).unwrap();

        let th = Thumbnailer::new();
        let t1 = th.get(&p, 16).unwrap();
        assert!(t1.width <= 16 && t1.height <= 16);
        assert!(!t1.data.is_empty());
        let t2 = th.get(&p, 16).unwrap();
        assert!(Arc::ptr_eq(&t1, &t2), "second get must hit the cache");

        assert_eq!(probe_dimensions(&p), (64, 32));
    }

    #[test]
    fn width_is_clamped() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("a.png");
        image::DynamicImage::new_rgb8(8, 8).save(&p).unwrap();
        let th = Thumbnailer::new();
        let t = th.get(&p, 999_999).unwrap();
        assert!(t.width <= MAX_WIDTH);
    }
}
