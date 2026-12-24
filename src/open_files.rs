//! Files the operating system asks the app to open.
//!
//! On Windows and Linux a double-clicked file arrives as a command-line argument, which `main`
//! already handles. macOS instead sends an "open documents" event to the application delegate,
//! both at launch and while the app is running. The windowing library (winit) owns that delegate
//! and does not handle the event, so this adds the missing `application:openURLs:` method to it.

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

static PENDING: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
static WAKE: OnceLock<eframe::egui::Context> = OnceLock::new();

/// Files received since the last call.
pub fn take() -> Vec<PathBuf> {
    std::mem::take(&mut *PENDING.lock().unwrap())
}

/// Let the handler wake the UI when a file arrives while the app is idle.
pub fn set_waker(ctx: eframe::egui::Context) {
    let _ = WAKE.set(ctx);
}

#[cfg(not(target_os = "macos"))]
pub fn install() {}

#[cfg(target_os = "macos")]
pub use macos::install;

#[cfg(target_os = "macos")]
mod macos {
    use super::{PENDING, WAKE};
    use objc2::ffi;
    use objc2::runtime::{AnyClass, AnyObject, ClassBuilder, Sel};
    use objc2::{class, msg_send, sel};
    use std::ffi::{c_char, CStr};
    use std::path::PathBuf;

    /// `-[NSApplicationDelegate application:openURLs:]`
    extern "C" fn open_urls(_this: *mut AnyObject, _sel: Sel, _app: *mut AnyObject, urls: *mut AnyObject) {
        let mut paths = vec![];
        unsafe {
            let count: usize = msg_send![urls, count];
            for i in 0..count {
                let url: *mut AnyObject = msg_send![urls, objectAtIndex: i];
                let path: *mut AnyObject = msg_send![url, path];
                if path.is_null() {
                    continue;
                }
                let utf8: *const c_char = msg_send![path, UTF8String];
                if !utf8.is_null() {
                    paths.push(PathBuf::from(CStr::from_ptr(utf8).to_string_lossy().into_owned()));
                }
            }
        }
        PENDING.lock().unwrap().extend(paths);
        if let Some(ctx) = WAKE.get() {
            ctx.request_repaint();
        }
    }

    /// Runs when the application is about to finish launching: by now winit has installed its
    /// delegate, and the system has not yet delivered the files it was launched with.
    extern "C" fn will_finish_launching(_this: *mut AnyObject, _sel: Sel, _notification: *mut AnyObject) {
        unsafe {
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            let delegate: *mut AnyObject = msg_send![app, delegate];
            if delegate.is_null() {
                return;
            }
            let cls: *const AnyClass = msg_send![delegate, class];
            let imp: unsafe extern "C" fn() = std::mem::transmute(
                open_urls as extern "C" fn(*mut AnyObject, Sel, *mut AnyObject, *mut AnyObject),
            );
            // "v@:@@": returns void; takes self, _cmd and two objects.
            ffi::class_addMethod(cls as *mut _, sel!(application:openURLs:).as_ptr(), Some(imp), c"v@:@@".as_ptr());
            // Set the delegate again so AppKit notices the method it now responds to.
            let _: () = msg_send![app, setDelegate: std::ptr::null_mut::<AnyObject>()];
            let _: () = msg_send![app, setDelegate: delegate];
        }
    }

    /// Call once on the main thread before the event loop starts.
    pub fn install() {
        unsafe {
            let Some(mut builder) = ClassBuilder::new("RoughCutLaunchObserver", class!(NSObject)) else { return };
            builder.add_method(
                sel!(willFinishLaunching:),
                will_finish_launching as extern "C" fn(*mut AnyObject, Sel, *mut AnyObject),
            );
            let cls = builder.register();
            // The observer lives for the whole run of the app.
            let observer: *mut AnyObject = msg_send![cls, new];
            let name: *mut AnyObject =
                msg_send![class!(NSString), stringWithUTF8String: c"NSApplicationWillFinishLaunchingNotification".as_ptr()];
            let center: *mut AnyObject = msg_send![class!(NSNotificationCenter), defaultCenter];
            let _: () = msg_send![
                center,
                addObserver: observer,
                selector: sel!(willFinishLaunching:),
                name: name,
                object: std::ptr::null_mut::<AnyObject>()
            ];
        }
    }
}
