//! macOS session/sleep signals and a native cover over WKWebView.
//! Distributed screen-lock notification is advisory; the CG session poll is a
//! second source. Real-device timing remains an acceptance test, not an API guarantee.
use super::{system_security_lock, LockReason};
use block2::RcBlock;
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2::{msg_send, MainThreadMarker};
use objc2_foundation::{
    ns_string, NSDistributedNotificationCenter, NSNotification, NSNotificationCenter, NSRect,
};
use std::{
    ffi::c_void,
    ptr::NonNull,
    sync::{
        atomic::{AtomicBool, Ordering},
        Once,
    },
};
use tauri::{AppHandle, Manager};

static INSTALL: Once = Once::new();
static SIGNALS_READY: AtomicBool = AtomicBool::new(false);
static LOCK_SEEN: AtomicBool = AtomicBool::new(false);
static HIDDEN_FOR_SECURITY: AtomicBool = AtomicBool::new(false);
static SLEEPING: AtomicBool = AtomicBool::new(false);
static SESSION_LOCKED: AtomicBool = AtomicBool::new(false);

pub fn signals_ready() -> bool {
    SIGNALS_READY.load(Ordering::Acquire)
}

pub fn resume_allowed() -> bool {
    !SLEEPING.load(Ordering::Acquire)
        && !SESSION_LOCKED.load(Ordering::Acquire)
        && workstation_locked() != Some(true)
}

#[link(name = "AppKit", kind = "framework")]
extern "C" {}
#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGSessionCopyCurrentDictionary() -> *const c_void;
}
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(value: *const c_void);
    fn CFStringCreateWithCString(
        allocator: *const c_void,
        text: *const std::ffi::c_char,
        encoding: u32,
    ) -> *const c_void;
    fn CFDictionaryGetValue(dictionary: *const c_void, key: *const c_void) -> *const c_void;
    fn CFGetTypeID(value: *const c_void) -> usize;
    fn CFBooleanGetTypeID() -> usize;
    fn CFBooleanGetValue(value: *const c_void) -> u8;
}

pub fn workstation_locked() -> Option<bool> {
    unsafe {
        let dictionary = CGSessionCopyCurrentDictionary();
        if dictionary.is_null() {
            return None;
        }
        let key = CFStringCreateWithCString(
            std::ptr::null(),
            c"CGSSessionScreenIsLocked".as_ptr(),
            0x0800_0100,
        );
        if key.is_null() {
            CFRelease(dictionary);
            return None;
        }
        let value = CFDictionaryGetValue(dictionary, key);
        let locked = if !value.is_null() && CFGetTypeID(value) == CFBooleanGetTypeID() {
            Some(CFBooleanGetValue(value) != 0)
        } else {
            // Missing private key alone is not proof that a session is unlocked.
            None
        };
        CFRelease(key);
        CFRelease(dictionary);
        locked
    }
}

pub fn install(app: &AppHandle) {
    let app = app.clone();
    INSTALL.call_once(move || {
        let callbacks_app = app.clone();
        let install_observers = move || unsafe {
            let Some(workspace_class) = AnyClass::get(c"NSWorkspace") else {
                return;
            };
            let workspace: *mut AnyObject = msg_send![workspace_class, sharedWorkspace];
            let center: *mut NSNotificationCenter = msg_send![workspace, notificationCenter];
            if !center.is_null() {
                observe(
                    &*center,
                    "NSWorkspaceWillSleepNotification",
                    &callbacks_app,
                    LockReason::Sleep,
                );
                observe(
                    &*center,
                    "NSWorkspaceDidWakeNotification",
                    &callbacks_app,
                    LockReason::Sleep,
                );
                observe(
                    &*center,
                    "NSWorkspaceSessionDidResignActiveNotification",
                    &callbacks_app,
                    LockReason::ScreenLock,
                );
                observe(
                    &*center,
                    "NSWorkspaceSessionDidBecomeActiveNotification",
                    &callbacks_app,
                    LockReason::ScreenLock,
                );
            }
            let distributed = NSDistributedNotificationCenter::defaultCenter();
            observe(
                &distributed,
                "com.apple.screenIsLocked",
                &callbacks_app,
                LockReason::ScreenLock,
            );
            // A resumed session is gated again if the lock notification was missed.
            observe(
                &distributed,
                "com.apple.screenIsUnlocked",
                &callbacks_app,
                LockReason::ScreenLock,
            );
            SIGNALS_READY.store(true, Ordering::Release);
            if workstation_locked() == Some(true) {
                receive_signal(&callbacks_app, "pollLocked", LockReason::ScreenLock);
            }
        };
        if MainThreadMarker::new().is_some() {
            install_observers();
        } else {
            let _ = app.run_on_main_thread(install_observers);
        }
        std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_millis(250));
            match workstation_locked() {
                Some(true) if !LOCK_SEEN.swap(true, Ordering::SeqCst) => {
                    receive_signal(&app, "pollLocked", LockReason::ScreenLock);
                }
                Some(false) if LOCK_SEEN.swap(false, Ordering::SeqCst) => {
                    receive_signal(&app, "pollUnlocked", LockReason::ScreenLock);
                }
                _ => (),
            }
        });
    });
}

unsafe fn observe(center: &NSNotificationCenter, name: &str, app: &AppHandle, reason: LockReason) {
    let app = app.clone();
    let signal = name.to_string();
    let callback = RcBlock::new(move |_notification: NonNull<NSNotification>| {
        receive_signal(&app, &signal, reason);
    });
    let name = objc2_foundation::NSString::from_str(name);
    // Notification center retains the block/token until process teardown.
    let _ = center.addObserverForName_object_queue_usingBlock(Some(&name), None, None, &callback);
}

fn receive_signal(app: &AppHandle, signal: &str, reason: LockReason) {
    if MainThreadMarker::new().is_none() {
        let app_main = app.clone();
        let signal = signal.to_string();
        let _ = app.run_on_main_thread(move || receive_signal(&app_main, &signal, reason));
        return;
    }
    match signal {
        "NSWorkspaceWillSleepNotification" => SLEEPING.store(true, Ordering::Release),
        "NSWorkspaceDidWakeNotification" => SLEEPING.store(false, Ordering::Release),
        "pollLocked"
        | "com.apple.screenIsLocked"
        | "NSWorkspaceSessionDidResignActiveNotification" => {
            SESSION_LOCKED.store(true, Ordering::Release)
        }
        "pollUnlocked"
        | "com.apple.screenIsUnlocked"
        | "NSWorkspaceSessionDidBecomeActiveNotification" => {
            LOCK_SEEN.store(false, Ordering::SeqCst);
            SESSION_LOCKED.store(false, Ordering::Release);
        }
        _ => (),
    }
    system_security_lock(app, reason);
}

pub fn add_cover(app: &AppHandle) -> bool {
    if MainThreadMarker::new().is_none() {
        let app_main = app.clone();
        let _ = app.run_on_main_thread(move || {
            let _ = add_cover(&app_main);
        });
        return false;
    }
    if !add_cover_on_main(app) {
        if let Some(window) = app.get_webview_window("main") {
            if window.is_visible().unwrap_or(false) && window.hide().is_ok() {
                HIDDEN_FOR_SECURITY.store(true, Ordering::Release);
            }
        }
        return false;
    }
    true
}

fn add_cover_on_main(app: &AppHandle) -> bool {
    unsafe {
        let Some(window) = app.get_webview_window("main") else {
            return false;
        };
        let Ok(pointer) = window.ns_window() else {
            return false;
        };
        let window = pointer.cast::<AnyObject>();
        if window.is_null() {
            return false;
        }
        let content: *mut AnyObject = msg_send![window, contentView];
        if content.is_null() {
            return false;
        }
        let present = find_cover(content);
        if !present.is_null() {
            return true;
        }
        let Some(view_class) = AnyClass::get(c"NSView") else {
            return false;
        };
        let Some(color_class) = AnyClass::get(c"NSColor") else {
            return false;
        };
        let bounds: NSRect = msg_send![content, bounds];
        if bounds.size.width <= 0.0 || bounds.size.height <= 0.0 {
            return false;
        }
        let alloc: *mut AnyObject = msg_send![view_class, alloc];
        let cover: *mut AnyObject = msg_send![alloc, initWithFrame: bounds];
        if cover.is_null() {
            return false;
        }
        let _: () = msg_send![cover, setIdentifier: ns_string!("git-keymaster-security-cover")];
        let _: () = msg_send![cover, setAutoresizingMask: 18usize];
        let _: () = msg_send![cover, setWantsLayer: Bool::YES];
        let layer: *mut AnyObject = msg_send![cover, layer];
        let color: *mut AnyObject = msg_send![color_class, colorWithWhite: 0.08f64, alpha: 1.0f64];
        let cg_color: *const c_void = msg_send![color, CGColor];
        if layer.is_null() || cg_color.is_null() {
            let _: () = msg_send![cover, release];
            return false;
        }
        let _: () = msg_send![layer, setBackgroundColor: cg_color];
        let _: () = msg_send![content, addSubview: cover, positioned: 1isize, relativeTo: std::ptr::null::<AnyObject>()];
        let _: () = msg_send![cover, release];
        let _: () = msg_send![content, displayIfNeeded];
        true
    }
}

pub fn remove_cover(app: &AppHandle) -> bool {
    if MainThreadMarker::new().is_none() {
        return false;
    }
    unsafe {
        let Some(window) = app.get_webview_window("main") else {
            return false;
        };
        let Ok(pointer) = window.ns_window() else {
            return false;
        };
        let window = pointer.cast::<AnyObject>();
        if window.is_null() {
            return false;
        }
        let content: *mut AnyObject = msg_send![window, contentView];
        if content.is_null() {
            return false;
        }
        let cover = find_cover(content);
        if !cover.is_null() {
            let _: () = msg_send![cover, removeFromSuperview];
        }
    }
    if HIDDEN_FOR_SECURITY.swap(false, Ordering::AcqRel) {
        if let Some(window) = app.get_webview_window("main") {
            if window.show().is_err() {
                HIDDEN_FOR_SECURITY.store(true, Ordering::Release);
                return false;
            }
        }
    }
    true
}

unsafe fn find_cover(content: *mut AnyObject) -> *mut AnyObject {
    let children: *mut AnyObject = msg_send![content, subviews];
    if children.is_null() {
        return std::ptr::null_mut();
    }
    let count: usize = msg_send![children, count];
    for index in 0..count {
        let child: *mut AnyObject = msg_send![children, objectAtIndex: index];
        let identifier: *mut AnyObject = msg_send![child, identifier];
        if identifier.is_null() {
            continue;
        }
        let equal: Bool =
            msg_send![identifier, isEqualToString: ns_string!("git-keymaster-security-cover")];
        if equal.as_bool() {
            return child;
        }
    }
    std::ptr::null_mut()
}
