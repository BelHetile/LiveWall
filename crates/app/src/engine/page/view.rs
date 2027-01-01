use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, ProtocolObject};
use objc2::{
    AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel,
};
use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType, NSImage, NSView};
use objc2_core_foundation::{CFRetained, CGPoint, CGSize};
use objc2_core_graphics::CGImage;
use objc2_foundation::{
    NSError, NSNumber, NSObject, NSObjectNSKeyValueCoding, NSObjectProtocol, NSProcessInfo,
    NSString, NSURL, NSUUID,
};
use objc2_quartz_core::CALayer;
use objc2_web_kit::{
    WKAudiovisualMediaTypes, WKFrameInfo, WKNavigation, WKNavigationAction,
    WKNavigationActionPolicy, WKNavigationDelegate, WKOpenPanelParameters, WKPermissionDecision,
    WKScriptMessage, WKScriptMessageHandler, WKSecurityOrigin, WKSnapshotConfiguration,
    WKUIDelegate, WKUserContentController, WKUserScript, WKUserScriptInjectionTime, WKWebView,
    WKWebViewConfiguration, WKWebsiteDataStore, WKWindowFeatures,
};

use crate::app::{Event, post};
use crate::engine::page::PageEvent;
use crate::model::ItemId;
use crate::platform::pointer::PointerKind;

pub const MESSAGE_HANDLER: &str = "livewallPage";
const MAX_SNAPSHOT_PIXELS: f64 = 4096.0;

struct HandlerIvars {
    item: ItemId,
    generation: u64,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = HandlerIvars]
    struct PageHandler;

    impl PageHandler {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn did_receive(&self, _controller: &WKUserContentController, message: &WKScriptMessage) {
            let (frame, body) = unsafe { (message.frameInfo(), message.body()) };
            if !unsafe { frame.isMainFrame() } {
                return;
            }
            let Some(text) = body.downcast_ref::<NSString>() else {
                return;
            };
            if text.length() > 4096 {
                return;
            }
            post(Event::Page(PageEvent::Message {
                item: self.ivars().item,
                generation: self.ivars().generation,
                text: text.to_string(),
            }));
        }
    }
);

unsafe impl WKScriptMessageHandler for PageHandler {}
unsafe impl NSObjectProtocol for PageHandler {}

struct DelegateIvars {
    item: ItemId,
    generation: u64,
    entry: String,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = DelegateIvars]
    struct PageDelegate;

    impl PageDelegate {
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn decide_policy(
            &self,
            _web_view: &WKWebView,
            action: &WKNavigationAction,
            decision: &block2::DynBlock<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            let allowed = unsafe {
                match action.targetFrame() {
                    Some(frame) if !frame.isMainFrame() => true,
                    Some(_) => {
                        let url = action.request().URL();
                        url.is_some_and(|url| {
                            url.isFileURL()
                                && url
                                    .path()
                                    .is_some_and(|path| path.to_string() == self.ivars().entry)
                        })
                    }
                    None => false,
                }
            };
            decision.call((if allowed {
                WKNavigationActionPolicy::Allow
            } else {
                WKNavigationActionPolicy::Cancel
            },));
        }

        #[unsafe(method(webView:didFinishNavigation:))]
        fn did_finish(&self, _web_view: &WKWebView, _navigation: Option<&WKNavigation>) {
            post(Event::Page(PageEvent::Loaded {
                item: self.ivars().item,
                generation: self.ivars().generation,
            }));
        }

        #[unsafe(method(webView:didFailNavigation:withError:))]
        fn did_fail(&self, _web_view: &WKWebView, _navigation: Option<&WKNavigation>, error: &NSError) {
            post(Event::Page(PageEvent::Failed {
                item: self.ivars().item,
                generation: self.ivars().generation,
                message: error.localizedDescription().to_string(),
            }));
        }

        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        fn did_fail_provisional(&self, _web_view: &WKWebView, _navigation: Option<&WKNavigation>, error: &NSError) {
            post(Event::Page(PageEvent::Failed {
                item: self.ivars().item,
                generation: self.ivars().generation,
                message: error.localizedDescription().to_string(),
            }));
        }

        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        fn terminated(&self, _web_view: &WKWebView) {
            post(Event::Page(PageEvent::Crashed {
                item: self.ivars().item,
                generation: self.ivars().generation,
            }));
        }
    }
);

unsafe impl WKNavigationDelegate for PageDelegate {}
unsafe impl NSObjectProtocol for PageDelegate {}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    struct PageUiDelegate;

    impl PageUiDelegate {
        #[unsafe(method_id(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        fn create_web_view(
            &self,
            _web_view: &WKWebView,
            _configuration: &WKWebViewConfiguration,
            _action: &WKNavigationAction,
            _features: &WKWindowFeatures,
        ) -> Option<Retained<WKWebView>> {
            None
        }

        #[unsafe(method(webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn alert(
            &self,
            _web_view: &WKWebView,
            _message: &NSString,
            _frame: &WKFrameInfo,
            completion: &block2::DynBlock<dyn Fn()>,
        ) {
            completion.call(());
        }

        #[unsafe(method(webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn confirm(
            &self,
            _web_view: &WKWebView,
            _message: &NSString,
            _frame: &WKFrameInfo,
            completion: &block2::DynBlock<dyn Fn(Bool)>,
        ) {
            completion.call((Bool::NO,));
        }

        #[unsafe(method(webView:runJavaScriptTextInputPanelWithPrompt:defaultText:initiatedByFrame:completionHandler:))]
        fn prompt(
            &self,
            _web_view: &WKWebView,
            _prompt: &NSString,
            _default: Option<&NSString>,
            _frame: &WKFrameInfo,
            completion: &block2::DynBlock<dyn Fn(*mut NSString)>,
        ) {
            completion.call((std::ptr::null_mut(),));
        }

        #[unsafe(method(webView:runOpenPanelWithParameters:initiatedByFrame:completionHandler:))]
        fn open_panel(
            &self,
            _web_view: &WKWebView,
            _parameters: &WKOpenPanelParameters,
            _frame: &WKFrameInfo,
            completion: &block2::DynBlock<dyn Fn(*mut objc2_foundation::NSArray<NSURL>)>,
        ) {
            completion.call((std::ptr::null_mut(),));
        }

        #[unsafe(method(webView:requestMediaCapturePermissionForOrigin:initiatedByFrame:type:decisionHandler:))]
        fn media_capture(
            &self,
            _web_view: &WKWebView,
            _origin: &WKSecurityOrigin,
            _frame: &WKFrameInfo,
            _kind: objc2_web_kit::WKMediaCaptureType,
            decision: &block2::DynBlock<dyn Fn(WKPermissionDecision)>,
        ) {
            decision.call((WKPermissionDecision::Deny,));
        }
    }
);

unsafe impl WKUIDelegate for PageUiDelegate {}
unsafe impl NSObjectProtocol for PageUiDelegate {}

pub struct PageView {
    pub webview: Retained<WKWebView>,
    delegate: Retained<PageDelegate>,
    ui_delegate: Retained<PageUiDelegate>,
    handler: Retained<PageHandler>,
}

fn ns_key(key: &str) -> Retained<NSString> {
    return NSString::from_str(key);
}

pub fn create(
    mtm: MainThreadMarker,
    item: ItemId,
    generation: u64,
    entry: &std::path::Path,
    root: &std::path::Path,
) -> Option<PageView> {
    let configuration = unsafe { WKWebViewConfiguration::new(mtm) };
    let identifier =
        NSUUID::initWithUUIDString(NSUUID::alloc(), &NSString::from_str(&item.to_string()))?;
    let store = unsafe { WKWebsiteDataStore::dataStoreForIdentifier(&identifier, mtm) };
    unsafe {
        configuration.setWebsiteDataStore(&store);
        configuration.setMediaTypesRequiringUserActionForPlayback(WKAudiovisualMediaTypes::None);
        configuration.setAllowsAirPlayForMediaPlayback(false);
    }
    let preferences = unsafe { configuration.preferences() };
    unsafe {
        preferences.setJavaScriptCanOpenWindowsAutomatically(false);
        preferences.setInactiveSchedulingPolicy(objc2_web_kit::WKInactiveSchedulingPolicy::Suspend);
        if preferences.respondsToSelector(sel!(_setAllowFileAccessFromFileURLs:)) {
            preferences.setValue_forKey(
                Some(NSNumber::new_bool(true).as_ref()),
                &ns_key("allowFileAccessFromFileURLs"),
            );
        }
        if configuration.respondsToSelector(sel!(_setAllowUniversalAccessFromFileURLs:)) {
            configuration.setValue_forKey(
                Some(NSNumber::new_bool(true).as_ref()),
                &ns_key("allowUniversalAccessFromFileURLs"),
            );
        }
    }
    let controller = unsafe { configuration.userContentController() };
    let compat = unsafe {
        WKUserScript::initWithSource_injectionTime_forMainFrameOnly(
            WKUserScript::alloc(mtm),
            &NSString::from_str(include_str!("compat.js")),
            WKUserScriptInjectionTime::AtDocumentStart,
            false,
        )
    };
    let shim = unsafe {
        WKUserScript::initWithSource_injectionTime_forMainFrameOnly(
            WKUserScript::alloc(mtm),
            &NSString::from_str(include_str!("shim.js")),
            WKUserScriptInjectionTime::AtDocumentStart,
            true,
        )
    };
    unsafe {
        controller.addUserScript(&compat);
        controller.addUserScript(&shim);
    }
    let handler = PageHandler::alloc(mtm).set_ivars(HandlerIvars { item, generation });
    let handler: Retained<PageHandler> = unsafe { msg_send![super(handler), init] };
    unsafe {
        controller.addScriptMessageHandler_name(
            ProtocolObject::from_ref(&*handler),
            &NSString::from_str(MESSAGE_HANDLER),
        );
    }
    let frame = objc2_core_foundation::CGRect::new(
        objc2_core_foundation::CGPoint::ZERO,
        CGSize::new(1280.0, 720.0),
    );
    let webview = unsafe {
        WKWebView::initWithFrame_configuration(WKWebView::alloc(mtm), frame, &configuration)
    };
    let entry_string = entry.to_string_lossy().into_owned();
    let delegate = PageDelegate::alloc(mtm).set_ivars(DelegateIvars {
        item,
        generation,
        entry: entry_string.clone(),
    });
    let delegate: Retained<PageDelegate> = unsafe { msg_send![super(delegate), init] };
    let ui_delegate: Retained<PageUiDelegate> =
        unsafe { msg_send![PageUiDelegate::alloc(mtm), init] };
    unsafe {
        webview.setNavigationDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        webview.setUIDelegate(Some(ProtocolObject::from_ref(&*ui_delegate)));
        webview.setAllowsBackForwardNavigationGestures(false);
        webview.setAllowsMagnification(false);
        webview.setAllowsLinkPreview(false);
        webview.setInspectable(false);
        webview.setUnderPageBackgroundColor(Some(&objc2_app_kit::NSColor::blackColor()));
        if webview.respondsToSelector(sel!(_setDrawsBackground:)) {
            webview.setValue_forKey(
                Some(NSNumber::new_bool(false).as_ref()),
                &ns_key("drawsBackground"),
            );
        }
    }
    if webview.respondsToSelector(sel!(_setWindowOcclusionDetectionEnabled:)) {
        let _: () = unsafe { msg_send![&*webview, _setWindowOcclusionDetectionEnabled: false] };
    }
    let entry_url = NSURL::fileURLWithPath(&NSString::from_str(&entry_string));
    let root_url = NSURL::fileURLWithPath(&NSString::from_str(&root.to_string_lossy()));
    unsafe { webview.loadFileURL_allowingReadAccessToURL(&entry_url, &root_url) };
    return Some(PageView {
        webview,
        delegate,
        ui_delegate,
        handler,
    });
}

impl PageView {
    pub fn eval(&self, script: &str) {
        unsafe {
            self.webview
                .evaluateJavaScript_completionHandler(&NSString::from_str(script), None);
        }
    }

    pub fn set_media_suspended(&self, suspended: bool) {
        unsafe {
            self.webview
                .setAllMediaPlaybackSuspended_completionHandler(suspended, None);
        }
    }

    pub fn set_muted(&self, muted: bool) {
        if !self.webview.respondsToSelector(sel!(_setPageMuted:)) {
            return;
        }
        let value: usize = usize::from(muted);
        let _: () = unsafe { msg_send![&*self.webview, _setPageMuted: value] };
    }

    pub fn point(&self, kind: PointerKind, point: CGPoint) {
        let Some(window) = self.webview.window() else {
            return;
        };
        let event_type = match kind {
            PointerKind::Move => NSEventType::MouseMoved,
            PointerKind::Down => NSEventType::LeftMouseDown,
            PointerKind::Drag => NSEventType::LeftMouseDragged,
            PointerKind::Up => NSEventType::LeftMouseUp,
        };
        let pressure = f32::from(u8::from(matches!(
            kind,
            PointerKind::Down | PointerKind::Drag
        )));
        let Some(event) = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            event_type,
            point,
            NSEventModifierFlags::empty(),
            NSProcessInfo::processInfo().systemUptime(),
            window.windowNumber(),
            None,
            0,
            isize::from(kind != PointerKind::Move),
            pressure,
        ) else {
            return;
        };
        match kind {
            PointerKind::Move => {
                if self.webview.respondsToSelector(sel!(_simulateMouseMove:)) {
                    let _: () = unsafe { msg_send![&*self.webview, _simulateMouseMove: &*event] };
                }
            }
            PointerKind::Down => self.webview.mouseDown(&event),
            PointerKind::Drag => self.webview.mouseDragged(&event),
            PointerKind::Up => self.webview.mouseUp(&event),
        }
    }

    pub fn snapshot(&self, item: ItemId, generation: u64, poster: bool) {
        let Some(mtm) = MainThreadMarker::new() else {
            post(Event::Page(PageEvent::Snapshot {
                item,
                generation,
                poster,
                result: Err("no main thread".to_string()),
            }));
            return;
        };
        let Some(window) = self.webview.window() else {
            post(Event::Page(PageEvent::Snapshot {
                item,
                generation,
                poster,
                result: Err("no window".to_string()),
            }));
            return;
        };
        let scale = window.backingScaleFactor().max(1.0);
        let width = self.webview.bounds().size.width;
        let limit = MAX_SNAPSHOT_PIXELS / scale;
        let configuration = unsafe { WKSnapshotConfiguration::new(mtm) };
        unsafe {
            configuration.setAfterScreenUpdates(false);
            if width > limit {
                configuration.setSnapshotWidth(Some(&NSNumber::new_f64(limit)));
            }
        }
        let block = RcBlock::new(move |image: *mut NSImage, error: *mut NSError| {
            let result = image_of(image, error);
            post(Event::Page(PageEvent::Snapshot {
                item,
                generation,
                poster,
                result,
            }));
        });
        unsafe {
            self.webview
                .takeSnapshotWithConfiguration_completionHandler(Some(&configuration), &block);
        }
    }

    pub fn stop(&self) {
        let controller = unsafe { self.webview.configuration().userContentController() };
        unsafe {
            controller.removeScriptMessageHandlerForName(&NSString::from_str(MESSAGE_HANDLER));
            controller.removeAllUserScripts();
            self.webview.setNavigationDelegate(None);
            self.webview.setUIDelegate(None);
            self.webview.stopLoading();
        }
        let _ = (&self.delegate, &self.ui_delegate, &self.handler);
    }
}

fn image_of(image: *mut NSImage, error: *mut NSError) -> Result<CFRetained<CGImage>, String> {
    if !error.is_null() {
        return Err(unsafe { error.as_ref() }.map_or_else(
            || "snapshot failed".to_string(),
            |error| error.localizedDescription().to_string(),
        ));
    }
    let Some(image) = (unsafe { image.as_ref() }) else {
        return Err("empty snapshot".to_string());
    };
    return unsafe { image.CGImageForProposedRect_context_hints(std::ptr::null_mut(), None, None) }
        .map(CFRetained::from)
        .ok_or_else(|| "empty snapshot".to_string());
}

pub fn remove_data_store(item: ItemId) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(identifier) =
        NSUUID::initWithUUIDString(NSUUID::alloc(), &NSString::from_str(&item.to_string()))
    else {
        return;
    };
    // Without an existing WebKit object, removal crashes on WebKit's missing main run loop.
    let _webkit = unsafe { WKWebsiteDataStore::nonPersistentDataStore(mtm) };
    let block = RcBlock::new(|_error: *mut NSError| {});
    unsafe {
        WKWebsiteDataStore::removeDataStoreForIdentifier_completionHandler(
            &identifier,
            &block,
            mtm,
        );
    }
}

pub fn content_view(root: &CALayer) -> Option<Retained<NSView>> {
    let delegate = root.delegate()?;
    let any: Retained<AnyObject> = unsafe { Retained::cast_unchecked(delegate) };
    return any.downcast::<NSView>().ok();
}
