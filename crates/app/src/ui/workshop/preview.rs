//! Bounded preview pixel storage. No full-size `NSImage` representations are retained.
use std::collections::{HashSet, VecDeque};

use objc2_core_foundation::{CFBoolean, CFData, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGRect};
use objc2_core_graphics::CGImage;
use objc2_image_io::{
    CGImageSource, kCGImageSourceCreateThumbnailFromImageAlways, kCGImageSourceCreateThumbnailWithTransform,
    kCGImageSourceShouldCache, kCGImageSourceShouldCacheImmediately, kCGImageSourceThumbnailMaxPixelSize,
};

pub(super) const CACHE_BYTES: usize = 24 * 1_048_576;
pub(super) const CACHE_ENTRIES: usize = 32;
const MAX_CARD_EDGE: u32 = 768;
const MAX_DETAIL_EDGE: u32 = 1024;
const EDGE_STEP: u32 = 128;
// Reject pathological inputs before asking ImageIO to decode. A compressed body cap alone is insufficient.
const SOURCE_EDGE: u32 = 16_384;
const SOURCE_PIXELS: u64 = 24_000_000;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Key {
    pub id: u64,
    pub url: String,
    pub pixels: u32,
}

struct Cached<T> {
    key: Key,
    value: T,
    bytes: usize,
}

pub(super) struct Cache<T> {
    entries: VecDeque<Cached<T>>,
    bytes: usize,
    max_bytes: usize,
    max_entries: usize,
}

impl<T> Cache<T> {
    pub(super) fn new(max_bytes: usize, max_entries: usize) -> Self {
        return Self { entries: VecDeque::new(), bytes: 0, max_bytes, max_entries };
    }

    pub(super) fn contains(&self, key: &Key) -> bool {
        return self.entries.iter().any(|entry| &entry.key == key);
    }

    pub(super) fn get(&mut self, key: &Key) -> Option<&T> {
        let at = self.entries.iter().position(|entry| &entry.key == key)?;
        let entry = self.entries.remove(at)?;
        self.entries.push_back(entry);
        return self.entries.back().map(|entry| &entry.value);
    }

    pub(super) fn insert(&mut self, key: Key, value: T, bytes: usize, visible: &HashSet<Key>) -> bool {
        if bytes == 0 || bytes > self.max_bytes || self.max_entries == 0 {
            return false;
        }
        if let Some(at) = self.entries.iter().position(|entry| entry.key == key) {
            self.remove(at);
        }
        while self.bytes > self.max_bytes - bytes || self.entries.len() >= self.max_entries {
            // Every image in a visible CALayer is protected. Evicting it would not free its pixels.
            let Some(at) = self.entries.iter().position(|entry| !visible.contains(&entry.key)) else { return false };
            self.remove(at);
        }
        self.bytes += bytes;
        self.entries.push_back(Cached { key, value, bytes });
        return true;
    }

    fn remove(&mut self, at: usize) {
        if let Some(entry) = self.entries.remove(at) {
            self.bytes -= entry.bytes;
        }
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
    }
}

pub(super) fn intersects(a: CGRect, b: CGRect) -> bool {
    return a.size.width > 0.0
        && a.size.height > 0.0
        && b.size.width > 0.0
        && b.size.height > 0.0
        && a.origin.x < b.origin.x + b.size.width
        && b.origin.x < a.origin.x + a.size.width
        && a.origin.y < b.origin.y + b.size.height
        && b.origin.y < a.origin.y + a.size.height;
}

fn edge(points: f64, scale: f64, maximum: u32) -> u32 {
    let desired = points * scale.clamp(1.0, 2.0);
    return (EDGE_STEP..=maximum)
        .step_by(EDGE_STEP as usize)
        .find(|edge| f64::from(*edge) >= desired)
        .unwrap_or(maximum);
}

pub(super) fn card_pixels(points: f64, scale: f64, visible: usize) -> u32 {
    // Account conservatively for 64-bit pixel formats when fitting the entire visible neighborhood.
    // Rounded sizes avoid thrashing the cache on small window resizes.
    let slots = u64::try_from(visible.max(1)).unwrap_or(u64::MAX);
    let budget = u64::try_from(CACHE_BYTES).unwrap_or(u64::MAX) / slots;
    let upper = (EDGE_STEP..=MAX_CARD_EDGE)
        .step_by(EDGE_STEP as usize)
        .take_while(|edge| u64::from(*edge).pow(2) * 8 <= budget)
        .last()
        .unwrap_or(EDGE_STEP);
    return edge(points, scale, upper);
}

pub(super) fn detail_pixels(points: f64, scale: f64) -> u32 {
    return edge(points, scale, MAX_DETAIL_EDGE);
}

fn acceptable_source(width: u32, height: u32) -> bool {
    return width > 0
        && height > 0
        && width.max(height) <= SOURCE_EDGE
        && u64::from(width) * u64::from(height) <= SOURCE_PIXELS;
}

fn raster_source(kind: &str) -> bool {
    return matches!(
        kind,
        "public.jpeg"
            | "public.png"
            | "com.compuserve.gif"
            | "org.webmproject.webp"
            | "public.avif"
            | "public.heic"
            | "public.heif"
            | "public.tiff"
            | "com.microsoft.bmp"
    );
}

pub(in crate::ui) fn decode(bytes: &[u8], pixels: u32) -> Option<(CFRetained<CGImage>, usize)> {
    // Disable full-image caching on the source. Only its downsampled first frame is retained.
    let keys = [unsafe { kCGImageSourceShouldCache }];
    let no = CFBoolean::new(false);
    let values: [&CFType; 1] = [no.as_ref()];
    let options = CFDictionary::<CFString, CFType>::from_slices(&keys, &values);
    let options: &CFDictionary = unsafe { (*options).cast_unchecked() };
    let source = unsafe { CGImageSource::with_data(&CFData::from_bytes(bytes), Some(options)) }?;
    let kind = unsafe { source.r#type() }?.to_string();
    if !raster_source(&kind) {
        return None;
    }
    let (width, height) = crate::media::av::image_size(&source);
    if !acceptable_source(width, height) {
        return None;
    }
    let pixels = pixels.clamp(EDGE_STEP, MAX_DETAIL_EDGE) as usize;
    let keys = [
        unsafe { kCGImageSourceCreateThumbnailFromImageAlways },
        unsafe { kCGImageSourceCreateThumbnailWithTransform },
        unsafe { kCGImageSourceThumbnailMaxPixelSize },
        unsafe { kCGImageSourceShouldCacheImmediately },
    ];
    let yes = CFBoolean::new(true);
    let max = CFNumber::new_i64(i64::try_from(pixels).ok()?);
    let values: [&CFType; 4] = [yes.as_ref(), yes.as_ref(), max.as_ref(), yes.as_ref()];
    let options = CFDictionary::<CFString, CFType>::from_slices(&keys, &values);
    let options: &CFDictionary = unsafe { (*options).cast_unchecked() };
    let image = unsafe { source.thumbnail_at_index(0, Some(options)) }?;
    let (width, height) = (CGImage::width(Some(&image)), CGImage::height(Some(&image)));
    let bytes = CGImage::bytes_per_row(Some(&image)).checked_mul(height)?;
    if width == 0 || height == 0 || width.max(height) > pixels || bytes == 0 || bytes > CACHE_BYTES {
        return None;
    }
    return Some((image, bytes));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(id: u64) -> Key {
        Key { id, url: format!("https://example.test/{id}"), pixels: 512 }
    }

    #[test]
    fn byte_and_entry_caps_never_evict_visible_pixel_storage() {
        let mut cache = Cache::new(100, 2);
        let visible = HashSet::from([key(1)]);
        assert!(cache.insert(key(1), "one", 60, &visible));
        assert!(cache.insert(key(2), "two", 20, &visible));
        assert!(cache.insert(key(3), "three", 35, &visible));
        assert!(!cache.contains(&key(2)) && cache.contains(&key(1)));
        assert!(!cache.insert(key(4), "four", 50, &visible));
        assert!(cache.contains(&key(1)) && cache.bytes == 60);
        cache.clear();
        assert!(cache.entries.is_empty() && cache.bytes == 0);
    }

    #[test]
    fn cache_tracks_recency_url_and_resolution() {
        let mut cache = Cache::new(100, 2);
        let visible = HashSet::new();
        assert!(cache.insert(key(1), 1, 25, &visible));
        assert!(cache.insert(key(2), 2, 25, &visible));
        assert_eq!(cache.get(&key(1)), Some(&1));
        let resized = Key { pixels: 768, ..key(1) };
        assert!(!cache.contains(&resized));
        let replaced = Key { url: "updated".into(), ..key(1) };
        assert!(!cache.contains(&replaced));
        assert!(cache.insert(resized.clone(), 3, 25, &visible));
        assert!(!cache.contains(&key(2)) && cache.contains(&resized) && cache.contains(&key(1)));
    }

    #[test]
    fn retina_sizes_round_in_bounded_neighborhoods() {
        assert_eq!(card_pixels(220.0, 1.0, 6), 256);
        assert_eq!(card_pixels(220.0, 2.0, 6), 512);
        assert_eq!(card_pixels(320.0, 2.0, 6), 640);
        let full = card_pixels(600.0, 2.0, 30);
        assert!(usize::try_from(full).unwrap().pow(2) * 8 * 30 <= CACHE_BYTES);
        assert_eq!(detail_pixels(380.0, 2.0), 768);
        assert!(!acceptable_source(100_000, 10));
        assert!(!acceptable_source(9_000, 9_000));
        assert!(acceptable_source(3840, 2160));
        assert!(raster_source("public.jpeg"));
        assert!(!raster_source("com.adobe.pdf"));
        assert!(!raster_source("public.svg-image"));
    }

    #[test]
    fn out_of_view_rows_do_not_intersect_preview_neighborhood() {
        use objc2_core_foundation::{CGPoint, CGSize};
        let viewport = CGRect::new(CGPoint::new(0.0, 200.0), CGSize::new(800.0, 500.0));
        assert!(intersects(viewport, CGRect::new(CGPoint::new(20.0, 100.0), CGSize::new(220.0, 150.0))));
        assert!(!intersects(viewport, CGRect::new(CGPoint::new(20.0, 720.0), CGSize::new(220.0, 150.0))));
    }

    #[test]
    fn five_hundred_rows_decode_only_changed_visible_pictures() {
        let catalog: Vec<_> = (0..500).map(key).collect();
        let data = png_fixture();
        let mut cache = Cache::new(CACHE_BYTES, CACHE_ENTRIES);
        let mut measure = |rows: &[Key]| {
            let visible = rows.iter().cloned().collect::<HashSet<_>>();
            let mut decodes = 0;
            for row in rows {
                if cache.get(row).is_none() {
                    let (pixels, cost) = decode(&data, 256).expect("fixture decodes");
                    decodes += 1;
                    assert!(cache.insert(row.clone(), pixels, cost, &visible));
                }
            }
            decodes
        };
        assert_eq!(measure(&catalog[..8]), 8);
        assert_eq!(measure(&catalog[..8]), 0);
        assert_eq!(measure(&catalog[1..9]), 1);
    }

    fn png_fixture() -> Vec<u8> {
        use objc2_core_foundation::CFMutableData;
        use objc2_image_io::CGImageDestination;
        let width = 1024u32;
        let height = 512u32;
        let rgba = vec![128u8; width as usize * height as usize * 4];
        let source = crate::media::orient::image_from_pixels(width, height, &rgba).expect("source image");
        let data = CFMutableData::new(None, 0).expect("data");
        let png = CFString::from_str("public.png");
        let dest = unsafe { CGImageDestination::with_data(&data, &png, 1, None) }.expect("png");
        unsafe { dest.add_image(&source, None) };
        assert!(unsafe { dest.finalize() });
        unsafe { std::slice::from_raw_parts(data.byte_ptr(), usize::try_from(data.length()).unwrap()) }.to_vec()
    }

    #[test]
    fn imageio_downsamples_without_retaining_full_source() {
        let (small, cost) = decode(&png_fixture(), 256).expect("thumbnail");
        assert_eq!((CGImage::width(Some(&small)), CGImage::height(Some(&small))), (256, 128));
        assert!(cost < 1024 * 512 * 4);
        assert!(decode(b"invalid", 256).is_none());
    }
}
