//! The real quit hook in a real `NSApplication`, with a real window that is never seen
//! (Plan 25). It has its own `main` because AppKit must run on the main thread.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    macos::run();
}

#[cfg(target_os = "macos")]
mod macos {
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, ClassBuilder, NSObject, Sel};
    use objc2::{class, msg_send, sel};
    use rusty_voice_desktop::macos_quit;

    const CANCEL: usize = 0;
    const NOW: usize = 1;
    const BORDERLESS: usize = 0;
    const TITLED_AND_CLOSABLE: usize = 1 | 2;
    const MINIATURIZABLE: usize = 1 << 2;
    const ACCESSORY: isize = 1;

    /// `terminate:` ends the process with success, which would pass for a passing test.
    extern "C-unwind" fn quitting(_: &NSObject, _: Sel, _: &AnyObject) {
        eprintln!("the app quit although it had something to ask");
        std::process::exit(1);
    }

    pub fn run() {
        // SAFETY: this is the main thread, and each message matches its AppKit declaration.
        unsafe {
            let app: Retained<AnyObject> = msg_send![class!(NSApplication), sharedApplication];
            let _: bool = msg_send![&app, setActivationPolicy: ACCESSORY];
            // Neither winit's delegate nor GPUI's answers `applicationShouldTerminate:`.
            let mut delegate = ClassBuilder::new(c"TestDelegate", class!(NSObject)).unwrap();
            delegate.add_method(
                sel!(applicationWillTerminate:),
                quitting as extern "C-unwind" fn(_, _, _),
            );
            let delegate: Retained<AnyObject> = msg_send![delegate.register(), new];
            let _: () = msg_send![&app, setDelegate: &*delegate];
            macos_quit::install();

            let answers: bool =
                msg_send![&delegate, respondsToSelector: sel!(applicationShouldTerminate:)];
            assert!(answers, "the hook is installed");
            let answer = || -> usize { msg_send![&delegate, applicationShouldTerminate: &*app] };
            assert_eq!(answer(), NOW, "nothing to ask");

            let window: Retained<AnyObject> = msg_send![class!(NSWindow), new];
            let _: () = msg_send![&window, setReleasedWhenClosed: false];
            let _: () = msg_send![&window, setStyleMask: TITLED_AND_CLOSABLE];
            let _: () = msg_send![&window, setAlphaValue: 0.0_f64];
            let _: () = msg_send![&window, orderBack: None::<&AnyObject>];
            let visible = || -> bool { msg_send![&window, isVisible] };
            assert!(visible());
            assert_eq!(answer(), NOW, "still nothing to ask");
            run_loop();
            assert!(visible(), "quitting at once leaves the window alone");

            // What Cmd+Q, `Quit` and the Dock send. The window is asked to close instead, and
            // this one does, as nothing stops it.
            macos_quit::set_asks(true);
            let _: () = msg_send![&app, terminate: None::<&AnyObject>];
            assert!(visible(), "closing waits until the quit has been refused");
            run_loop();
            assert!(!visible(), "the window was asked to close");

            assert_eq!(answer(), NOW, "without a window there is nobody to ask");
            let _: () = msg_send![&window, setStyleMask: BORDERLESS];
            let _: () = msg_send![&window, orderBack: None::<&AnyObject>];
            assert_eq!(answer(), NOW, "nor in a window that cannot be closed");
            let _: () = msg_send![&window, setStyleMask: TITLED_AND_CLOSABLE];
            let _: () = msg_send![&window, orderBack: None::<&AnyObject>];
            assert_eq!(answer(), CANCEL);
            run_loop();
            assert!(!visible());

            // Hidden with Cmd+H, or minimised: the question has to come back into view.
            let _: () = msg_send![&window, orderBack: None::<&AnyObject>];
            let _: () = msg_send![&app, hide: None::<&AnyObject>];
            run_loop();
            let hidden = || -> bool { msg_send![&app, isHidden] };
            assert!(hidden() && !visible());
            assert_eq!(answer(), CANCEL, "hidden");
            assert!(!hidden(), "shown again");
            run_loop();
            assert!(!visible(), "asked to close");

            let _: () = msg_send![&window, setStyleMask: TITLED_AND_CLOSABLE | MINIATURIZABLE];
            let _: () = msg_send![&window, orderBack: None::<&AnyObject>];
            let _: () = msg_send![&window, miniaturize: None::<&AnyObject>];
            run_loop();
            let minimised = || -> bool { msg_send![&window, isMiniaturized] };
            assert!(minimised());
            assert_eq!(answer(), CANCEL, "minimised");
            run_loop();
            assert!(!minimised() && !visible(), "asked to close");

            macos_quit::set_asks(false);
            assert_eq!(answer(), NOW, "answered");
            let _: () = msg_send![&window, close];
        }
        println!("macos_quit: ok");
    }

    /// Lets AppKit do what is due.
    unsafe fn run_loop() {
        // SAFETY: as in `run`.
        unsafe {
            let soon: Retained<AnyObject> =
                msg_send![class!(NSDate), dateWithTimeIntervalSinceNow: 0.3_f64];
            let run_loop: Retained<AnyObject> = msg_send![class!(NSRunLoop), currentRunLoop];
            let _: () = msg_send![&run_loop, runUntilDate: &*soon];
        }
    }
}
