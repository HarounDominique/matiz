//! Icono de cada pestaña, recortado de la barra de pestañas del propio navegador (sin conectarse a internet ni
//! leer los datos del navegador): se fotografía la ventana, se busca el icono a la izquierda de la pestaña y se
//! separa del fondo de la pestaña con transparencia.

use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// Icono de una pestaña: los píxeles (BGRA sin premultiplicar) para guardarlo y el HICON para pintarlo.
pub struct Favicon {
    pub size: i32,
    pub pixels: Vec<u32>,
    pub icon: HICON,
    /// El mismo icono ampliado al doble con suavizado, para pintarlo grande sin dientes de sierra.
    pub big: HICON,
    /// Título de la pestaña cuando se tomó: si cambia, la página puede ser otra y se vuelve a tomar.
    pub title: String,
}

impl Drop for Favicon {
    fn drop(&mut self) {
        unsafe {
            DestroyIcon(self.icon);
            DestroyIcon(self.big);
        }
    }
}

impl Favicon {
    pub fn new(size: i32, pixels: Vec<u32>, title: String) -> Option<Favicon> {
        let icon = unsafe { make_icon(size, &pixels)? };
        let big = unsafe { make_icon(size * 2, &upscale2(size, &pixels)) }.unwrap_or(icon);
        Some(Favicon { size, pixels, icon, big, title })
    }

    /// El icono adecuado para pintarlo a `px` píxeles.
    pub fn for_size(&self, px: i32) -> HICON {
        if px * 4 > self.size * 5 { self.big } else { self.icon }
    }

    /// «tamaño:base64» para estado.json.
    pub fn encode(&self) -> String {
        let bytes: Vec<u8> = self.pixels.iter().flat_map(|p| p.to_le_bytes()).collect();
        format!("{}:{}", self.size, base64_encode(&bytes))
    }

    pub fn decode(s: &str, title: String) -> Option<Favicon> {
        let (size, data) = s.split_once(':')?;
        let size: i32 = size.parse().ok().filter(|v| (8..=64).contains(v))?;
        let bytes = base64_decode(data)?;
        if bytes.len() != (size * size * 4) as usize {
            return None;
        }
        let pixels = bytes.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect();
        Favicon::new(size, pixels, title)
    }
}

/// Fotografía una ventana visible a tamaño real: (píxeles BGRA de arriba abajo, ancho, alto).
pub unsafe fn capture(h: HWND) -> Option<(Vec<u32>, i32, i32)> {
    use windows_sys::Win32::Storage::Xps::PrintWindow;
    const PW_RENDERFULLCONTENT: u32 = 2;
    if IsIconic(h) != 0 || IsWindowVisible(h) == 0 || IsHungAppWindow(h) != 0 {
        return None;
    }
    let mut r: RECT = std::mem::zeroed();
    GetWindowRect(h, &mut r);
    let (w, ht) = (r.right - r.left, r.bottom - r.top);
    if w <= 0 || ht <= 0 || w > 16384 || ht > 16384 {
        return None;
    }
    let screen = GetDC(null_mut());
    let dc = CreateCompatibleDC(screen);
    let mut bi: BITMAPINFO = std::mem::zeroed();
    bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bi.bmiHeader.biWidth = w;
    bi.bmiHeader.biHeight = -ht;
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    let mut bits: *mut core::ffi::c_void = null_mut();
    let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    let mut out = None;
    if !bmp.is_null() && !bits.is_null() {
        let old = SelectObject(dc, bmp as HGDIOBJ);
        if PrintWindow(h, dc, PW_RENDERFULLCONTENT) != 0 {
            let px = std::slice::from_raw_parts(bits as *const u32, (w * ht) as usize);
            out = Some((px.to_vec(), w, ht));
        }
        SelectObject(dc, old);
        DeleteObject(bmp as HGDIOBJ);
    }
    DeleteDC(dc);
    ReleaseDC(null_mut(), screen);
    out
}

fn channels(p: u32) -> [i32; 3] {
    [(p & 0xFF) as i32, ((p >> 8) & 0xFF) as i32, ((p >> 16) & 0xFF) as i32]
}

fn diff(a: [i32; 3], b: [i32; 3]) -> i32 {
    (a[0] - b[0]).abs().max((a[1] - b[1]).abs()).max((a[2] - b[2]).abs())
}

/// Busca el icono en la parte izquierda de una pestaña (`tab`, en coordenadas de la imagen) y lo devuelve de
/// `size`×`size` con el fondo de la pestaña hecho transparente. None si no hay nada que parezca un icono.
pub fn extract(px: &[u32], w: i32, h: i32, tab: RECT, size: i32) -> Option<Vec<u32>> {
    let th = tab.bottom - tab.top;
    if th < size || tab.right - tab.left < size * 2 {
        return None;
    }
    let (x0, x1) = (tab.left.max(0), (tab.left + th * 3 / 2).min(tab.right).min(w));
    let (y0, y1) = (tab.top.max(0), tab.bottom.min(h));
    if x1 - x0 < size || y1 - y0 < size {
        return None;
    }
    let at = |x: i32, y: i32| channels(px[(y * w + x) as usize]);

    // Fondo: el color más repetido de la zona (el icono ocupa mucho menos).
    let mut counts = std::collections::HashMap::<u32, (u32, [i64; 3])>::new();
    for y in y0..y1 {
        for x in x0..x1 {
            let c = at(x, y);
            let key = ((c[0] >> 3) << 10 | (c[1] >> 3) << 5 | (c[2] >> 3)) as u32;
            let e = counts.entry(key).or_insert((0, [0; 3]));
            e.0 += 1;
            for (acc, v) in e.1.iter_mut().zip(c) {
                *acc += v as i64;
            }
        }
    }
    let (n, sum) = counts.values().max_by_key(|(n, _)| *n)?;
    let bg = [(sum[0] / *n as i64) as i32, (sum[1] / *n as i64) as i32, (sum[2] / *n as i64) as i32];
    let on = |x: i32, y: i32| diff(at(x, y), bg) > 40;

    // Columnas con algo distinto del fondo; se elige el tramo seguido de ancho más parecido al del icono
    // (así se descartan las líneas de separación entre pestañas, de un píxel).
    let cols: Vec<bool> = (x0..x1).map(|x| (y0..y1).filter(|y| on(x, *y)).count() >= 2).collect();
    let (bx0, bx1) = best_run(&cols, size).map(|(s, e)| (x0 + s, x0 + e))?;
    // Igual con las filas (así se descartan los bordes de arriba y abajo de la pestaña).
    let rows: Vec<bool> = (y0..y1).map(|y| (bx0..bx1).any(|x| on(x, y))).collect();
    let (by0, by1) = best_run(&rows, size).map(|(s, e)| (y0 + s, y0 + e))?;

    // Cuadrado del tamaño del icono centrado en lo encontrado.
    let (cx, cy) = ((bx0 + bx1) / 2, (by0 + by1) / 2);
    let (sx, sy) = (cx - size / 2, cy - size / 2);
    let mut out = Vec::with_capacity((size * size) as usize);
    let mut solid = 0;
    for y in sy..sy + size {
        for x in sx..sx + size {
            if x < 0 || y < 0 || x >= w || y >= h {
                out.push(0);
                continue;
            }
            let c = at(x, y);
            let a = ((diff(c, bg) - 12) * 255 / 50).clamp(0, 255) as u32;
            if a > 128 {
                solid += 1;
            }
            out.push((a << 24) | (px[(y * w + x) as usize] & 0x00FF_FFFF));
        }
    }
    // Casi vacío: no es un icono (o es el circulito de carga a medio pintar).
    (solid * 100 >= size * size * 8).then_some(out)
}

/// Amplía al doble con interpolación bilineal (con el color premultiplicado para que los bordes transparentes
/// no se oscurezcan).
fn upscale2(size: i32, px: &[u32]) -> Vec<u32> {
    let n = size as usize;
    let get = |x: i32, y: i32| -> [f32; 4] {
        let p = px[(y.clamp(0, size - 1) as usize) * n + x.clamp(0, size - 1) as usize];
        let a = (p >> 24) as f32 / 255.0;
        [(p & 255) as f32 * a, ((p >> 8) & 255) as f32 * a, ((p >> 16) & 255) as f32 * a, a]
    };
    let mut out = Vec::with_capacity(4 * n * n);
    for y in 0..size * 2 {
        for x in 0..size * 2 {
            let (fx, fy) = ((x as f32 + 0.5) / 2.0 - 0.5, (y as f32 + 0.5) / 2.0 - 0.5);
            let (x0, y0) = (fx.floor() as i32, fy.floor() as i32);
            let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
            let (a, b, c, d) = (get(x0, y0), get(x0 + 1, y0), get(x0, y0 + 1), get(x0 + 1, y0 + 1));
            let mut v = [0f32; 4];
            for i in 0..4 {
                v[i] = (a[i] * (1.0 - tx) + b[i] * tx) * (1.0 - ty) + (c[i] * (1.0 - tx) + d[i] * tx) * ty;
            }
            let alpha = v[3];
            let un = |c: f32| if alpha > 0.0 { (c / alpha).round().clamp(0.0, 255.0) as u32 } else { 0 };
            out.push(((alpha * 255.0).round() as u32) << 24 | un(v[2]) << 16 | un(v[1]) << 8 | un(v[0]));
        }
    }
    out
}

/// Tramo seguido de `true` de largo más parecido a `size` (entre el 40 % y el 160 %): (inicio, fin).
fn best_run(marks: &[bool], size: i32) -> Option<(i32, i32)> {
    let mut best: Option<(i32, i32)> = None;
    let mut i = 0;
    while i < marks.len() {
        if !marks[i] {
            i += 1;
            continue;
        }
        let start = i;
        while i < marks.len() && marks[i] {
            i += 1;
        }
        let run = (i - start) as i32;
        if run >= size * 2 / 5 && run <= size * 8 / 5 && best.is_none_or(|(s, e)| (run - size).abs() < ((e - s) - size).abs()) {
            best = Some((start as i32, i as i32));
        }
    }
    best
}

/// HICON con transparencia a partir de píxeles BGRA sin premultiplicar.
unsafe fn make_icon(size: i32, pixels: &[u32]) -> Option<HICON> {
    let screen = GetDC(null_mut());
    let mut bi: BITMAPINFO = std::mem::zeroed();
    bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bi.bmiHeader.biWidth = size;
    bi.bmiHeader.biHeight = -size;
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    let mut bits: *mut core::ffi::c_void = null_mut();
    let color = CreateDIBSection(screen, &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    ReleaseDC(null_mut(), screen);
    if color.is_null() || bits.is_null() {
        return None;
    }
    std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u32, (size * size) as usize);
    let mask = CreateBitmap(size, size, 1, 1, null_mut());
    let info = ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
    let icon = CreateIconIndirect(&info);
    DeleteObject(color as HGDIOBJ);
    DeleteObject(mask as HGDIOBJ);
    (!icon.is_null()).then_some(icon)
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let val = |c: u8| B64.iter().position(|x| *x == c).map(|v| v as u32);
    let s = s.trim_end_matches('=').as_bytes();
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    for chunk in s.chunks(4) {
        let mut n = 0u32;
        for (i, c) in chunk.iter().enumerate() {
            n |= val(*c)? << (18 - 6 * i);
        }
        for i in 0..chunk.len().saturating_sub(1) {
            out.push((n >> (16 - 8 * i) & 0xFF) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_ida_y_vuelta() {
        for data in [&b""[..], b"a", b"ab", b"abc", b"abcd", &[0, 255, 128, 7, 9]] {
            assert_eq!(base64_decode(&base64_encode(data)).unwrap(), data);
        }
        assert_eq!(base64_encode(b"Man"), "TWFu");
    }

    /// Pestaña de 200×34 gris con una línea de separación a la izquierda y un icono rojo de 16×16 en x=12.
    #[test]
    fn encuentra_el_icono_y_descarta_la_separacion() {
        let (w, h) = (220, 40);
        let mut px = vec![0x00303030u32; (w * h) as usize];
        for y in 3..37 {
            px[(y * w + 2) as usize] = 0x00A0A0A0;
        }
        // Borde de arriba de la pestaña.
        for x in 2..202 {
            px[(3 * w + x) as usize] = 0x00A0A0A0;
        }
        for y in 12..28 {
            for x in 12..28 {
                px[(y * w + x) as usize] = 0x00E02020;
            }
        }
        let tab = RECT { left: 2, top: 3, right: 202, bottom: 37 };
        let icon = extract(&px, w, h, tab, 16).expect("icono");
        // Esquina del icono opaca y roja; fuera del icono, transparente.
        assert_eq!(icon[0] >> 24, 255);
        assert_eq!(icon[0] & 0xFFFFFF, 0xE02020);
        assert!(icon.iter().all(|p| p >> 24 == 255));
    }

    #[test]
    fn pestana_sin_icono_no_da_nada() {
        let (w, h) = (220, 40);
        let px = vec![0x00303030u32; (w * h) as usize];
        assert!(extract(&px, w, h, RECT { left: 2, top: 3, right: 202, bottom: 37 }, 16).is_none());
    }
}

#[cfg(test)]
mod manual {
    use super::*;

    /// Recorta los iconos de la ventana GV_HWND y guarda la zona de cada pestaña en GV_OUT (diagnóstico).
    #[test]
    #[ignore]
    fn recortar_de_ventana() {
        let h: isize = std::env::var("GV_HWND").unwrap().parse().unwrap();
        let out = std::env::var("GV_OUT").unwrap();
        let tabs = crate::tabs::Tabs::new().unwrap();
        let list = tabs.list(h).unwrap();
        unsafe {
            let (px, w, ht) = capture(h as HWND).unwrap();
            let mut wr: RECT = std::mem::zeroed();
            GetWindowRect(h as HWND, &mut wr);
            for (i, t) in list.iter().enumerate() {
                let [l, tp, r, b] = t.bounds.unwrap();
                let tab = RECT { left: l - wr.left, top: tp - wr.top, right: r - wr.left, bottom: b - wr.top };
                println!("{} {:?} -> {:?}", i, (tab.left, tab.top, tab.right, tab.bottom), extract(&px, w, ht, tab, 16).map(|v| v.len()));
                let (x0, y0, x1, y1) = (tab.left.max(0), tab.top.max(0), tab.right.min(w), tab.bottom.min(ht));
                let mut ppm = format!("P3\n{} {}\n255\n", x1 - x0, y1 - y0);
                for y in y0..y1 {
                    for x in x0..x1 {
                        let p = px[(y * w + x) as usize];
                        ppm += &format!("{} {} {} ", (p >> 16) & 255, (p >> 8) & 255, p & 255);
                    }
                    ppm += "\n";
                }
                std::fs::write(format!("{out}/tab{i}.ppm"), ppm).unwrap();
            }
        }
    }
}
