//! Organiza las ventanas de un espacio al abrirlo: repartidas por los monitores y en mosaico dentro de cada uno.

use std::ffi::c_void;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

fn rect(l: i32, t: i32, r: i32, b: i32) -> RECT {
    RECT { left: l, top: t, right: r, bottom: b }
}

/// Zonas de trabajo de los monitores: primero el principal y luego el resto de izquierda a derecha.
pub unsafe fn work_areas() -> Vec<RECT> {
    unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> i32 {
        let out = &mut *(data as *mut Vec<(bool, RECT)>);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(m, &mut mi) != 0 {
            out.push((mi.dwFlags & MONITORINFOF_PRIMARY != 0, mi.rcWork));
        }
        1
    }
    let mut out: Vec<(bool, RECT)> = Vec::new();
    EnumDisplayMonitors(null_mut(), std::ptr::null(), Some(each), &mut out as *mut Vec<(bool, RECT)> as LPARAM);
    out.sort_by_key(|(primary, r)| (!primary, r.left, r.top));
    out.into_iter().map(|(_, r)| r).collect()
}

/// Dónde va cada una de `n` ventanas: a partes iguales por monitor (las que sobran, a los primeros: el principal) y,
/// dentro de cada monitor, en columnas apiladas (2: mitades; 3: una a la izquierda y dos a la derecha; 4: 2×2…).
/// La segunda parte dice si la ventana está sola en su monitor (entonces se maximiza).
pub fn layout(areas: &[RECT], n: usize) -> Vec<(RECT, bool)> {
    if areas.is_empty() || n == 0 {
        return Vec::new();
    }
    let m = areas.len().min(n);
    let mut out = Vec::with_capacity(n);
    for (i, a) in areas.iter().take(m).enumerate() {
        let k = n / m + usize::from(i < n % m);
        let cols = (k as f64).sqrt().ceil() as usize;
        let (aw, ah) = (a.right - a.left, a.bottom - a.top);
        for c in 0..cols {
            // Las columnas de la derecha se llevan las ventanas de más.
            let in_col = k / cols + usize::from(c >= cols - k % cols && !k.is_multiple_of(cols));
            let x0 = a.left + aw * c as i32 / cols as i32;
            let x1 = a.left + aw * (c as i32 + 1) / cols as i32;
            for r in 0..in_col {
                let y0 = a.top + ah * r as i32 / in_col as i32;
                let y1 = a.top + ah * (r as i32 + 1) / in_col as i32;
                out.push((rect(x0, y0, x1, y1), k == 1));
            }
        }
    }
    out
}

/// Coloca una ventana en `r` (lo visible de su marco, sin los bordes invisibles de Windows 10/11).
pub unsafe fn place(h: HWND, r: RECT, maximize: bool) {
    if IsHungAppWindow(h) != 0 {
        return;
    }
    if IsIconic(h) != 0 || IsZoomed(h) != 0 {
        ShowWindow(h, SW_SHOWNOACTIVATE);
        ShowWindow(h, SW_RESTORE);
    }
    let flags = SWP_NOZORDER | SWP_NOACTIVATE;
    // Dos veces: al cambiar de monitor con otro escalado, la aplicación se redimensiona sola tras la primera.
    for _ in 0..2 {
        let mut wr: RECT = std::mem::zeroed();
        let mut fr: RECT = std::mem::zeroed();
        GetWindowRect(h, &mut wr);
        let ok = DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS as u32, &mut fr as *mut RECT as *mut c_void, 16) == 0;
        let (l, t, rr, b) = if ok { (fr.left - wr.left, fr.top - wr.top, wr.right - fr.right, wr.bottom - fr.bottom) } else { (0, 0, 0, 0) };
        SetWindowPos(h, null_mut(), r.left - l, r.top - t, r.right - r.left + l + rr, r.bottom - r.top + t + b, flags);
    }
    if maximize {
        ShowWindow(h, SW_MAXIMIZE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(r: &RECT) -> (i32, i32, i32, i32) {
        (r.left, r.top, r.right, r.bottom)
    }

    #[test]
    fn cuatro_ventanas_en_dos_monitores_van_a_mitades() {
        let areas = [rect(0, 0, 1920, 1040), rect(1920, 0, 3840, 1040)];
        let l = layout(&areas, 4);
        let got: Vec<_> = l.iter().map(|(r, m)| (t(r), *m)).collect();
        assert_eq!(
            got,
            vec![
                ((0, 0, 960, 1040), false),
                ((960, 0, 1920, 1040), false),
                ((1920, 0, 2880, 1040), false),
                ((2880, 0, 3840, 1040), false),
            ]
        );
    }

    #[test]
    fn tres_en_un_monitor_una_a_la_izquierda_y_dos_apiladas() {
        let l = layout(&[rect(0, 0, 1000, 800)], 3);
        let got: Vec<_> = l.iter().map(|(r, _)| t(r)).collect();
        assert_eq!(got, vec![(0, 0, 500, 800), (500, 0, 1000, 400), (500, 400, 1000, 800)]);
    }

    #[test]
    fn sola_se_maximiza_y_sobran_monitores() {
        let l = layout(&[rect(0, 0, 100, 100), rect(100, 0, 200, 100)], 1);
        assert_eq!(l.len(), 1);
        assert!(l[0].1);
    }

    #[test]
    fn tres_en_dos_monitores_la_de_mas_va_al_primero() {
        let l = layout(&[rect(0, 0, 100, 100), rect(100, 0, 200, 100)], 3);
        let got: Vec<_> = l.iter().map(|(r, m)| (t(r), *m)).collect();
        assert_eq!(got, vec![((0, 0, 50, 100), false), ((50, 0, 100, 100), false), ((100, 0, 200, 100), true)]);
    }

    #[test]
    fn cuatro_en_un_monitor_es_dos_por_dos() {
        let l = layout(&[rect(0, 0, 100, 100)], 4);
        let got: Vec<_> = l.iter().map(|(r, _)| t(r)).collect();
        assert_eq!(got, vec![(0, 0, 50, 50), (0, 50, 50, 100), (50, 0, 100, 50), (50, 50, 100, 100)]);
    }
}
