use std::path::Path;

use objc2_core_foundation::{
    CFBoolean, CFData, CFDictionary, CFNumber, CFRetained, CFString, CFType, CFURL, CGAffineTransform,
};
use objc2_core_graphics::{
    CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage, CGImageAlphaInfo, kCGColorSpaceSRGB,
};
use objc2_image_io::{
    CGImageDestination, CGImageSource, kCGImageDestinationMergeMetadata, kCGImageDestinationOrientation,
    kCGImageDestinationPreserveGainMap, kCGImagePropertyOrientation,
};

use crate::cf::{cf_file_url, cf_i64};
use crate::media::av::thumbnail_options;
use crate::media::transaction::{Intent, Staged};
use crate::model::ItemKind;

const TURNS: [u32; 4] = [1, 6, 3, 8];
const MIRRORED_TURNS: [u32; 4] = [2, 7, 4, 5];
const MIN_PX: usize = 64;
const PNG: &str = "public.png";
// The kinds whose orientation macOS changes without touching the picture. WebP for one it only reads.
const TURNED_IN_PLACE: [&str; 4] = ["public.jpeg", PNG, "public.heic", "public.tiff"];

pub const NOT_TURNED: &str = "Only videos and images can be rotated.";

pub fn turn_exif(orientation: u32, turns: u8) -> u32 {
    let step = usize::from(turns % 4);
    for table in [TURNS, MIRRORED_TURNS] {
        if let Some(index) = table.iter().position(|value| *value == orientation) {
            return table[(index + step) % 4];
        }
    }
    return TURNS[step];
}

pub fn swaps_axes(orientation: u32) -> bool {
    return (5..=8).contains(&orientation);
}

pub fn fit(transform: CGAffineTransform, width: f64, height: f64) -> CGAffineTransform {
    let corners = [(0.0, 0.0), (width, 0.0), (0.0, height), (width, height)];
    let xs = corners.map(|(x, y)| transform.a * x + transform.c * y);
    let ys = corners.map(|(x, y)| transform.b * x + transform.d * y);
    let min = |values: [f64; 4]| values.into_iter().fold(f64::INFINITY, f64::min);
    return CGAffineTransform { tx: -min(xs), ty: -min(ys), ..transform };
}

pub fn turn(transform: CGAffineTransform, width: f64, height: f64, turns: u8) -> CGAffineTransform {
    let mut out = transform;
    for _ in 0..turns % 4 {
        out = CGAffineTransform { a: -out.b, b: out.a, c: -out.d, d: out.c, tx: -out.ty, ty: out.tx };
    }
    return fit(out, width, height);
}

pub fn orientation(source: &CGImageSource) -> u32 {
    let Some(properties) = (unsafe { source.properties_at_index(0, None) }) else {
        return 1;
    };
    let properties: &CFDictionary<CFString, CFType> = unsafe { properties.cast_unchecked() };
    return cf_i64(properties.get(unsafe { kCGImagePropertyOrientation }).as_deref())
        .and_then(|value| u32::try_from(value).ok())
        .filter(|value| (1..=8).contains(value))
        .unwrap_or(1);
}

// The image, no longer than `limit`, and the size it has in the file.
pub fn upright_image(path: &Path, limit: u32) -> Option<(CFRetained<CGImage>, (u32, u32))> {
    let url = cf_file_url(path)?;
    let source = unsafe { CGImageSource::with_url(&url, None) }?;
    let size = crate::media::av::image_size(&source);
    let longest = size.0.max(size.1).clamp(1, limit.max(1));
    let options = thumbnail_options(usize::try_from(longest).unwrap_or(usize::MAX));
    let options: &CFDictionary = unsafe { (*options).cast_unchecked() };
    return unsafe { source.thumbnail_at_index(0, Some(options)) }.map(|image| (image, size));
}

pub fn image_from_bytes(bytes: &[u8], max_px: usize) -> Option<CFRetained<CGImage>> {
    let source = unsafe { CGImageSource::with_data(&CFData::from_bytes(bytes), None) }?;
    let options = thumbnail_options(max_px.max(MIN_PX));
    let options: &CFDictionary = unsafe { (*options).cast_unchecked() };
    return unsafe { source.thumbnail_at_index(0, Some(options)) };
}

pub fn image_from_pixels(width: u32, height: u32, rgba: &[u8]) -> Option<CFRetained<CGImage>> {
    let (width, height) = (usize::try_from(width).ok()?, usize::try_from(height).ok()?);
    let provider = CGDataProvider::with_cf_data(Some(&CFData::from_bytes(rgba)))?;
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
    let info = CGBitmapInfo(CGImageAlphaInfo::NoneSkipLast.0);
    let intent = CGColorRenderingIntent::RenderingIntentDefault;
    let row = width * 4;
    return unsafe {
        CGImage::new(width, height, 8, 32, row, Some(&space), info, Some(&provider), std::ptr::null(), false, intent)
    };
}

fn open(path: &Path) -> Result<CFRetained<CGImageSource>, String> {
    let source = cf_file_url(path).and_then(|url| unsafe { CGImageSource::with_url(&url, None) });
    return source.ok_or_else(|| "cannot open the image".to_string());
}

pub fn write_png(input: &Path, output: &Path, max_px: usize) -> Result<(), String> {
    const UNSAVED: &str = "cannot save the icon";
    let source = open(input)?;
    let options = thumbnail_options(max_px);
    let options: &CFDictionary = unsafe { (*options).cast_unchecked() };
    let image = unsafe { source.thumbnail_at_index(0, Some(options)) }.ok_or("cannot read the image")?;
    let target_url = cf_file_url(output).ok_or(UNSAVED)?;
    let kind = CFString::from_static_str(PNG);
    let destination = unsafe { CGImageDestination::with_url(&target_url, &kind, 1, None) }.ok_or(UNSAVED)?;
    unsafe { destination.add_image(&image, None) };
    if !unsafe { destination.finalize() } {
        let _ = std::fs::remove_file(output);
        return Err(UNSAVED.to_string());
    }
    return Ok(());
}

fn kind_to_keep(source: &CGImageSource) -> Option<CFRetained<CFString>> {
    return unsafe { source.r#type() }.filter(|own| TURNED_IN_PLACE.contains(&own.to_string().as_str()));
}

// Every other way writes the picture anew, and a JPEG loses quality each time.
fn turn_in_place(source: &CGImageSource, kind: &CFString, target: &CFURL, orientation: &CFNumber) -> bool {
    let Some(destination) = (unsafe { CGImageDestination::with_url(target, kind, 1, None) }) else { return false };
    let keys: [&CFString; 2] = unsafe { [kCGImageDestinationOrientation, kCGImageDestinationMergeMetadata] };
    let values: [&CFType; 2] = [orientation.as_ref(), CFBoolean::new(true).as_ref()];
    let options = CFDictionary::<CFString, CFType>::from_slices(&keys, &values);
    let options: &CFDictionary = unsafe { (*options).cast_unchecked() };
    return unsafe { destination.copy_image_source(source, Some(options), std::ptr::null_mut()) };
}

pub fn rotate_image(input: &Path, output: &Path, turns: u8) -> Result<(), String> {
    const UNSAVED: &str = "cannot save the rotated image";
    let source = open(input)?;
    let target_url = cf_file_url(output).ok_or(UNSAVED)?;
    let value = CFNumber::new_i64(i64::from(turn_exif(orientation(&source), turns)));
    let own = kind_to_keep(&source);
    if own.as_ref().is_some_and(|kind| turn_in_place(&source, kind, &target_url, &value)) {
        return Ok(());
    }
    // macOS cannot do that with a HEIC photo whose HDR is in a second picture.
    let (kept, kind) = (own.is_some(), own.unwrap_or_else(|| CFString::from_static_str(PNG)));
    let destination = unsafe { CGImageDestination::with_url(&target_url, &kind, 1, None) }.ok_or(UNSAVED)?;
    let keys: [&CFString; 2] = unsafe { [kCGImagePropertyOrientation, kCGImageDestinationPreserveGainMap] };
    let values: [&CFType; 2] = [value.as_ref(), CFBoolean::new(kept).as_ref()];
    let properties = CFDictionary::<CFString, CFType>::from_slices(&keys, &values);
    let properties: &CFDictionary = unsafe { (*properties).cast_unchecked() };
    unsafe { destination.add_image_from_source(&source, 0, Some(properties)) };
    if !unsafe { destination.finalize() } {
        let _ = std::fs::remove_file(output);
        return Err(UNSAVED.to_string());
    }
    return Ok(());
}

pub(crate) fn stage_rotate(intent: Intent, turns: u8) -> Result<Staged, String> {
    let input = intent.source().to_path_buf();
    let kind = intent.kind();
    let ext = match kind {
        ItemKind::Video => "mov",
        ItemKind::Image => {
            let source = open(&input)?;
            let own = input.extension().and_then(|ext| ext.to_str()).filter(|_| kind_to_keep(&source).is_some());
            own.unwrap_or("png")
        }
        ItemKind::Gif | ItemKind::Scene | ItemKind::Web => return Err(NOT_TURNED.to_string()),
    };
    if !(1..=3).contains(&turns) {
        return Err(NOT_TURNED.to_string());
    }
    let stage = intent.stage(ext, kind).map_err(|error| error.to_string())?;
    match kind {
        ItemKind::Video => {
            crate::media::apple::reorient_video(&input, stage.output(), turns).map_err(|error| error.to_string())?;
        }
        _ => rotate_image(&input, stage.output(), turns)?,
    }
    stage.finish(crate::media::probe::inspect).map_err(|error| error.to_string())
}

#[cfg(test)]
pub mod tests {
    use std::path::PathBuf;

    use objc2_image_io::kCGImageAuxiliaryDataTypeISOGainMap;

    use super::*;

    fn quarter_turns(transform: CGAffineTransform) -> Option<u8> {
        const ROTATIONS: [[f64; 4]; 4] =
            [[1.0, 0.0, 0.0, 1.0], [0.0, 1.0, -1.0, 0.0], [-1.0, 0.0, 0.0, -1.0], [0.0, -1.0, 1.0, 0.0]];
        let actual = [transform.a, transform.b, transform.c, transform.d];
        return ROTATIONS
            .iter()
            .position(|rotation| rotation.iter().zip(actual).all(|(want, have)| (want - have).abs() < 1e-6))
            .and_then(|index| u8::try_from(index).ok());
    }

    fn transform(a: f64, b: f64, c: f64, d: f64, tx: f64, ty: f64) -> CGAffineTransform {
        return CGAffineTransform { a, b, c, d, tx, ty };
    }

    fn same(left: CGAffineTransform, right: CGAffineTransform) -> bool {
        return [
            left.a - right.a,
            left.b - right.b,
            left.c - right.c,
            left.d - right.d,
            left.tx - right.tx,
            left.ty - right.ty,
        ]
        .iter()
        .all(|delta| delta.abs() < 1e-9);
    }

    #[test]
    fn exif_turns_cycle_through_four_orientations() {
        assert_eq!(turn_exif(1, 1), 6);
        assert_eq!(turn_exif(6, 1), 3);
        assert_eq!(turn_exif(3, 1), 8);
        assert_eq!(turn_exif(8, 1), 1);
        assert_eq!(turn_exif(1, 2), 3);
        assert_eq!(turn_exif(6, 3), 1);
        assert_eq!(turn_exif(1, 4), 1);
        assert_eq!(turn_exif(2, 1), 7);
        assert_eq!(turn_exif(5, 1), 2);
        assert_eq!(turn_exif(0, 1), 6, "unknown orientations count as upright");
        assert!(swaps_axes(6) && swaps_axes(8) && swaps_axes(5) && swaps_axes(7));
        assert!(!swaps_axes(1) && !swaps_axes(3) && !swaps_axes(2));
    }

    #[test]
    fn fit_recomputes_the_translation_for_a_smaller_frame() {
        let source = transform(0.0, 1.0, -1.0, 0.0, 1964.0, 0.0);
        assert!(same(fit(source, 2704.0, 1756.0), transform(0.0, 1.0, -1.0, 0.0, 1756.0, 0.0)));
        assert!(same(
            fit(transform(-1.0, 0.0, 0.0, -1.0, 9.0, 9.0), 4.0, 2.0),
            transform(-1.0, 0.0, 0.0, -1.0, 4.0, 2.0)
        ));
        assert!(same(fit(transform(1.0, 0.0, 0.0, 1.0, 5.0, 5.0), 4.0, 2.0), transform(1.0, 0.0, 0.0, 1.0, 0.0, 0.0)));
    }

    #[test]
    fn turning_composes_quarter_turns() {
        let upright = transform(1.0, 0.0, 0.0, 1.0, 0.0, 0.0);
        let once = turn(upright, 1920.0, 1080.0, 1);
        assert_eq!(quarter_turns(once), Some(1));
        assert!(same(once, transform(0.0, 1.0, -1.0, 0.0, 1080.0, 0.0)));
        assert_eq!(quarter_turns(turn(upright, 1920.0, 1080.0, 2)), Some(2));
        assert_eq!(quarter_turns(turn(upright, 1920.0, 1080.0, 3)), Some(3));
        assert!(same(turn(once, 1920.0, 1080.0, 3), upright));
        assert!(same(turn(upright, 1920.0, 1080.0, 4), upright));
        let furina = transform(0.0, 1.0, -1.0, 0.0, 1964.0, 0.0);
        assert!(same(turn(furina, 3024.0, 1964.0, 3), upright), "a quarter turn back undoes a stray rotation flag");
    }

    #[test]
    fn quarter_turns_rejects_skewed_transforms() {
        assert_eq!(quarter_turns(transform(0.5, 0.0, 0.0, 1.0, 0.0, 0.0)), None);
        assert_eq!(quarter_turns(transform(-1.0, 0.0, 0.0, 1.0, 0.0, 0.0)), None);
    }

    fn png(dir: &Path) -> std::path::PathBuf {
        const BYTES: [u8; 70] = [
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00,
            0x00, 0x02, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x7b, 0x40, 0xe8, 0xdd, 0x00, 0x00, 0x00,
            0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0x00, 0x04, 0xff, 0x01, 0x07, 0x00, 0x01, 0xff,
            0xe2, 0x23, 0x9e, 0x59, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
        ];
        let path = dir.join("wide.png");
        std::fs::write(&path, BYTES).expect("png");
        return path;
    }

    fn upright_size(path: &Path) -> (usize, usize) {
        let (image, (width, height)) = upright_image(path, 100).expect("decodes");
        let drawn = (CGImage::width(Some(&image)), CGImage::height(Some(&image)));
        assert_eq!(drawn, (width as usize, height as usize), "small images stay as they are");
        return drawn;
    }

    #[test]
    fn a_huge_image_is_loaded_smaller_and_keeps_its_size() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (image, size) = upright_image(&png(dir.path()), 1).expect("decodes");
        assert_eq!((CGImage::width(Some(&image)), size), (1, (2, 1)));
    }

    #[test]
    fn rotating_an_image_rewrites_its_orientation_and_upright_loading_follows_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let input = png(dir.path());
        assert_eq!(upright_size(&input), (2, 1));
        let output = dir.path().join("turned.png");
        rotate_image(&input, &output, 1).expect("rotate");
        let url = cf_file_url(&output).expect("url");
        let source = unsafe { CGImageSource::with_url(&url, None) }.expect("source");
        assert_eq!(orientation(&source), 6);
        assert_eq!(upright_size(&output), (1, 2), "a quarter turn stands the image up");
        let back = dir.path().join("back.png");
        rotate_image(&output, &back, 3).expect("rotate back");
        assert_eq!(upright_size(&back), (2, 1));
    }

    fn wide_png(dir: &Path) -> PathBuf {
        const BYTES: [u8; 116] = [
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00,
            0x00, 0x40, 0x00, 0x00, 0x00, 0x20, 0x08, 0x02, 0x00, 0x00, 0x00, 0x2d, 0xff, 0xe9, 0xd3, 0x00, 0x00, 0x00,
            0x3b, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0xed, 0xcf, 0x31, 0x0d, 0x00, 0x00, 0x0c, 0xc3, 0xb0, 0xc1, 0x19,
            0x7f, 0x3c, 0x05, 0x33, 0x0c, 0x3b, 0xfa, 0x59, 0xca, 0x1d, 0xc9, 0x93, 0xdd, 0x6a, 0xe5, 0x7d, 0x06, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0xe0, 0xdb, 0x01, 0xb8, 0xc4, 0x60, 0x88, 0x09, 0x3f, 0x90, 0x5b, 0x00, 0x00, 0x00, 0x00,
            0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
        ];
        let path = dir.join("wide-64.png");
        std::fs::write(&path, BYTES).expect("png");
        return path;
    }

    pub fn clip(dir: &Path) -> PathBuf {
        let frame = wide_png(dir);
        let gif = dir.join("clip.gif");
        let source_url = cf_file_url(&frame).expect("url");
        let source = unsafe { CGImageSource::with_url(&source_url, None) }.expect("source");
        let target_url = cf_file_url(&gif).expect("url");
        let kind = CFString::from_static_str("com.compuserve.gif");
        let destination = unsafe { CGImageDestination::with_url(&target_url, &kind, 2, None) }.expect("gif writer");
        unsafe {
            destination.add_image_from_source(&source, 0, None);
            destination.add_image_from_source(&source, 0, None);
        }
        assert!(unsafe { destination.finalize() });
        let video = dir.join("clip.mp4");
        let plan = crate::media::plan::GifPlan { input: gif, output: video.clone(), max_pixels: 4096 };
        let progress: crate::media::apple::Progress = std::sync::Arc::new(|_| {});
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        crate::media::apple::run(&crate::media::apple::Task::Gif(plan), &progress, &cancel).expect("encode clip");
        return video;
    }

    fn displayed(path: &Path) -> (u32, u32) {
        let probed = crate::media::probe::inspect(path, ItemKind::Video);
        return (probed.width, probed.height);
    }

    fn owned_input(paths: &crate::paths::Paths, source: &Path, kind: ItemKind) -> Intent {
        let id = uuid::Uuid::new_v4();
        let ext = source.extension().unwrap().to_str().unwrap();
        let path = paths.wallpapers_dir().join(format!("{id}.{ext}"));
        std::fs::copy(source, &path).unwrap();
        let item: crate::model::Item = serde_json::from_value(
            serde_json::json!({"id":id,"kind":kind,"path":path,"title":"fixture","added_at":"1970-01-01T00:00:00Z"}),
        )
        .unwrap();
        Intent::capture(paths, &item, crate::paths::Visibility::Public, None).unwrap()
    }

    #[test]
    fn rotating_a_video_turns_its_picture_without_reencoding() {
        let dir = tempfile::tempdir().unwrap();
        let paths = crate::paths::Paths::at(dir.path().join("control"));
        paths.ensure().unwrap();
        let video = clip(dir.path());
        // From here on the addresses have a mark.
        crate::media::av::open_anew();
        let intent = owned_input(&paths, &video, ItemKind::Video);
        let original = intent.source().to_path_buf();
        let bytes = std::fs::read(&original).unwrap();
        assert_eq!(displayed(&original), (64, 32));
        let turned = stage_rotate(intent, 1).expect("stage rotate");
        assert_eq!(std::fs::read(&original).unwrap(), bytes);
        assert_eq!(displayed(turned.output()), (32, 64));
        assert!(!turned.destination().unwrap().exists());
        let after = std::fs::metadata(turned.output()).unwrap().len();
        assert!(after < u64::try_from(bytes.len()).unwrap() * 2 + 4096, "samples are copied, not re-encoded");
        let back = stage_rotate(owned_input(&paths, turned.output(), ItemKind::Video), 3).expect("stage rotate back");
        assert_eq!(displayed(back.output()), (64, 32));
        assert_eq!(std::fs::read(&original).unwrap(), bytes);
    }

    #[test]
    fn icons_are_written_as_small_upright_pngs() {
        let dir = tempfile::tempdir().expect("tempdir");
        let input = wide_png(dir.path());
        let icon = dir.path().join("icon.png");
        write_png(&input, &icon, 16).expect("icon");
        assert_eq!(upright_size(&icon), (16, 8));
        assert!(write_png(&dir.path().join("missing.png"), &icon, 16).is_err());
    }

    #[test]
    fn turning_a_photo_costs_no_quality() {
        let dir = tempfile::tempdir().expect("tempdir");
        for (kind, ext) in [("public.jpeg", "jpg"), (PNG, "png"), ("public.heic", "heic"), ("public.tiff", "tiff")] {
            let source = open(&wide_png(dir.path())).expect("source");
            let path = |name: &str| dir.path().join(format!("{name}.{ext}"));
            let photo = path("photo");
            let url = cf_file_url(&photo).expect("url");
            let writer = unsafe { CGImageDestination::with_url(&url, &CFString::from_static_str(kind), 1, None) };
            let writer = writer.expect("writer");
            unsafe { writer.add_image_from_source(&source, 0, None) };
            assert!(unsafe { writer.finalize() });
            let coded = |name: &str| {
                let source = open(&path(name)).expect("photo");
                let image = unsafe { source.image_at_index(0, None) }.expect("decodes");
                let data = CGDataProvider::data(CGImage::data_provider(Some(&image)).as_deref()).expect("pixels");
                return data.to_vec();
            };
            let mut from = "photo".to_string();
            for (turn, size) in [(32, 64), (64, 32), (32, 64), (64, 32)].into_iter().enumerate() {
                let next = format!("turned-{turn}");
                rotate_image(&path(&from), &path(&next), 1).expect("rotate");
                assert_eq!(upright_size(&path(&next)), size);
                assert!(coded(&next) == coded("photo"), "the pixels of a {ext} changed in turn {turn}");
                from = next;
            }
            if ext == "jpg" {
                let scan = |name: &str| {
                    let bytes = std::fs::read(path(name)).unwrap();
                    let start = bytes.windows(2).position(|pair| pair == [0xff, 0xda]).expect("a scan");
                    return bytes[start..].to_vec();
                };
                assert!(scan(&from) == scan("photo"), "the picture was compressed again");
            }
        }
    }

    #[test]
    fn a_turned_photo_keeps_its_hdr() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = |name: &str| dir.path().join(name);
        std::fs::write(path("0.heic"), include_bytes!("hdr.heic")).expect("photo");
        for (turn, direction) in [6, 3, 8, 1].into_iter().enumerate() {
            let output = path(&format!("{}.heic", turn + 1));
            rotate_image(&path(&format!("{turn}.heic")), &output, 1).expect("rotate");
            let source = open(&output).expect("turned");
            assert_eq!(orientation(&source), direction);
            let map = unsafe { source.auxiliary_data_info_at_index(0, kCGImageAuxiliaryDataTypeISOGainMap) };
            assert!(map.is_some(), "turn {turn}");
        }
    }

    #[test]
    fn a_picture_macos_cannot_write_is_turned_into_a_png() {
        // Two points of one color: the size stands in the sixth byte after "VP8L" and the length.
        const WEBP: [u8; 34] = [
            0x52, 0x49, 0x46, 0x46, 0x1a, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38, 0x4c, 0x0d, 0x00,
            0x00, 0x00, 0x2f, 0x01, 0x00, 0x00, 0x10, 0x07, 0x10, 0x11, 0x11, 0x88, 0x88, 0xfe, 0x07, 0x00,
        ];
        let dir = tempfile::tempdir().unwrap();
        let paths = crate::paths::Paths::at(dir.path().join("control"));
        paths.ensure().unwrap();
        // Pictures of the web often have the name of another kind.
        for name in ["wide.webp", "wide.jpg"] {
            let input = dir.path().join(name);
            std::fs::write(&input, WEBP).unwrap();
            assert_eq!(upright_size(&input), (2, 1));
            let staged = stage_rotate(owned_input(&paths, &input, ItemKind::Image), 1).expect("stage rotate");
            assert_eq!(staged.output().extension().unwrap(), "png");
            assert!(std::fs::read(staged.output()).unwrap().starts_with(b"\x89PNG"));
            assert_eq!(upright_size(staged.output()), (1, 2));
        }
    }

    #[test]
    fn staged_rotation_preserves_original_image_and_refuses_gifs() {
        let dir = tempfile::tempdir().unwrap();
        let paths = crate::paths::Paths::at(dir.path().join("control"));
        paths.ensure().unwrap();
        let input = png(dir.path());
        let intent = owned_input(&paths, &input, ItemKind::Image);
        let original = intent.source().to_path_buf();
        let bytes = std::fs::read(&original).unwrap();
        let staged = stage_rotate(intent, 1).expect("stage rotate");
        assert_eq!(std::fs::read(&original).unwrap(), bytes);
        assert_eq!(upright_size(staged.output()), (1, 2));
        assert!(!staged.destination().unwrap().exists());
        assert!(stage_rotate(owned_input(&paths, &input, ItemKind::Gif), 1).is_err());
        assert_eq!(std::fs::read(&original).unwrap(), bytes);
    }
}
