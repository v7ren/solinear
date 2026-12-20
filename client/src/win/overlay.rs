//! Draws the stats text (`crate::overlay`) on the swap chain's back buffer with Direct2D and DirectWrite: a few lines at the
//! top-left on a half-transparent dark box. Made only when the overlay is first shown, dropped when it is turned off.
use crate::Result;
use windows::core::{w, Interface};
use windows_numerics::Vector2;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_UNKNOWN;
use windows::Win32::Graphics::Dxgi::IDXGISurface;

/// Overlay draws that finished, process-wide (one stream per process): lets a test prove the overlay is really on screen.
static DRAWN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[doc(hidden)] // test hook
pub fn frames_drawn() -> u64 {
    DRAWN.load(std::sync::atomic::Ordering::Relaxed)
}

struct Target {
    rt: ID2D1RenderTarget,
    bg: ID2D1SolidColorBrush,
    fg: ID2D1SolidColorBrush,
}

pub struct Overlay {
    d2d: ID2D1Factory,
    dw: IDWriteFactory,
    format: IDWriteTextFormat,
    text: String,
    layout: Option<IDWriteTextLayout>,
    /// The layout's size, for the box.
    size: (f32, f32),
    target: Option<Target>,
}

impl Overlay {
    pub fn new() -> Result<Overlay> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let format = dw.CreateTextFormat(w!("Consolas"), None, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, 15.0, w!(""))?;
            Ok(Overlay { d2d, dw, format, text: String::new(), layout: None, size: (0.0, 0.0), target: None })
        }
    }

    /// The layout is rebuilt only when the text is not the one it was built for.
    pub fn set_text(&mut self, text: &str) -> Result<()> {
        if self.layout.is_some() && self.text == text {
            return Ok(());
        }
        unsafe {
            let utf16: Vec<u16> = text.encode_utf16().collect();
            let layout = self.dw.CreateTextLayout(&utf16, &self.format, 800.0, 400.0)?;
            let mut m = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut m)?;
            self.size = (m.width, m.height);
            self.layout = Some(layout);
        }
        self.text = text.into();
        Ok(())
    }

    /// Before `ResizeBuffers`: nothing may hold the back buffer.
    pub fn release_target(&mut self) {
        self.target = None;
    }

    /// One draw onto `back`, after the picture and before Present. Nothing is drawn before the first `set_text`.
    pub fn draw(&mut self, back: &ID3D11Texture2D) -> Result<()> {
        let Some(layout) = &self.layout else { return Ok(()) };
        unsafe {
            // D3D11 flip model: buffer 0 is the same object every frame; `release_target` covers a resize.
            if self.target.is_none() {
                let surface: IDXGISurface = back.cast()?;
                let props = D2D1_RENDER_TARGET_PROPERTIES {
                    pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_UNKNOWN, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    ..Default::default()
                };
                let rt = self.d2d.CreateDxgiSurfaceRenderTarget(&surface, &props)?;
                rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE); // ClearType needs an opaque target
                let brush = |r, g, b, a| rt.CreateSolidColorBrush(&D2D1_COLOR_F { r, g, b, a }, None);
                let (bg, fg) = (brush(0.0, 0.0, 0.0, 0.6)?, brush(1.0, 1.0, 1.0, 1.0)?);
                self.target = Some(Target { rt, bg, fg });
            }
            let t = self.target.as_ref().ok_or("no overlay target")?;
            t.rt.BeginDraw();
            t.rt.FillRectangle(&D2D_RECT_F { left: 6.0, top: 6.0, right: 6.0 + self.size.0 + 16.0, bottom: 6.0 + self.size.1 + 12.0 }, &t.bg);
            t.rt.DrawTextLayout(Vector2 { X: 14.0, Y: 12.0 }, layout, &t.fg, D2D1_DRAW_TEXT_OPTIONS_NONE);
            t.rt.EndDraw(None, None)?;
            DRAWN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        Ok(())
    }
}
