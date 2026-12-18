//! Icono de la bandeja (círculo del color del espacio actual) e inicio con Windows.

use crate::winutil::wide;
use std::ffi::c_void;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const ICON_ID: u32 = 1;

/// Círculo relleno con borde suave, del color dado (COLORREF).
pub unsafe fn color_icon(color: u32) -> HICON {
    let size = GetSystemMetrics(SM_CXSMICON).max(16);
    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = size;
    bmi.bmiHeader.biHeight = -size;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;
    let mut bits: *mut c_void = null_mut();
    let hdc = GetDC(null_mut());
    let color_bmp = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    ReleaseDC(null_mut(), hdc);
    if color_bmp.is_null() || bits.is_null() {
        return LoadIconW(null_mut(), IDI_APPLICATION);
    }
    let px = std::slice::from_raw_parts_mut(bits as *mut u32, (size * size) as usize);
    let (r, g, b) = (color & 0xFF, (color >> 8) & 0xFF, (color >> 16) & 0xFF);
    let c = size as f32 / 2.0;
    let radius = c - 1.0;
    for y in 0..size {
        for x in 0..size {
            let d = ((x as f32 + 0.5 - c).powi(2) + (y as f32 + 0.5 - c).powi(2)).sqrt();
            let a = ((radius + 0.5 - d).clamp(0.0, 1.0) * 255.0) as u32;
            // 32 bpp premultiplicado.
            let pm = |v: u32| v * a / 255;
            px[(y * size + x) as usize] = (a << 24) | (pm(r) << 16) | (pm(g) << 8) | pm(b);
        }
    }
    let row = (size as usize).div_ceil(16) * 2;
    let zeros = vec![0u8; row * size as usize];
    let mask = CreateBitmap(size, size, 1, 1, zeros.as_ptr() as *const c_void);
    let ii = ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color_bmp };
    let icon = CreateIconIndirect(&ii);
    DeleteObject(mask as HGDIOBJ);
    DeleteObject(color_bmp as HGDIOBJ);
    icon
}

fn copy_into(dst: &mut [u16], s: &str) {
    let w: Vec<u16> = s.encode_utf16().take(dst.len() - 1).collect();
    dst[..w.len()].copy_from_slice(&w);
    dst[w.len()] = 0;
}

unsafe fn base(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = ICON_ID;
    nid
}

pub unsafe fn add(hwnd: HWND, icon: HICON, tip: &str) {
    let mut nid = base(hwnd);
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = crate::WM_TRAY;
    nid.hIcon = icon;
    copy_into(&mut nid.szTip, tip);
    Shell_NotifyIconW(NIM_ADD, &nid);
}

pub unsafe fn update(hwnd: HWND, icon: HICON, tip: &str) {
    let mut nid = base(hwnd);
    nid.uFlags = NIF_ICON | NIF_TIP;
    nid.hIcon = icon;
    copy_into(&mut nid.szTip, tip);
    Shell_NotifyIconW(NIM_MODIFY, &nid);
}

pub unsafe fn notify(hwnd: HWND, title: &str, text: &str) {
    let mut nid = base(hwnd);
    nid.uFlags = NIF_INFO;
    copy_into(&mut nid.szInfoTitle, title);
    copy_into(&mut nid.szInfo, text);
    nid.dwInfoFlags = NIIF_WARNING;
    Shell_NotifyIconW(NIM_MODIFY, &nid);
}

pub unsafe fn remove(hwnd: HWND) {
    let nid = base(hwnd);
    Shell_NotifyIconW(NIM_DELETE, &nid);
}

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE: &str = "GestorVentanas";

pub fn autostart_enabled() -> bool {
    let (k, v) = (wide(RUN_KEY), wide(RUN_VALUE));
    let mut size = 0u32;
    unsafe {
        RegGetValueW(HKEY_CURRENT_USER, k.as_ptr(), v.as_ptr(), RRF_RT_REG_SZ, null_mut(), null_mut(), &mut size)
            == ERROR_SUCCESS
    }
}

pub fn set_autostart(on: bool) {
    let (k, v) = (wide(RUN_KEY), wide(RUN_VALUE));
    unsafe {
        if on {
            let Ok(exe) = std::env::current_exe() else { return };
            let data = wide(&format!("\"{}\"", exe.display()));
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                k.as_ptr(),
                v.as_ptr(),
                REG_SZ,
                data.as_ptr() as *const c_void,
                (data.len() * 2) as u32,
            );
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), v.as_ptr());
        }
    }
}
