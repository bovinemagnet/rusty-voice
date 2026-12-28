//! Lets the app ask about unsaved melody edits when macOS tells it to quit (Plan 25).
//!
//! Cmd+Q, `Quit` in the menu or the Dock, and logging out all send `terminate:` to the
//! application. Only its delegate can refuse, through `applicationShouldTerminate:`, which
//! the delegates of winit 0.30 and GPUI 0.3 do not have. [`install`] adds it. A quit that is
//! refused becomes a request to close the window, which asks (Plan 24).
//!
//! This is the only `unsafe` code in the app itself.

use std::cell::Cell;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Imp, Sel};
use objc2::{class, ffi, msg_send, sel};

/// `NSTerminateCancel` and `NSTerminateNow`. `NSTerminateLater` is not used, as AppKit then
/// waits in a mode in which the question might not be drawn.
const CANCEL: usize = 0;
const NOW: usize = 1;
/// `NSWindowStyleMaskClosable`.
const CLOSABLE: usize = 1 << 1;

type ShouldTerminate = extern "C-unwind" fn(&AnyObject, Sel, &AnyObject) -> usize;

thread_local! {
    /// The interface and AppKit share the main thread.
    static ASKS: Cell<bool> = const { Cell::new(false) };
}

/// Says whether quitting now would have to ask first. The frontends keep this up to date,
/// as AppKit asks a function that cannot reach the controller.
pub fn set_asks(asks: bool) {
    ASKS.set(asks);
}

#[must_use]
pub fn asks() -> bool {
    ASKS.get()
}

/// Adds the missing method to the application's delegate. Call it on the main thread once
/// the frontend has set its delegate.
pub fn install() {
    // SAFETY: called on the main thread. `should_terminate` has the arguments and result
    // that the type string and AppKit's declaration give it (`NSUInteger` is `usize`), and
    // `Imp` is how the runtime takes any method.
    let added = unsafe {
        let app: Retained<AnyObject> = msg_send![class!(NSApplication), sharedApplication];
        let delegate: Option<Retained<AnyObject>> = msg_send![&app, delegate];
        delegate.is_some_and(|delegate| {
            ffi::class_addMethod(
                std::ptr::from_ref(delegate.class()).cast_mut(),
                sel!(applicationShouldTerminate:),
                std::mem::transmute::<ShouldTerminate, Imp>(should_terminate),
                c"Q@:@".as_ptr(),
            )
            .as_bool()
        })
    };
    if !added {
        eprintln!("Quitting will not ask about unsaved melody edits: no hook could be added.");
    }
}

extern "C-unwind" fn should_terminate(_: &AnyObject, _: Sel, app: &AnyObject) -> usize {
    if !asks() {
        return NOW;
    }
    // Without a window nobody could answer, and the app could never be quit.
    let Some(window) = open_window(app) else {
        return NOW;
    };
    // SAFETY: AppKit calls this on the main thread, and both actions take a sender that may
    // be nil. `performClose:` is sent once the quit has been refused, outside the frontend's
    // event.
    unsafe {
        // The question cannot be seen while the app is hidden (Cmd+H).
        let _: () = msg_send![app, unhide: None::<&AnyObject>];
        let _: () = msg_send![
            &window,
            performSelector: sel!(performClose:),
            withObject: None::<&AnyObject>,
            afterDelay: 0.0_f64
        ];
    }
    CANCEL
}

/// The app's window: on screen, minimised, or hidden with the app, which makes it count as
/// neither. A closed window can stay in the list.
fn open_window(app: &AnyObject) -> Option<Retained<AnyObject>> {
    // SAFETY: only called on the main thread, and each message matches its AppKit
    // declaration. The index stays below the count.
    unsafe {
        let hidden: bool = msg_send![app, isHidden];
        let windows: Retained<AnyObject> = msg_send![app, windows];
        let count: usize = msg_send![&windows, count];
        (0..count)
            .map(|i| -> Retained<AnyObject> { msg_send![&windows, objectAtIndex: i] })
            .find(|window| {
                let style: usize = msg_send![window, styleMask];
                let visible: bool = msg_send![window, isVisible];
                let minimised: bool = msg_send![window, isMiniaturized];
                style & CLOSABLE != 0 && (visible || minimised || hidden)
            })
    }
}
