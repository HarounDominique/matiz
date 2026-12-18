//! Indicador fijo, aviso al cambiar y primitivas de dibujo compartidas con el panel.

use crate::winutil::{text_on, wide};
use crate::App;
use std::ffi::c_void;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

// Paleta oscura al estilo de Windows 11 (COLORREF: 0x00BBGGRR).
/// Fondo de las ventanas (panel, tarjetas).
pub const BG: u32 = 0x202020;
/// Superficie elevada (teselas, botones secundarios).
pub const SURFACE: u32 = 0x2B2B2B;
pub const SURFACE_HOVER: u32 = 0x323232;
/// Contorno fino de superficies y separadores.
pub const STROKE: u32 = 0x3A3A3A;
pub const TEXT: u32 = 0xF2F2F2;
/// Texto secundario.
pub const DIM: u32 = 0x9E9E9E;
/// Texto terciario (pistas, desactivado).
pub const FAINT: u32 = 0x6E6E6E;

/// Iconos de Segoe Fluent Icons (o Segoe MDL2 Assets en Windows 10).
pub mod glyph {
    pub const CLOSE: &str = "\u{E8BB}";
    pub const ADD: &str = "\u{E710}";
    pub const EDIT: &str = "\u{E70F}";
    pub const REMOVE: &str = "\u{E711}";
    pub const FULL: &str = "\u{E740}";
    pub const SHRINK: &str = "\u{E73F}";
    pub const CHECK: &str = "\u{E73E}";
    pub const SEARCH: &str = "\u{E721}";
    pub const WINDOWS: &str = "\u{E737}";
}

pub struct Fonts {
    /// Texto normal (14).
    pub normal: HFONT,
    /// Texto destacado (14, seminegrita).
    pub bold: HFONT,
    /// Aviso grande al cambiar de espacio.
    pub big: HFONT,
    /// Pie y textos secundarios (12).
    pub small: HFONT,
    /// Títulos (20, seminegrita).
    pub title: HFONT,
    /// Subtítulos (16, seminegrita).
    pub subtitle: HFONT,
    /// Tachada, para las pestañas cerradas.
    pub strike: HFONT,
    /// Iconos (16) y pequeños (12).
    pub icons: HFONT,
    pub icons_small: HFONT,
}

unsafe fn face_exists(name: &str) -> bool {
    let f = font_face(name, 14, 400, false);
    let dc = GetDC(null_mut());
    let old = SelectObject(dc, f as HGDIOBJ);
    let mut buf = [0u16; 64];
    let n = GetTextFaceW(dc, buf.len() as i32, buf.as_mut_ptr());
    SelectObject(dc, old);
    ReleaseDC(null_mut(), dc);
    DeleteObject(f as HGDIOBJ);
    n > 0 && String::from_utf16_lossy(&buf[..(n as usize - 1).min(63)]).eq_ignore_ascii_case(name)
}

unsafe fn font_face(face: &str, px: i32, weight: i32, strike: bool) -> HFONT {
    let face = wide(face);
    CreateFontW(
        -px,
        0,
        0,
        0,
        weight,
        0,
        0,
        strike as u32,
        DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        CLEARTYPE_QUALITY as u32,
        0,
        face.as_ptr(),
    )
}

pub unsafe fn fonts(scale: f32) -> Fonts {
    let s = |v: f32| (v * scale).round() as i32;
    let pick = |a: &str, b: &str| if face_exists(a) { a.to_string() } else { b.to_string() };
    let text_face = pick("Segoe UI Variable Text", "Segoe UI");
    let display = pick("Segoe UI Variable Display", "Segoe UI");
    let icon_face = pick("Segoe Fluent Icons", "Segoe MDL2 Assets");
    Fonts {
        normal: font_face(&text_face, s(14.0), 400, false),
        bold: font_face(&text_face, s(14.0), 600, false),
        big: font_face(&display, s(26.0), 600, false),
        small: font_face(&text_face, s(12.0), 400, false),
        title: font_face(&display, s(20.0), 600, false),
        subtitle: font_face(&display, s(16.0), 600, false),
        strike: font_face(&text_face, s(14.0), 400, true),
        icons: font_face(&icon_face, s(16.0), 400, false),
        icons_small: font_face(&icon_face, s(12.0), 400, false),
    }
}

pub unsafe fn work_area_of(h: HWND) -> RECT {
    let mon = MonitorFromWindow(h, MONITOR_DEFAULTTOPRIMARY);
    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    GetMonitorInfoW(mon, &mut mi);
    mi.rcWork
}

pub unsafe fn primary_work_area() -> RECT {
    let mut r: RECT = std::mem::zeroed();
    SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut r as *mut RECT as *mut c_void, 0);
    r
}

pub unsafe fn text_width(f: HFONT, s: &str) -> i32 {
    let hdc = GetDC(null_mut());
    let old = SelectObject(hdc, f as HGDIOBJ);
    let w: Vec<u16> = s.encode_utf16().collect();
    let mut sz = SIZE { cx: 0, cy: 0 };
    GetTextExtentPoint32W(hdc, w.as_ptr(), w.len() as i32, &mut sz);
    SelectObject(hdc, old);
    ReleaseDC(null_mut(), hdc);
    sz.cx
}

pub unsafe fn fill(hdc: HDC, r: &RECT, color: u32) {
    let b = CreateSolidBrush(color);
    FillRect(hdc, r, b);
    DeleteObject(b as HGDIOBJ);
}

pub unsafe fn text(hdc: HDC, s: &str, r: &RECT, color: u32, f: HFONT, flags: u32) {
    if s.is_empty() {
        return;
    }
    // Búfer propio, terminado en nulo y con holgura: DrawTextW recibe un puntero mutable.
    let mut w: Vec<u16> = s.encode_utf16().collect();
    let len = w.len() as i32;
    w.extend([0u16; 8]);
    let mut r = *r;
    SelectObject(hdc, f as HGDIOBJ);
    SetTextColor(hdc, color);
    DrawTextW(hdc, w.as_mut_ptr(), len, &mut r, flags | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX);
}

pub fn rect(l: i32, t: i32, r: i32, b: i32) -> RECT {
    RECT { left: l, top: t, right: r, bottom: b }
}

pub fn label(app: &App, i: usize) -> String {
    format!("{}  {}", i + 1, app.cfg.espacios[i].nombre)
}

// ---------- Indicador fijo ----------

pub unsafe fn layout_overlay(app: &App) {
    let h = app.overlay;
    if app.cfg.indicador == "oculto" {
        ShowWindow(h, SW_HIDE);
        return;
    }
    let s = app.scale;
    let pad = (12.0 * s) as i32;
    let ht = (26.0 * s) as i32;
    let w = text_width(app.fonts.bold, &label(app, app.current)) + pad * 2;
    let wa = primary_work_area();
    let m = (6.0 * s) as i32;
    let pos = app.cfg.indicador.as_str();
    let x = if pos.ends_with("izquierda") {
        wa.left + m
    } else if pos.ends_with("derecha") {
        wa.right - w - m
    } else {
        (wa.left + wa.right - w) / 2
    };
    let y = if pos.starts_with("abajo") { wa.bottom - ht - m } else { wa.top + m };
    // Si el usuario lo arrastró y ese punto sigue en una pantalla conectada, manda su posición.
    let (x, y) = match app.overlay_pos {
        Some((px, py)) if !MonitorFromPoint(POINT { x: px, y: py }, MONITOR_DEFAULTTONULL).is_null() => (px, py),
        _ => (x, y),
    };
    // Siempre dentro de su pantalla (puede ir encima de la barra de tareas: se mantiene por delante de ella).
    let (x, y) = {
        let mon = MonitorFromPoint(POINT { x: x + w / 2, y: y + ht / 2 }, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(mon, &mut mi);
        let wa = mi.rcMonitor;
        (x.clamp(wa.left, (wa.right - w).max(wa.left)), y.clamp(wa.top, (wa.bottom - ht).max(wa.top)))
    };
    let c = app.colors[app.current];
    let text = label(app, app.current);
    render_pill(h, rect(x, y, x + w, y + ht), &Pill { radius: ht as f32 / 2.0, bg: c, label: &text, font: app.fonts.bold, alpha: 245 });
}

// ---------- Aviso al cambiar ----------

pub unsafe fn show_toast(app: &App, near: HWND) {
    let h = app.toast;
    let s = app.scale;
    let pad = (28.0 * s) as i32;
    let ht = (64.0 * s) as i32;
    let w = text_width(app.fonts.big, &app.toast_text) + pad * 2;
    let wa = work_area_of(near);
    let x = (wa.left + wa.right - w) / 2;
    let y = (wa.top + wa.bottom - ht) / 2;
    let pill = Pill { radius: 16.0 * s, bg: app.toast_color, label: &app.toast_text, font: app.fonts.big, alpha: 248 };
    render_pill(h, rect(x, y, x + w, y + ht), &pill);
}

/// Cobertura (0..1) de un rectángulo redondeado de w×h en el píxel (x, y), con antialiasing de un píxel.
/// Devuelve también la distancia al borde (negativa dentro) para dibujar el contorno.
pub fn rounded_coverage(x: i32, y: i32, w: i32, h: i32, radius: f32) -> (f32, f32) {
    let (hw, hh) = (w as f32 / 2.0, h as f32 / 2.0);
    let r = radius.min(hw).min(hh);
    let qx = (x as f32 + 0.5 - hw).abs() - (hw - r);
    let qy = (y as f32 + 0.5 - hh).abs() - (hh - r);
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r;
    ((0.5 - outside).clamp(0.0, 1.0), outside)
}

struct Pill<'a> {
    radius: f32,
    bg: u32,
    label: &'a str,
    font: HFONT,
    alpha: u8,
}

/// Dibuja una píldora con alfa por píxel (bordes suaves) y la coloca en `at` con UpdateLayeredWindow.
unsafe fn render_pill(h: HWND, at: RECT, pill: &Pill) {
    let (x, y, w, ht) = (at.left, at.top, at.right - at.left, at.bottom - at.top);
    let Pill { radius, bg, label, font: f, alpha } = *pill;
    if w <= 0 || ht <= 0 {
        return;
    }
    let screen = GetDC(null_mut());
    let mem = CreateCompatibleDC(screen);
    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = w;
    bmi.bmiHeader.biHeight = -ht;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;
    let mut bits: *mut c_void = null_mut();
    let dib = CreateDIBSection(mem, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if dib.is_null() || bits.is_null() {
        DeleteDC(mem);
        ReleaseDC(null_mut(), screen);
        return;
    }
    let old = SelectObject(mem, dib as HGDIOBJ);

    // Fondo opaco y texto encima (ClearType sobre fondo sólido); el alfa se calcula después.
    let r = rect(0, 0, w, ht);
    fill(mem, &r, bg);
    SetBkMode(mem, TRANSPARENT as _);
    text(mem, label, &r, text_on(bg), f, DT_CENTER);
    GdiFlush();

    let px = std::slice::from_raw_parts_mut(bits as *mut u32, (w * ht) as usize);
    for yy in 0..ht {
        for xx in 0..w {
            let (cov, dist) = rounded_coverage(xx, yy, w, ht, radius);
            let i = (yy * w + xx) as usize;
            if cov <= 0.0 {
                px[i] = 0;
                continue;
            }
            // Contorno fino algo más oscuro para separar la píldora de fondos del mismo color.
            let shade = if dist > -1.25 { 0.80 } else { 1.0 };
            let a = (cov * 255.0).round() as u32;
            let p = px[i];
            let ch = |v: u32| (((v & 0xFF) as f32 * shade * cov).round() as u32).min(a);
            px[i] = (a << 24) | (ch(p >> 16) << 16) | (ch(p >> 8) << 8) | ch(p);
        }
    }

    let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: alpha, AlphaFormat: AC_SRC_ALPHA as u8 };
    let dst = POINT { x, y };
    let size = SIZE { cx: w, cy: ht };
    let src = POINT { x: 0, y: 0 };
    UpdateLayeredWindow(h, screen, &dst, &size, mem, &src, 0, &blend, ULW_ALPHA);
    SetWindowPos(h, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);

    SelectObject(mem, old);
    DeleteObject(dib as HGDIOBJ);
    DeleteDC(mem);
    ReleaseDC(null_mut(), screen);
}

pub unsafe fn round_corners(h: HWND) {
    let pref: i32 = DWMWCP_ROUND;
    DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE as _, &pref as *const i32 as *const c_void, 4);
}
