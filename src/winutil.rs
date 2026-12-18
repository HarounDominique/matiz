//! Utilidades Win32 sobre ventanas ajenas.

use std::ffi::c_void;
use std::io::Write;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub unsafe fn title(h: HWND) -> String {
    let mut buf = [0u16; 512];
    let n = GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32);
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

pub unsafe fn class_name(h: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = GetClassNameW(h, buf.as_mut_ptr(), buf.len() as i32);
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

pub unsafe fn pid_of(h: HWND) -> u32 {
    let mut pid = 0u32;
    GetWindowThreadProcessId(h, &mut pid);
    pid
}

const SHELL_CLASSES: [&str; 9] = [
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "Progman",
    "WorkerW",
    "Windows.UI.Core.CoreWindow",
    "NotifyIconOverflowWindow",
    "TopLevelWindowForOverflowXamlIsland",
    "XamlExplorerHostIslandWindow",
    "ForegroundStaging",
];

/// Ventana de nivel superior que agrupa la ventana dada (el propietario de un diálogo, por ejemplo).
pub unsafe fn root(h: HWND) -> HWND {
    if h.is_null() {
        return h;
    }
    let r = GetAncestor(h, GA_ROOTOWNER);
    if r.is_null() { h } else { r }
}

/// Se puede meter en un espacio: ventana viva, ajena y que no es del escritorio ni de la barra de tareas.
pub unsafe fn assignable(h: HWND) -> bool {
    !h.is_null()
        && IsWindow(h) != 0
        && pid_of(h) != GetCurrentProcessId()
        && !SHELL_CLASSES.contains(&class_name(h).as_str())
}

pub unsafe fn is_cloaked(h: HWND) -> bool {
    let mut v: u32 = 0;
    DwmGetWindowAttribute(h, DWMWA_CLOAKED as u32, &mut v as *mut u32 as *mut c_void, 4) == 0 && v != 0
}

/// Ventana de aplicación de las que salen en la barra de tareas.
pub unsafe fn is_app_window(h: HWND) -> bool {
    IsWindowVisible(h) != 0
        && GetWindow(h, GW_OWNER).is_null()
        && (GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW) == 0
        && !is_cloaked(h)
        && !title(h).is_empty()
        && assignable(h)
}

fn set_attr(h: HWND, attr: i32, value: u32) {
    unsafe {
        DwmSetWindowAttribute(h, attr as _, &value as *const u32 as *const c_void, 4);
    }
}

const COLOR_DEFAULT: u32 = 0xFFFF_FFFF;

pub fn paint_window(h: HWND, color: u32, caption: bool) {
    set_attr(h, DWMWA_BORDER_COLOR, color);
    if caption {
        set_attr(h, DWMWA_CAPTION_COLOR, color);
        set_attr(h, DWMWA_TEXT_COLOR, text_on(color));
    }
}

pub fn unpaint_window(h: HWND) {
    set_attr(h, DWMWA_BORDER_COLOR, COLOR_DEFAULT);
    set_attr(h, DWMWA_CAPTION_COLOR, COLOR_DEFAULT);
    set_attr(h, DWMWA_TEXT_COLOR, COLOR_DEFAULT);
}

/// Texto negro o blanco según la luminosidad del fondo (COLORREF).
pub fn text_on(c: u32) -> u32 {
    let (r, g, b) = ((c & 0xFF) as f32, ((c >> 8) & 0xFF) as f32, ((c >> 16) & 0xFF) as f32);
    if 0.299 * r + 0.587 * g + 0.114 * b > 165.0 { 0x101010 } else { 0xFFFFFF }
}

pub fn log(msg: &str) {
    let t = unsafe {
        let mut st = std::mem::zeroed();
        GetLocalTime(&mut st);
        st
    };
    if let Ok(mut f) =
        std::fs::OpenOptions::new().create(true).append(true).open(crate::config::dir().join("registro.log"))
    {
        let _ = writeln!(
            f,
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02} {msg}",
            t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
        );
    }
}

/// Icono y nombre legible de la aplicación dueña de una ventana.
pub struct AppInfo {
    pub icon: HICON,
    /// El icono lo creó la app y hay que destruirlo (los de WM_GETICON son de la ventana ajena).
    pub owned: bool,
    pub name: String,
}

pub unsafe fn app_info(h: HWND) -> AppInfo {
    let path = exe_path(pid_of(h));
    let name = path
        .as_deref()
        .and_then(|p| file_description(p))
        .or_else(|| {
            path.as_deref()
                .and_then(|p| std::path::Path::new(p).file_stem().map(|s| s.to_string_lossy().into_owned()))
        })
        .unwrap_or_default();
    let mut icon = window_icon(h);
    let mut owned = false;
    if icon.is_null() {
        if let Some(p) = &path {
            icon = exe_icon(p);
            owned = !icon.is_null();
        }
    }
    if icon.is_null() {
        icon = LoadIconW(std::ptr::null_mut(), IDI_APPLICATION);
    }
    AppInfo { icon, owned, name }
}

unsafe fn window_icon(h: HWND) -> HICON {
    for kind in [ICON_BIG, ICON_SMALL2, ICON_SMALL] {
        let mut r: usize = 0;
        if SendMessageTimeoutW(h, WM_GETICON, kind as usize, 0, SMTO_ABORTIFHUNG, 50, &mut r) != 0 && r != 0 {
            return r as HICON;
        }
    }
    let c = GetClassLongPtrW(h, GCLP_HICON);
    if c != 0 {
        return c as HICON;
    }
    std::ptr::null_mut()
}

pub unsafe fn exe_path(pid: u32) -> Option<String> {
    use windows_sys::Win32::System::Threading::*;
    let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if p.is_null() {
        return None;
    }
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    let ok = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) != 0;
    CloseHandle(p);
    ok.then(|| String::from_utf16_lossy(&buf[..len as usize]))
}

/// Línea de órdenes con la que arrancó un proceso.
pub unsafe fn command_line(pid: u32) -> Option<String> {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows_sys::Win32::System::Threading::*;
    type Query = unsafe extern "system" fn(HANDLE, u32, *mut c_void, u32, *mut u32) -> i32;
    let ntdll = GetModuleHandleW(wide("ntdll.dll").as_ptr());
    let f = GetProcAddress(ntdll, c"NtQueryInformationProcess".as_ptr().cast())?;
    let query: Query = std::mem::transmute(f);
    let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if p.is_null() {
        return None;
    }
    // ProcessCommandLineInformation (60): un UNICODE_STRING seguido de su texto.
    let mut buf = vec![0u8; 8192];
    let mut len = 0u32;
    let status = query(p, 60, buf.as_mut_ptr().cast(), buf.len() as u32, &mut len);
    CloseHandle(p);
    if status < 0 {
        return None;
    }
    let bytes = u16::from_ne_bytes([buf[0], buf[1]]) as usize;
    let ptr = usize::from_ne_bytes(buf[8..16].try_into().ok()?) as *const u16;
    let start = buf.as_ptr() as usize;
    let at = (ptr as usize).checked_sub(start)?;
    if at + bytes > buf.len() {
        return None;
    }
    let text: Vec<u16> = buf[at..at + bytes].as_chunks::<2>().0.iter().map(|c| u16::from_ne_bytes(*c)).collect();
    Some(String::from_utf16_lossy(&text))
}

/// Opciones del navegador que eligen su perfil (`--user-data-dir`, `--profile-directory`), entrecomilladas, para
/// que lo que se abra desde aquí caiga en el mismo navegador que la ventana de origen.
pub unsafe fn browser_profile_args(pid: u32) -> String {
    use windows_sys::Win32::UI::Shell::CommandLineToArgvW;
    let Some(cmd) = command_line(pid) else { return String::new() };
    let w = wide(&cmd);
    let mut n = 0;
    let argv = CommandLineToArgvW(w.as_ptr(), &mut n);
    if argv.is_null() {
        return String::new();
    }
    let mut out = String::new();
    for i in 0..n as usize {
        let p = *argv.add(i);
        let len = (0..).take_while(|j| *p.add(*j) != 0).count();
        let a = String::from_utf16_lossy(std::slice::from_raw_parts(p, len));
        if (a.starts_with("--user-data-dir=") || a.starts_with("--profile-directory=")) && !a.contains('"') {
            out.push_str(&format!("\"{a}\" "));
        }
    }
    LocalFree(argv.cast());
    out
}

unsafe fn exe_icon(path: &str) -> HICON {
    use windows_sys::Win32::UI::Shell::*;
    let w = wide(path);
    let mut sfi: SHFILEINFOW = std::mem::zeroed();
    SHGetFileInfoW(w.as_ptr(), 0, &mut sfi, std::mem::size_of::<SHFILEINFOW>() as u32, SHGFI_ICON | SHGFI_LARGEICON);
    sfi.hIcon
}

/// «Google Chrome», «Terminal Windows»…: la descripción del ejecutable en su idioma.
unsafe fn file_description(path: &str) -> Option<String> {
    use windows_sys::Win32::Storage::FileSystem::*;
    let p = wide(path);
    let size = GetFileVersionInfoSizeW(p.as_ptr(), std::ptr::null_mut());
    if size == 0 {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    if GetFileVersionInfoW(p.as_ptr(), 0, size, buf.as_mut_ptr() as *mut c_void) == 0 {
        return None;
    }
    let mut ptr: *mut c_void = std::ptr::null_mut();
    let mut len = 0u32;
    let tr = wide("\\VarFileInfo\\Translation");
    if VerQueryValueW(buf.as_ptr() as *const c_void, tr.as_ptr(), &mut ptr, &mut len) == 0 || len < 4 {
        return None;
    }
    let (lang, cp) = (*(ptr as *const u16), *(ptr as *const u16).add(1));
    let key = wide(&format!("\\StringFileInfo\\{lang:04x}{cp:04x}\\FileDescription"));
    if VerQueryValueW(buf.as_ptr() as *const c_void, key.as_ptr(), &mut ptr, &mut len) == 0 || len <= 1 {
        return None;
    }
    let s = String::from_utf16_lossy(std::slice::from_raw_parts(ptr as *const u16, len as usize - 1));
    let s = s.trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// Ventanas de aplicación abiertas, en orden Z (la más reciente primero).
pub unsafe fn app_windows() -> Vec<isize> {
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> windows_sys::core::BOOL {
        if is_app_window(h) {
            (*(lp as *mut Vec<isize>)).push(h as isize);
        }
        1
    }
    let mut all: Vec<isize> = Vec::new();
    EnumWindows(Some(cb), &mut all as *mut Vec<isize> as LPARAM);
    all
}

/// Da el foco a una ventana. Si Windows lo deniega (no somos quien recibió la última entrada), se une un
/// momento la cola de entrada del hilo que tiene el foco, que es el recurso habitual.
pub unsafe fn force_foreground(h: HWND) {
    use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    SetForegroundWindow(h);
    if GetForegroundWindow() == h {
        return;
    }
    let fg_thread = GetWindowThreadProcessId(GetForegroundWindow(), std::ptr::null_mut());
    let me = GetCurrentThreadId();
    if fg_thread != 0 && fg_thread != me {
        AttachThreadInput(me, fg_thread, 1);
        BringWindowToTop(h);
        SetForegroundWindow(h);
        AttachThreadInput(me, fg_thread, 0);
    }
}

/// Foto reducida de una ventana, para enseñarla en el panel cuando está minimizada.
pub struct Snap {
    pub bmp: windows_sys::Win32::Graphics::Gdi::HBITMAP,
    pub w: i32,
    pub h: i32,
    /// Cuándo se hizo (GetTickCount64).
    pub at: u64,
}

impl Drop for Snap {
    fn drop(&mut self) {
        unsafe { windows_sys::Win32::Graphics::Gdi::DeleteObject(self.bmp as _) };
    }
}

/// Fotografía una ventana visible (también las que dibujan con DirectX) y la reduce a `max_w` de ancho.
/// Se recorta el borde invisible de Windows 11 para que no salga una franja negra.
pub unsafe fn snapshot(h: HWND, max_w: i32) -> Option<Snap> {
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::Storage::Xps::PrintWindow;
    const PW_RENDERFULLCONTENT: u32 = 2;
    if IsIconic(h) != 0 || IsWindowVisible(h) == 0 || IsHungAppWindow(h) != 0 || is_cloaked(h) {
        return None;
    }
    let mut r: RECT = std::mem::zeroed();
    GetWindowRect(h, &mut r);
    let mut frame: RECT = std::mem::zeroed();
    if DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS as u32, &mut frame as *mut RECT as *mut c_void, 16) != 0 {
        frame = r;
    }
    let (w, ht) = (r.right - r.left, r.bottom - r.top);
    let (fx, fy, fw, fh) = (frame.left - r.left, frame.top - r.top, frame.right - frame.left, frame.bottom - frame.top);
    if w <= 0 || ht <= 0 || fw <= 0 || fh <= 0 {
        return None;
    }
    let screen = GetDC(std::ptr::null_mut());
    let full_dc = CreateCompatibleDC(screen);
    let full = CreateCompatibleBitmap(screen, w, ht);
    let old_full = SelectObject(full_dc, full as HGDIOBJ);
    let ok = PrintWindow(h, full_dc, PW_RENDERFULLCONTENT) != 0;

    let scale = (max_w as f32 / fw as f32).min(1.0);
    let (sw, sh) = (((fw as f32) * scale).round().max(1.0) as i32, ((fh as f32) * scale).round().max(1.0) as i32);
    let small_dc = CreateCompatibleDC(screen);
    let small = CreateCompatibleBitmap(screen, sw, sh);
    let old_small = SelectObject(small_dc, small as HGDIOBJ);
    SetStretchBltMode(small_dc, HALFTONE);
    SetBrushOrgEx(small_dc, 0, 0, std::ptr::null_mut());
    StretchBlt(small_dc, 0, 0, sw, sh, full_dc, fx, fy, fw, fh, SRCCOPY);

    SelectObject(small_dc, old_small);
    DeleteDC(small_dc);
    SelectObject(full_dc, old_full);
    DeleteObject(full as HGDIOBJ);
    DeleteDC(full_dc);
    ReleaseDC(std::ptr::null_mut(), screen);
    if !ok {
        DeleteObject(small as HGDIOBJ);
        return None;
    }
    let at = windows_sys::Win32::System::SystemInformation::GetTickCount64();
    Some(Snap { bmp: small, w: sw, h: sh, at })
}

// ---------- Ventanas que se abren fuera de la pantalla ----------

/// Parte de `r` que cae dentro de `area` (0 a 1).
pub fn visible_fraction(r: &RECT, area: &RECT) -> f32 {
    let w = (r.right - r.left).max(1) as f32;
    let h = (r.bottom - r.top).max(1) as f32;
    let iw = (r.right.min(area.right) - r.left.max(area.left)).max(0) as f32;
    let ih = (r.bottom.min(area.bottom) - r.top.max(area.top)).max(0) as f32;
    (iw * ih) / (w * h)
}

/// `r` centrado en `area`, con su tamaño si cabe o reducido al 90 % de la zona si no.
pub fn centered_in(r: &RECT, area: &RECT) -> RECT {
    let (aw, ah) = (area.right - area.left, area.bottom - area.top);
    let w = (r.right - r.left).min(aw * 9 / 10).max(200.min(aw));
    let h = (r.bottom - r.top).min(ah * 9 / 10).max(150.min(ah));
    let x = area.left + (aw - w) / 2;
    let y = area.top + (ah - h) / 2;
    RECT { left: x, top: y, right: x + w, bottom: y + h }
}

unsafe fn monitor_info(mon: windows_sys::Win32::Graphics::Gdi::HMONITOR) -> windows_sys::Win32::Graphics::Gdi::MONITORINFO {
    use windows_sys::Win32::Graphics::Gdi::*;
    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    GetMonitorInfoW(mon, &mut mi);
    mi
}

/// Si la ventana tiene su posición normal casi fuera de la pantalla, la centra en el monitor donde está el
/// ratón sin cambiar su estado: minimizada o maximizada sigue así (y al restaurarla sale centrada).
/// Devuelve si la ha movido.
pub unsafe fn fix_offscreen(h: HWND) -> bool {
    use windows_sys::Win32::Graphics::Gdi::*;
    if !is_app_window(h) {
        return false;
    }
    let mut wp: WINDOWPLACEMENT = std::mem::zeroed();
    wp.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
    if GetWindowPlacement(h, &mut wp) == 0 {
        return false;
    }
    // La posición normal va en coordenadas de la zona de trabajo del monitor principal (salvo ventanas de
    // herramientas): se pasa a coordenadas de pantalla para compararla.
    let primary = monitor_info(MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY));
    let (dx, dy) = (primary.rcWork.left - primary.rcMonitor.left, primary.rcWork.top - primary.rcMonitor.top);
    let n = wp.rcNormalPosition;
    let r = RECT { left: n.left + dx, top: n.top + dy, right: n.right + dx, bottom: n.bottom + dy };
    let near = monitor_info(MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST));
    if visible_fraction(&r, &near.rcWork) >= 0.9 {
        return false;
    }
    let mut cursor = POINT { x: 0, y: 0 };
    GetCursorPos(&mut cursor);
    let target = monitor_info(MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST));
    let c = centered_in(&r, &target.rcWork);
    wp.rcNormalPosition = RECT { left: c.left - dx, top: c.top - dy, right: c.right - dx, bottom: c.bottom - dy };
    wp.showCmd = if IsIconic(h) != 0 {
        SW_SHOWMINNOACTIVE as u32
    } else if IsZoomed(h) != 0 {
        SW_SHOWMAXIMIZED as u32
    } else {
        SW_SHOWNOACTIVATE as u32
    };
    SetWindowPlacement(h, &wp) != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(l: i32, t: i32, rr: i32, b: i32) -> RECT {
        RECT { left: l, top: t, right: rr, bottom: b }
    }

    #[test]
    fn ventana_en_una_esquina_casi_fuera_se_detecta() {
        let area = r(0, 0, 1920, 1032);
        assert!(visible_fraction(&r(1700, 900, 2700, 1500), &area) < 0.9);
        assert!(visible_fraction(&r(100, 100, 1100, 700), &area) >= 0.9);
    }

    #[test]
    fn se_centra_con_su_tamano_o_reducida_si_no_cabe() {
        let area = r(0, 0, 1920, 1032);
        let c = centered_in(&r(1700, 900, 2700, 1500), &area);
        assert_eq!((c.left, c.top, c.right, c.bottom), (460, 216, 1460, 816));
        let big = centered_in(&r(-500, -500, 3000, 2000), &area);
        assert_eq!((big.right - big.left, big.bottom - big.top), (1728, 928));
    }
}
