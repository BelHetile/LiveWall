use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel};
use objc2_app_kit::{NSEvent, NSMenu, NSSlider, NSTextField, NSView};
use objc2_av_foundation::{
    AVLayerVideoGravityResizeAspectFill, AVPlayerItem, AVPlayerLayer, AVPlayerLooper,
    AVQueuePlayer, AVURLAsset,
};
use objc2_core_foundation::CGFloat;
use objc2_core_media::CMTime;
use objc2_foundation::NSObjectProtocol;
use objc2_quartz_core::{CALayer, CATransaction, kCAGravityResizeAspectFill};

use crate::cf::file_url;
use crate::i18n::tr;
use crate::media::av::CM_TIMESCALE;
use crate::model::{ItemId, ItemKind};
use crate::platform::schedule_block;
use crate::ui::controls;
use crate::ui::state::duration;
use crate::ui::view::{Item, Library};
use crate::ui::{ns, submit};

use super::{Inspector, selected};

const PREVIEW_RADIUS: CGFloat = 8.0;

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    struct Preview;

    unsafe impl NSObjectProtocol for Preview {}

    impl Preview {
        #[unsafe(method(layout))]
        fn layout(&self) {
            let _: () = unsafe { msg_send![super(self), layout] };
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            if let Some(host) = self.layer()
                && let Some(layers) = unsafe { host.sublayers() }
            {
                for layer in &layers {
                    layer.setFrame(host.bounds());
                }
            }
            CATransaction::commit();
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            selected(|ui, index| ui.inspector.toggle_play(&ui.library, index));
        }
    }
);

impl Inspector {
    pub(super) fn set_listening(&mut self, item: Option<ItemId>) {
        if self.listening == item {
            return;
        }
        self.listening = item;
        submit(move |app| {
            app.set_previewing(item);
            return None;
        });
    }

    pub(super) fn toggle_listen(&mut self, library: &Library, index: usize) {
        let item = library.items.get(index).map(|item| item.id);
        self.set_listening(if self.listening.is_some() { None } else { item });
        self.sync(library, index);
    }

    pub fn toggle_play(&mut self, library: &Library, index: usize) {
        self.playing = !self.playing;
        if let Some((player, _)) = &self.player {
            unsafe {
                if self.playing {
                    player.play();
                } else {
                    player.pause();
                }
            }
        }
        self.sync(library, index);
    }

    pub fn frame(&mut self, library: &Library, index: usize, count: isize) {
        let Some((player, _)) = &self.player else {
            return;
        };
        self.playing = false;
        unsafe {
            player.pause();
            if let Some(item) = player.currentItem() {
                item.stepByCount(count);
            }
        }
        self.sync(library, index);
    }

    pub(super) fn time(&self) -> Option<f64> {
        let (player, _) = self.player.as_ref()?;
        let seconds = unsafe { player.currentTime().seconds() };
        return seconds.is_finite().then_some(seconds);
    }

    pub(super) fn seek(&self, seconds: f64) {
        if let Some((player, _)) = &self.player {
            unsafe { player.seekToTime(CMTime::with_seconds(seconds, CM_TIMESCALE)) };
        }
    }

    pub(super) fn scrub(&self, seconds: f64) {
        self.seek(seconds);
        if let Some(controls) = &self.controls {
            controls.time.setStringValue(&ns(&duration(seconds)));
        }
    }

    pub(super) fn jump(&self, seconds: Option<f64>, length: f64) {
        let seconds = seconds.or_else(|| {
            self.time()
                .map(|time| if length > 0.0 { time % length } else { time })
        });
        let seconds = seconds.unwrap_or(0.0).clamp(0.0, length.max(0.0));
        self.seek(seconds);
        if let Some(controls) = &self.controls {
            controls.scrub.setDoubleValue(seconds);
            controls.time.setStringValue(&ns(&duration(seconds)));
        }
    }

    pub(super) fn start_clock(&mut self, scrub: &NSSlider, time: &NSTextField, length: f64) {
        let Some((player, _)) = &self.player else {
            return;
        };
        let player = player.clone();
        let (scrub, time): (Retained<NSSlider>, Retained<NSTextField>) =
            (scrub.retain(), time.retain());
        self.timer = Some(schedule_block(0.25, true, move || {
            let seconds = unsafe { player.currentTime().seconds() };
            if seconds.is_finite() && length > 0.0 && !controls::dragging(scrub.mtm()) {
                let seconds = seconds % length;
                scrub.setDoubleValue(seconds);
                if time.currentEditor().is_none() {
                    time.setStringValue(&ns(&duration(seconds)));
                }
            }
        }));
    }

    pub(super) fn preview(&mut self, mtm: MainThreadMarker, item: &Item) -> Retained<NSView> {
        let view: Retained<Preview> = unsafe { msg_send![Preview::alloc(mtm), init] };
        let still = CALayer::new();
        if let Some(image) = &item.image {
            unsafe { still.setContents(Some(image)) };
        }
        still.setContentsGravity(unsafe { kCAGravityResizeAspectFill });
        let mut layers = vec![still];
        if item.kind == ItemKind::Video {
            let asset = unsafe { AVURLAsset::URLAssetWithURL_options(&file_url(&item.path), None) };
            let player = unsafe { AVQueuePlayer::new(mtm) };
            let template = unsafe { AVPlayerItem::playerItemWithAsset(&asset, mtm) };
            let looper =
                unsafe { AVPlayerLooper::playerLooperWithPlayer_templateItem(&player, &template) };
            unsafe {
                player.setMuted(true);
                player.play();
            }
            let layer = unsafe { AVPlayerLayer::playerLayerWithPlayer(Some(&player)) };
            if let Some(gravity) = unsafe { AVLayerVideoGravityResizeAspectFill } {
                unsafe { layer.setVideoGravity(gravity) };
            }
            self.player = Some((player, looper));
            layers.push(Retained::into_super(layer));
        }
        if item.kind == ItemKind::Video {
            let target: &AnyObject = &self.target;
            let menu = NSMenu::new(mtm);
            menu.setAutoenablesItems(false);
            let entry = controls::menu_item(
                mtm,
                &tr("Set This Frame as Lock Screen"),
                Some(sel!(lockFrame:)),
                Some(target),
            );
            menu.addItem(&entry);
            unsafe { view.setMenu(Some(&menu)) };
        }
        view.setWantsLayer(true);
        if let Some(host) = view.layer() {
            host.setCornerRadius(PREVIEW_RADIUS);
            host.setMasksToBounds(true);
            for layer in &layers {
                host.addSublayer(layer);
            }
        }
        return Retained::into_super(view);
    }
}
