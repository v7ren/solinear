//! An NSWindow with a layer-backed view; each decoded picture is shown by making its IOSurface the layer's contents (Core Animation converts the 4:2:0 surface).
//! Everything here runs on the main thread: the `MainThreadMarker` is proof.
use super::decode::Picture;
use crate::Result;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{msg_send, MainThreadMarker};
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSColor, NSEvent, NSEventMask, NSEventType, NSScreen, NSView, NSWindow, NSWindowOcclusionState, NSWindowStyleMask};
use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSPoint, NSRect, NSSize, NSString};
use objc2_quartz_core::{CALayer, CATextLayer, CATransaction};

pub struct Window {
    app: Retained<NSApplication>,
    window: Retained<NSWindow>,
    view: Retained<NSView>,
    layer: Retained<CALayer>,
    /// The picture on screen: held so VideoToolbox does not reuse its surface under the layer.
    shown: Option<Picture>,
    /// The stats overlay: a translucent dark box and its text, sublayers above the picture, made when first shown.
    overlay: Option<(Retained<CALayer>, Retained<CATextLayer>)>,
}

impl Window {
    /// `secondary`: Some(true) puts the window on the second screen, Some(false) on the first (the one with the menu bar), None where the system would. `fullscreen` is the system's fullscreen (a borderless
    /// window of its own space), not a window made to cover the screen: a borderless NSWindow cannot become the key window without a subclass.
    pub fn new(mtm: MainThreadMarker, size: (u32, u32), secondary: Option<bool>, fullscreen: bool) -> Result<Window> {
        let app = NSApplication::sharedApplication(mtm);
        if !app.setActivationPolicy(NSApplicationActivationPolicy::Regular) {
            eprintln!("warning: macOS refused to make this a regular app (started outside the desktop session?); the window may not appear");
        } // a program that is not in an app bundle is background only until it says so
        app.finishLaunching();
        let style = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::Miniaturizable | NSWindowStyleMask::Resizable;
        // The stream's shape fitted into the chosen screen's visible frame, centred (the stream's pixels are not points: a Retina screen has twice as many). Also with `fullscreen`: leaving it by the green button gives this window.
        let screens = NSScreen::screens(mtm);
        let chosen = match secondary {
            Some(second) => Some(screens.objectAtIndex(usize::from(second && screens.count() > 1))),
            None => NSScreen::mainScreen(mtm),
        };
        let mut rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(f64::from(size.0), f64::from(size.1)));
        let fit = chosen.as_ref().map(|s| {
            let (v, bar) = (s.visibleFrame(), NSWindow::frameRectForContentRect_styleMask(rect, style, mtm).size.height - rect.size.height);
            crate::playargs::fit_points(size, (v.origin.x, v.origin.y, v.size.width, (v.size.height - bar).max(1.0)))
        });
        if let Some((_, _, w, h)) = fit {
            rect.size = NSSize::new(w, h);
        }
        let window = unsafe { NSWindow::initWithContentRect_styleMask_backing_defer(mtm.alloc(), rect, style, NSBackingStoreType::Buffered, false) };
        unsafe { window.setReleasedWhenClosed(false) }; // the Retained owns it
        let view = NSView::initWithFrame(mtm.alloc(), rect);
        // A layer-hosting view: the layer is ours, set before wantsLayer, and AppKit leaves its contents alone.
        let layer = CALayer::new();
        view.setLayer(Some(&layer));
        view.setWantsLayer(true);
        layer.setContentsGravity(&NSString::from_str("resizeAspect")); // the letterbox: the picture keeps its shape, the window's black shows around it
        window.setBackgroundColor(Some(&NSColor::blackColor()));
        window.setContentView(Some(&view));
        window.setTitle(&NSString::from_str("solclient"));
        window.setAcceptsMouseMovedEvents(true);
        match (fit, secondary) {
            (Some((x, y, _, _)), _) => window.setFrameOrigin(NSPoint::new(x, y)),
            (None, None) => window.center(),
            (None, Some(_)) => {
                let screen = chosen.as_ref().ok_or("no screen")?;
                let (s, w) = (screen.frame(), window.frame());
                window.setFrameOrigin(NSPoint::new(s.origin.x + (s.size.width - w.size.width) / 2.0, s.origin.y + (s.size.height - w.size.height) / 2.0));
            }
        }
        let _: () = unsafe { msg_send![&app, activateIgnoringOtherApps: true] }; // activate() is macOS 14 and later
        window.makeKeyAndOrderFront(None);
        window.orderFrontRegardless(); // in front even when the app was started in the background and activation is refused
        if fullscreen {
            window.toggleFullScreen(None);
        }
        Ok(Window { app, window, view, layer, shown: None, overlay: None })
    }

    /// Hands every pending event to `each` (which may keep it), then to AppKit, except key events: nothing in the view takes them, and AppKit would answer each with the system alert sound.
    /// False once the window is closed.
    pub fn pump(&mut self, mut each: impl FnMut(&NSEvent)) -> bool {
        loop {
            let event = unsafe { self.app.nextEventMatchingMask_untilDate_inMode_dequeue(NSEventMask::Any, Some(&NSDate::distantPast()), NSDefaultRunLoopMode, true) };
            let Some(event) = event else { break };
            each(&event);
            if !matches!(event.r#type(), NSEventType::KeyDown | NSEventType::KeyUp) {
                self.app.sendEvent(&event);
            }
        }
        self.app.updateWindows();
        self.window.isVisible() || self.window.isMiniaturized()
    }

    /// The view's size in points.
    pub fn client(&self) -> (f64, f64) {
        let s = self.view.frame().size;
        (s.width, s.height)
    }

    pub fn foreground(&self) -> bool {
        self.window.isKeyWindow()
    }

    pub fn show(&mut self, picture: Picture) {
        let ptr = picture.surface() as *const AnyObject;
        if ptr.is_null() {
            return; // a buffer without an IOSurface cannot be shown: the frame is skipped
        }
        // SAFETY: an IOSurfaceRef is an object Core Animation takes as `contents`; the surface is alive as long as `picture` is.
        let surface = unsafe { &*ptr };
        unsafe {
            CATransaction::begin();
            CATransaction::setDisableActions(true); // no cross-fade between pictures
            self.layer.setContents(Some(surface));
            CATransaction::commit();
        }
        self.shown = Some(picture);
    }

    /// The stats text in the box at the top left (white Menlo 13 pt on translucent dark, rounded), or None to hide it. Called about once a second, never per frame; inside a transaction without actions.
    pub fn set_overlay(&mut self, text: Option<&str>) {
        let scale = self.window.backingScaleFactor();
        CATransaction::begin();
        CATransaction::setDisableActions(true); // before the layers are added: the box must not fade in
        let (boxl, label) = self.overlay.get_or_insert_with(|| {
            let (boxl, label) = (CALayer::new(), CATextLayer::new());
            boxl.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.0, 0.0, 0.62).CGColor()));
            boxl.setCornerRadius(6.0);
            label.setFontSize(13.0); // the text layer's default colour is white
            label.setWrapped(false);
            let font = NSString::from_str("Menlo-Regular"); // an NSString is a CFString
            // SAFETY: the layer takes a CFString (a font name) for `font`.
            unsafe { label.setFont(Some(&*(Retained::as_ptr(&font) as *const _))) };
            boxl.addSublayer(&label);
            self.layer.addSublayer(&boxl);
            (boxl, label)
        });
        boxl.setHidden(text.is_none());
        if let Some(t) = text {
            let (cols, rows) = (t.lines().map(|l| l.chars().count()).max().unwrap_or(0), t.lines().count());
            let (w, h) = (cols as f64 * 7.9 + 16.0, rows as f64 * 16.0 + 12.0); // Menlo 13 pt: 7.83 pt a character
            let top = self.layer.bounds().size.height - h - 10.0; // a layer's origin is at the bottom left
            boxl.setFrame(NSRect::new(NSPoint::new(10.0, top), NSSize::new(w, h)));
            label.setFrame(NSRect::new(NSPoint::new(8.0, 6.0), NSSize::new(w - 16.0, h - 12.0)));
            boxl.setContentsScale(scale); // sharp on a Retina screen
            label.setContentsScale(scale);
            let s = NSString::from_str(t);
            let s: &AnyObject = &s;
            unsafe { label.setString(Some(s)) };
        }
        CATransaction::commit();
    }

    /// (visible, the `--stats` window line): what the system says about the window right now.
    pub fn probe(&self) -> (bool, String) {
        let (w, f) = (&self.window, self.window.frame());
        let screen = w.screen().map_or("none".into(), |s| s.localizedName().to_string());
        let (vis, occ) = (w.isVisible(), w.occlusionState().contains(NSWindowOcclusionState::Visible));
        (vis && occ, format!("window: visible {vis}, on screen \"{screen}\" {}x{} at {},{}, occlusion visible {occ}, refresh {} Hz", f.size.width, f.size.height, f.origin.x, f.origin.y, self.refresh_hz()))
    }

    /// The refresh rate of the window's screen (`maximumFramesPerSecond`), 60 when it has none.
    pub fn refresh_hz(&self) -> u32 {
        // maximumFramesPerSecond is macOS 12+: asked only where the screen answers it, else 60; 0 is taken as 60
        let hz = self.window.screen().map_or(0, |s| if unsafe { msg_send![&*s, respondsToSelector: objc2::sel!(maximumFramesPerSecond)] } { s.maximumFramesPerSecond() } else { 0 });
        (if hz == 0 { 60 } else { hz }).clamp(24, 360) as u32
    }

    pub fn occluded(&self) -> bool {
        !self.window.occlusionState().contains(NSWindowOcclusionState::Visible)
    }

    pub fn close(&self) {
        self.window.close();
    }
}
