use std::path::PathBuf;
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplicationDidChangeScreenParametersNotification, NSWorkspace, NSWorkspaceActiveSpaceDidChangeNotification,
    NSWorkspaceDidActivateApplicationNotification, NSWorkspaceDidLaunchApplicationNotification,
    NSWorkspaceDidMountNotification, NSWorkspaceDidTerminateApplicationNotification, NSWorkspaceDidWakeNotification,
    NSWorkspaceScreensDidSleepNotification, NSWorkspaceScreensDidWakeNotification, NSWorkspaceVolumeURLKey,
};
use objc2_av_foundation::AVPlayerItemFailedToPlayToEndTimeNotification;
use objc2_foundation::{
    NSDistributedNotificationCenter, NSNotification, NSNotificationCenter, NSNotificationSuspensionBehavior, NSObject,
    NSObjectProtocol, NSOperationQueue, NSProcessInfoPowerStateDidChangeNotification,
    NSProcessInfoThermalStateDidChangeNotification, NSString, NSSystemClockDidChangeNotification,
    NSSystemTimeZoneDidChangeNotification, NSURL,
};

use crate::app::{Event, post};
use crate::platform::power::PowerObserver;

type Subscription = (Retained<NSNotificationCenter>, Retained<ProtocolObject<dyn NSObjectProtocol>>);

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    struct LockObserver;

    unsafe impl NSObjectProtocol for LockObserver {}

    impl LockObserver {
        #[unsafe(method(screenLocked:))]
        fn screen_locked(&self, _notification: &NSNotification) {
            post(Event::ScreenLocked);
        }

        #[unsafe(method(screenUnlocked:))]
        fn screen_unlocked(&self, _notification: &NSNotification) {
            post(Event::ScreenUnlocked);
        }

        #[unsafe(method(screensaverStarted:))]
        fn screensaver_started(&self, _notification: &NSNotification) {
            post(Event::ScreensaverChanged(true));
        }

        #[unsafe(method(screensaverStopped:))]
        fn screensaver_stopped(&self, _notification: &NSNotification) {
            post(Event::ScreensaverChanged(false));
        }
    }
);

impl LockObserver {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        return unsafe { msg_send![super(this), init] };
    }
}

pub struct Observers {
    subscriptions: Vec<Subscription>,
    _power_source: PowerObserver,
    lock_center: Option<Retained<NSDistributedNotificationCenter>>,
    lock_observer: Option<Retained<LockObserver>>,
}

impl Observers {
    pub(crate) const fn disabled() -> Self {
        Self {
            subscriptions: Vec::new(),
            _power_source: PowerObserver::disabled(),
            lock_center: None,
            lock_observer: None,
        }
    }

    #[allow(clippy::too_many_lines)]
    pub fn install(mtm: MainThreadMarker) -> Self {
        if crate::staging_active() {
            return Self::disabled();
        }
        let mut subscriptions = Vec::new();
        let queue = NSOperationQueue::mainQueue();

        let workspace_center = NSWorkspace::sharedWorkspace().notificationCenter();
        let spaces_block = RcBlock::new(|_notification: NonNull<NSNotification>| {
            post(Event::SpacesChanged);
        });
        let spaces = unsafe {
            workspace_center.addObserverForName_object_queue_usingBlock(
                Some(NSWorkspaceActiveSpaceDidChangeNotification),
                None,
                Some(&queue),
                &spaces_block,
            )
        };
        subscriptions.push((workspace_center.clone(), spaces));

        let frontmost_block = RcBlock::new(|_notification: NonNull<NSNotification>| {
            post(Event::FrontmostChanged);
        });
        for name in [
            unsafe { NSWorkspaceDidActivateApplicationNotification },
            unsafe { NSWorkspaceDidLaunchApplicationNotification },
            unsafe { NSWorkspaceDidTerminateApplicationNotification },
        ] {
            let token = unsafe {
                workspace_center.addObserverForName_object_queue_usingBlock(
                    Some(name),
                    None,
                    Some(&queue),
                    &frontmost_block,
                )
            };
            subscriptions.push((workspace_center.clone(), token));
        }

        let sleep_block = RcBlock::new(|_notification: NonNull<NSNotification>| {
            post(Event::DisplayAsleep(true));
        });
        let sleep = unsafe {
            workspace_center.addObserverForName_object_queue_usingBlock(
                Some(NSWorkspaceScreensDidSleepNotification),
                None,
                Some(&queue),
                &sleep_block,
            )
        };
        subscriptions.push((workspace_center.clone(), sleep));

        let wake_block = RcBlock::new(|_notification: NonNull<NSNotification>| {
            post(Event::DisplayAsleep(false));
        });
        let wake = unsafe {
            workspace_center.addObserverForName_object_queue_usingBlock(
                Some(NSWorkspaceScreensDidWakeNotification),
                None,
                Some(&queue),
                &wake_block,
            )
        };
        subscriptions.push((workspace_center.clone(), wake));

        let app_center = NSNotificationCenter::defaultCenter();
        let screens_block = RcBlock::new(|_notification: NonNull<NSNotification>| {
            post(Event::DisplayChanged);
        });
        let screens = unsafe {
            app_center.addObserverForName_object_queue_usingBlock(
                Some(NSApplicationDidChangeScreenParametersNotification),
                None,
                Some(&queue),
                &screens_block,
            )
        };
        subscriptions.push((app_center, screens));

        let power_block = RcBlock::new(|_notification: NonNull<NSNotification>| {
            post(Event::LowPowerChanged);
        });
        let center = NSNotificationCenter::defaultCenter();
        let power = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(NSProcessInfoPowerStateDidChangeNotification),
                None,
                Some(&queue),
                &power_block,
            )
        };
        subscriptions.push((center, power));

        let thermal_block = RcBlock::new(|_notification: NonNull<NSNotification>| {
            post(Event::ThermalChanged);
        });
        let center = NSNotificationCenter::defaultCenter();
        let thermal = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(NSProcessInfoThermalStateDidChangeNotification),
                None,
                Some(&queue),
                &thermal_block,
            )
        };
        subscriptions.push((center, thermal));

        let clock_block = RcBlock::new(|_notification: NonNull<NSNotification>| post(Event::CalendarClockChanged));
        let center = NSNotificationCenter::defaultCenter();
        for name in [unsafe { NSSystemClockDidChangeNotification }, unsafe { NSSystemTimeZoneDidChangeNotification }] {
            let token = unsafe {
                center.addObserverForName_object_queue_usingBlock(Some(name), None, Some(&queue), &clock_block)
            };
            subscriptions.push((center.clone(), token));
        }

        let wake_system_block = RcBlock::new(|_notification: NonNull<NSNotification>| {
            post(Event::SystemWake);
        });
        let wake_system = unsafe {
            workspace_center.addObserverForName_object_queue_usingBlock(
                Some(NSWorkspaceDidWakeNotification),
                None,
                Some(&queue),
                &wake_system_block,
            )
        };
        subscriptions.push((workspace_center.clone(), wake_system));

        let mount_block = RcBlock::new(|notification: NonNull<NSNotification>| {
            if let Some(volume) = mounted(unsafe { notification.as_ref() }) {
                post(Event::DiskMounted(volume));
            }
        });
        let mount = unsafe {
            workspace_center.addObserverForName_object_queue_usingBlock(
                Some(NSWorkspaceDidMountNotification),
                None,
                Some(&queue),
                &mount_block,
            )
        };
        subscriptions.push((workspace_center, mount));

        let failure_block = RcBlock::new(|_notification: NonNull<NSNotification>| post(Event::VideoFailed));
        let center = NSNotificationCenter::defaultCenter();
        let failure = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(AVPlayerItemFailedToPlayToEndTimeNotification),
                None,
                Some(&queue),
                &failure_block,
            )
        };
        subscriptions.push((center, failure));

        let lock_center = NSDistributedNotificationCenter::defaultCenter();
        let lock_observer = LockObserver::new(mtm);
        unsafe {
            lock_center.addObserver_selector_name_object_suspensionBehavior(
                AsRef::<AnyObject>::as_ref(&*lock_observer),
                sel!(screenLocked:),
                Some(&NSString::from_str("com.apple.screenIsLocked")),
                None,
                NSNotificationSuspensionBehavior::DeliverImmediately,
            );
            lock_center.addObserver_selector_name_object_suspensionBehavior(
                AsRef::<AnyObject>::as_ref(&*lock_observer),
                sel!(screenUnlocked:),
                Some(&NSString::from_str("com.apple.screenIsUnlocked")),
                None,
                NSNotificationSuspensionBehavior::DeliverImmediately,
            );
            lock_center.addObserver_selector_name_object_suspensionBehavior(
                AsRef::<AnyObject>::as_ref(&*lock_observer),
                sel!(screensaverStarted:),
                Some(&NSString::from_str("com.apple.screensaver.didstart")),
                None,
                NSNotificationSuspensionBehavior::DeliverImmediately,
            );
            lock_center.addObserver_selector_name_object_suspensionBehavior(
                AsRef::<AnyObject>::as_ref(&*lock_observer),
                sel!(screensaverStopped:),
                Some(&NSString::from_str("com.apple.screensaver.didstop")),
                None,
                NSNotificationSuspensionBehavior::DeliverImmediately,
            );
        }

        return Self {
            subscriptions,
            _power_source: PowerObserver::install(mtm),
            lock_center: Some(lock_center),
            lock_observer: Some(lock_observer),
        };
    }
}

/// Where the disk of a notification is.
fn mounted(notification: &NSNotification) -> Option<PathBuf> {
    let about = notification.userInfo()?;
    let url = about.objectForKey(unsafe { NSWorkspaceVolumeURLKey })?.downcast::<NSURL>().ok()?;
    return Some(PathBuf::from(url.path()?.to_string()));
}

impl Drop for Observers {
    fn drop(&mut self) {
        for (center, token) in &self.subscriptions {
            unsafe { center.removeObserver(AsRef::<AnyObject>::as_ref(&**token)) };
        }
        if let (Some(center), Some(observer)) = (&self.lock_center, &self.lock_observer) {
            unsafe { center.removeObserver(AsRef::<AnyObject>::as_ref(&**observer)) };
        }
    }
}

#[cfg(test)]
mod tests {
    use objc2_foundation::NSDictionary;

    use super::*;

    #[test]
    fn disabled_observers_hold_no_system_subscriptions() {
        let observers = Observers::disabled();
        assert!(observers.subscriptions.is_empty());
        assert!(observers.lock_center.is_none() && observers.lock_observer.is_none());
    }

    #[test]
    fn macos_tells_where_a_disk_was_mounted() {
        let told = |about: Option<&NSDictionary>| {
            let name = unsafe { NSWorkspaceDidMountNotification };
            let notification = unsafe { NSNotification::notificationWithName_object_userInfo(name, None, about) };
            return mounted(&notification);
        };
        let url = NSURL::fileURLWithPath(&NSString::from_str("/Volumes/My Films"));
        let about =
            NSDictionary::from_slices(&[unsafe { NSWorkspaceVolumeURLKey }], &[AsRef::<AnyObject>::as_ref(&*url)]);
        let about = unsafe { about.cast_unchecked() };
        assert_eq!(told(Some(about)), Some(PathBuf::from("/Volumes/My Films")));
        assert_eq!(told(None), None);
    }
}
