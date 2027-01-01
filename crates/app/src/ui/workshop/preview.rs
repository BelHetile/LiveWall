use std::cell::RefCell;
use std::collections::{HashSet, VecDeque};
use std::rc::Rc;

use objc2::AnyThread;
use objc2::rc::Retained;
use objc2_app_kit::NSImage;
use objc2_core_foundation::{CFData, CFDictionary, CFIndex, CFString, CFType};
use objc2_core_graphics::CGImage;
use objc2_foundation::{NSSize, NSTimer};
use objc2_image_io::{
    CGImageSource, kCGImagePropertyGIFDelayTime, kCGImagePropertyGIFDictionary,
    kCGImagePropertyGIFUnclampedDelayTime,
};

use crate::cf::{cf_f64, downcast_dict};
use crate::engine::gif::delay_seconds;
use crate::media::av::thumbnail_options;
use crate::platform::{cancel_timer, schedule_block};
use crate::ui::workshop::{Failure, gif_tick};

const CARD_PX: usize = 420;
const DETAIL_PX: usize = 960;
const GIF_PX: usize = 560;
const CARD_CAP: usize = 160;
const DETAIL_CAP: usize = 6;
const RAW_CAP: usize = 16;
const RAW_BYTES: usize = 96 * 1024 * 1024;
const MAX_GIF_FRAMES: usize = 160;

pub type Images = Rc<RefCell<VecDeque<(String, Retained<NSImage>)>>>;

struct Animation {
    url: String,
    frames: Vec<Retained<NSImage>>,
    delays: Vec<f64>,
    index: usize,
}

pub struct Preview {
    cards: Images,
    details: VecDeque<(String, Retained<NSImage>)>,
    pending: HashSet<String>,
    failed: HashSet<String>,
    raw: VecDeque<(String, Vec<u8>)>,
    raw_bytes: usize,
    animation: Option<Animation>,
    selected: Option<String>,
    playing: bool,
    timer: Option<Retained<NSTimer>>,
}

impl Default for Preview {
    fn default() -> Self {
        return Self::new();
    }
}

fn lru_get(
    list: &mut VecDeque<(String, Retained<NSImage>)>,
    key: &str,
) -> Option<Retained<NSImage>> {
    let index = list.iter().position(|(url, _)| url == key)?;
    let entry = list.remove(index)?;
    let image = entry.1.clone();
    list.push_front(entry);
    return Some(image);
}

pub fn cached(images: &Images, url: &str) -> Option<Retained<NSImage>> {
    return lru_get(&mut images.borrow_mut(), url);
}

fn lru_put(
    list: &mut VecDeque<(String, Retained<NSImage>)>,
    cap: usize,
    key: String,
    image: Retained<NSImage>,
) {
    if let Some(index) = list.iter().position(|(url, _)| *url == key) {
        list.remove(index);
    }
    list.push_front((key, image));
    while list.len() > cap {
        list.pop_back();
    }
}

fn source(bytes: &[u8]) -> Option<objc2_core_foundation::CFRetained<CGImageSource>> {
    let length = CFIndex::try_from(bytes.len()).ok()?;
    let data = unsafe { CFData::new(None, bytes.as_ptr(), length) }?;
    return unsafe { CGImageSource::with_data(&data, None) };
}

#[allow(clippy::cast_precision_loss)]
fn image_of(cg: &CGImage) -> Option<Retained<NSImage>> {
    let width = CGImage::width(Some(cg));
    let height = CGImage::height(Some(cg));
    if width == 0 || height == 0 {
        return None;
    }
    let size = NSSize::new(width as f64, height as f64);
    return Some(NSImage::initWithCGImage_size(NSImage::alloc(), cg, size));
}

fn frame_at(source: &CGImageSource, index: usize, max_px: usize) -> Option<Retained<NSImage>> {
    let options = thumbnail_options(max_px);
    let options_ref: &CFDictionary = unsafe { (*options).cast_unchecked() };
    let cg = unsafe { source.thumbnail_at_index(index, Some(options_ref)) }?;
    return image_of(&cg);
}

fn frame_delays(source: &CGImageSource) -> Vec<f64> {
    let count = unsafe { source.count() };
    let mut delays = Vec::with_capacity(count);
    for index in 0..count {
        let properties = unsafe { source.properties_at_index(index, None) };
        let raw = properties.and_then(|properties| {
            let properties: &CFDictionary<CFString, CFType> =
                unsafe { properties.cast_unchecked() };
            let gif = properties.get(unsafe { kCGImagePropertyGIFDictionary })?;
            let gif = downcast_dict(Some(&gif))?;
            let unclamped = cf_f64(
                gif.get(unsafe { kCGImagePropertyGIFUnclampedDelayTime })
                    .as_deref(),
            );
            let delay = cf_f64(gif.get(unsafe { kCGImagePropertyGIFDelayTime }).as_deref());
            return Some((unclamped, delay));
        });
        let (unclamped, delay) = raw.unwrap_or((None, None));
        delays.push(delay_seconds(unclamped, delay));
    }
    return delays;
}

impl Preview {
    pub fn new() -> Self {
        return Self {
            cards: Images::default(),
            details: VecDeque::new(),
            pending: HashSet::new(),
            failed: HashSet::new(),
            raw: VecDeque::new(),
            raw_bytes: 0,
            animation: None,
            selected: None,
            playing: false,
            timer: None,
        };
    }

    pub fn images(&self) -> Images {
        return self.cards.clone();
    }

    pub fn card(&mut self, url: &str) -> Option<Retained<NSImage>> {
        if url.is_empty() {
            return None;
        }
        if let Some(image) = cached(&self.cards, url) {
            return Some(image);
        }
        self.request(url);
        return None;
    }

    pub fn detail(&mut self, url: &str) -> Option<Retained<NSImage>> {
        if url.is_empty() {
            return None;
        }
        if let Some(animation) = &self.animation
            && animation.url == url
        {
            return animation.frames.get(animation.index).cloned();
        }
        if let Some(image) = lru_get(&mut self.details, url) {
            return Some(image);
        }
        self.request(url);
        return None;
    }

    fn request(&mut self, url: &str) {
        if self.pending.contains(url) || self.failed.contains(url) {
            return;
        }
        self.pending.insert(url.to_string());
        let owned = url.to_string();
        let sent = crate::app::with(|app| app.workshop_request_preview(owned.clone()));
        if sent.is_none() {
            self.pending.remove(url);
        }
    }

    pub fn retain(&mut self, needed: &HashSet<String>) {
        let stale: Vec<String> = self
            .pending
            .iter()
            .filter(|url| !needed.contains(*url))
            .cloned()
            .collect();
        for url in stale {
            self.pending.remove(&url);
            crate::app::with(|app| app.workshop_cancel_preview(&url));
        }
    }

    pub fn pending_urls(&self) -> Vec<String> {
        return self.pending.iter().cloned().collect();
    }

    pub fn on_result(&mut self, url: &str, result: Result<Vec<u8>, Failure>) -> bool {
        self.pending.remove(url);
        let Ok(bytes) = result else {
            self.failed.insert(url.to_string());
            return false;
        };
        self.failed.remove(url);
        self.raw_bytes += bytes.len();
        self.raw.push_front((url.to_string(), bytes));
        while self.raw.len() > RAW_CAP || self.raw_bytes > RAW_BYTES {
            let Some((_, dropped)) = self.raw.pop_back() else {
                break;
            };
            self.raw_bytes = self.raw_bytes.saturating_sub(dropped.len());
        }
        if let Some(image) = self.decode_card(url) {
            lru_put(
                &mut self.cards.borrow_mut(),
                CARD_CAP,
                url.to_string(),
                image,
            );
        }
        if self.selected.as_deref() == Some(url) {
            self.prepare_detail(url);
        }
        return true;
    }

    fn raw_of(&self, url: &str) -> Option<&[u8]> {
        return self
            .raw
            .iter()
            .find(|(key, _)| key == url)
            .map(|(_, bytes)| bytes.as_slice());
    }

    fn decode_card(&self, url: &str) -> Option<Retained<NSImage>> {
        let bytes = self.raw_of(url)?;
        let source = source(bytes)?;
        return frame_at(&source, 0, CARD_PX);
    }

    pub fn select(&mut self, url: Option<&str>) {
        let next = url.filter(|url| !url.is_empty()).map(ToString::to_string);
        if self.selected == next {
            return;
        }
        self.selected = next;
        self.animation = None;
        cancel_timer(self.timer.take());
        if let Some(url) = self.selected.clone() {
            self.prepare_detail(&url);
        }
    }

    fn prepare_detail(&mut self, url: &str) {
        if let Some(animation) = &self.animation
            && animation.url == url
        {
            return;
        }
        if self.details.iter().any(|(key, _)| key == url) {
            return;
        }
        let Some(bytes) = self.raw_of(url).map(<[u8]>::to_vec) else {
            self.request(url);
            return;
        };
        let Some(source) = source(&bytes) else {
            return;
        };
        let count = unsafe { source.count() };
        if count > 1 {
            let delays = frame_delays(&source);
            let limit = count.min(MAX_GIF_FRAMES);
            let mut frames = Vec::with_capacity(limit);
            let mut kept_delays = Vec::with_capacity(limit);
            for index in 0..limit {
                if let Some(frame) = frame_at(&source, index, GIF_PX) {
                    frames.push(frame);
                    kept_delays.push(delays.get(index).copied().unwrap_or(0.1));
                }
            }
            if frames.len() > 1 {
                self.animation = Some(Animation {
                    url: url.to_string(),
                    frames,
                    delays: kept_delays,
                    index: 0,
                });
                self.schedule();
                return;
            }
        }
        if let Some(image) = frame_at(&source, 0, DETAIL_PX) {
            lru_put(&mut self.details, DETAIL_CAP, url.to_string(), image);
        }
    }

    pub fn set_playing(&mut self, playing: bool) {
        if self.playing == playing {
            return;
        }
        self.playing = playing;
        if playing {
            self.schedule();
        } else {
            cancel_timer(self.timer.take());
        }
    }

    fn schedule(&mut self) {
        cancel_timer(self.timer.take());
        if !self.playing {
            return;
        }
        let Some(animation) = &self.animation else {
            return;
        };
        let delay = animation
            .delays
            .get(animation.index)
            .copied()
            .unwrap_or(0.1);
        self.timer = Some(schedule_block(delay, false, gif_tick));
    }

    pub fn advance(&mut self) -> Option<Retained<NSImage>> {
        let animation = self.animation.as_mut()?;
        let count = animation.frames.len();
        if count == 0 {
            return None;
        }
        animation.index = (animation.index + 1) % count;
        let image = animation.frames.get(animation.index).cloned();
        self.schedule();
        return image;
    }

    pub fn stop(&mut self) {
        cancel_timer(self.timer.take());
        self.animation = None;
        self.selected = None;
    }
}
