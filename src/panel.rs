//! Panel de espacios: pestañas de color, mosaico de ventanas del espacio, lista para añadir ventanas
//! con selección múltiple y zona para soltar ventanas arrastradas por su barra de título.
//!
//! La disposición (`layout`) la comparten el pintado y la detección de clics (`hit`).

use crate::config::SLOTS;
use crate::ui::{fill, glyph, rect, rounded_coverage, text, text_width, BG, DIM, FAINT, STROKE, SURFACE, SURFACE_HOVER, TEXT};
use crate::winutil::text_on;
use crate::tabs::TabState;
use crate::App;
use std::ffi::c_void;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const TILE: u32 = SURFACE;
const TILE_HOVER: u32 = SURFACE_HOVER;
const LINE: u32 = STROKE;
/// Pestaña cerrada: fondo más apagado que una tesela normal.
const CLOSED_BG: u32 = 0x262626;
const CLOSED_TEXT: u32 = 0x9A7A6A;
/// Fondo de los cuadros de texto (el control EDIT nativo se pinta encima con este mismo color).
pub const EDIT_BG: u32 = 0x1A1A1A;
/// Botón de icono al pasar por encima.
const BUTTON_HOVER: u32 = 0x2F2F2F;
/// Columnas de teselas en la vista compacta y filas visibles como mucho (el resto, con la rueda).
pub const COLS: i32 = 3;
const MAX_ROWS: i32 = 4;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    None,
    Tab(usize),
    TabClose(usize),
    NewTab,
    Tile(usize),
    TileClose(usize),
    TileEdit(usize),
    AddTile,
    Go,
    /// Botón de pantalla completa / vista compacta.
    Expand,
    Close,
    Title,
    Filter,
    Row(usize),
    Confirm,
    Cancel,
    /// Dentro del panel pero sobre nada concreto.
    Body,
}

pub enum Mode {
    Tiles,
    Add { filter: String, checked: Vec<isize>, items: Vec<isize> },
}

pub struct TileDrag {
    pub hwnd: isize,
    pub from: (i32, i32),
    pub started: bool,
}

pub struct Panel {
    /// Espacio que se está viendo (no tiene por qué ser el actual).
    pub view: usize,
    pub mode: Mode,
    pub rename: Option<String>,
    /// Título propio que se está escribiendo para una ventana: (ventana, texto).
    pub tile_rename: Option<(isize, String)>,
    pub hover: Hit,
    pub scroll: i32,
    pub tile_drag: Option<TileDrag>,
    /// Ventana ajena que se está arrastrando mientras el panel está abierto.
    pub ext_drag: Option<isize>,
    pub ext_hover: Hit,
    pub tracking: bool,
    /// Vista de pantalla completa con previsualizaciones.
    pub full: bool,
    /// Zona de trabajo del monitor que ocupa en pantalla completa.
    pub full_area: RECT,
}

impl Panel {
    pub fn new() -> Self {
        Panel {
            view: 0,
            mode: Mode::Tiles,
            rename: None,
            tile_rename: None,
            hover: Hit::None,
            scroll: 0,
            tile_drag: None,
            ext_drag: None,
            ext_hover: Hit::None,
            tracking: false,
            full: false,
            full_area: rect(0, 0, 0, 0),
        }
    }

    pub fn dragging_tile(&self) -> bool {
        self.tile_drag.as_ref().is_some_and(|d| d.started)
    }
}

pub struct Layout {
    pub w: i32,
    pub h: i32,
    /// Pestañas de los espacios abiertos: (espacio, rectángulo).
    pub tabs: Vec<(usize, RECT)>,
    /// «+ Nuevo espacio», si queda alguno por abrir.
    pub new_tab: Option<RECT>,
    pub title: RECT,
    pub go: RECT,
    pub expand: RECT,
    pub close: RECT,
    pub body: RECT,
    pub footer: RECT,
    pub tile_w: i32,
    pub tile_h: i32,
    pub gap: i32,
    pub cols: i32,
    pub row_h: i32,
    pub filter: RECT,
    pub list: RECT,
    pub confirm: RECT,
    pub cancel: RECT,
    /// En pantalla completa: tarjetas de las ventanas (y la de añadir, la última).
    pub cards: Vec<RECT>,
    pub full: bool,
    scale: f32,
}

impl Layout {
    pub fn s(&self, v: f32) -> i32 {
        (v * self.scale).round() as i32
    }

    pub fn tile(&self, i: usize, scroll: i32) -> RECT {
        if self.full {
            return self.cards.get(i).copied().unwrap_or(rect(0, 0, 0, 0));
        }
        let (col, row) = (i as i32 % self.cols, i as i32 / self.cols);
        let x = self.body.left + col * (self.tile_w + self.gap);
        let y = self.body.top + row * (self.tile_h + self.gap) - scroll;
        rect(x, y, x + self.tile_w, y + self.tile_h)
    }

    pub fn tab_close(&self, r: &RECT) -> RECT {
        let cy = (r.top + r.bottom) / 2;
        rect(r.right - self.s(26.0), cy - self.s(10.0), r.right - self.s(6.0), cy + self.s(10.0))
    }

    pub fn tile_close(&self, r: &RECT) -> RECT {
        if self.full {
            return rect(r.right - self.s(30.0), r.top + self.s(8.0), r.right - self.s(6.0), r.top + self.s(32.0));
        }
        let cy = (r.top + r.bottom) / 2;
        rect(r.right - self.s(32.0), cy - self.s(12.0), r.right - self.s(8.0), cy + self.s(12.0))
    }

    /// Caja del título propio dentro de una tesela (en la cabecera, si es una tarjeta).
    pub fn tile_edit_box(&self, r: &RECT) -> RECT {
        if self.full {
            return rect(r.left + self.s(40.0), r.top + self.s(6.0), r.right - self.s(62.0), r.top + self.s(34.0));
        }
        let cy = (r.top + r.bottom) / 2;
        rect(r.left + self.s(42.0), cy - self.s(21.0), r.right - self.s(8.0), cy + self.s(3.0))
    }

    pub fn tile_edit(&self, r: &RECT) -> RECT {
        let x = self.tile_close(r);
        rect(x.left - self.s(26.0), x.top, x.left - self.s(2.0), x.bottom)
    }

    /// Zona de la previsualización dentro de una tarjeta.
    pub fn preview(&self, r: &RECT) -> RECT {
        rect(r.left + self.s(8.0), r.top + self.s(42.0), r.right - self.s(8.0), r.bottom - self.s(8.0))
    }

    /// Marco del filtro de «Añadir» (el texto empieza después de la lupa).
    pub fn filter_box(&self) -> RECT {
        rect(self.filter.left - self.s(30.0), self.filter.top, self.filter.right, self.filter.bottom)
    }

    pub fn row(&self, i: usize, scroll: i32) -> RECT {
        let y = self.list.top + i as i32 * self.row_h - scroll;
        rect(self.list.left, y, self.list.right, y + self.row_h)
    }

    /// Desplazamiento máximo del contenido del cuerpo.
    pub fn max_scroll(&self, app: &App) -> i32 {
        match &app.pnl.mode {
            Mode::Tiles if self.full => 0,
            Mode::Tiles => {
                let n = app.windows_in(app.pnl.view).len() as i32 + 1;
                let rows = (n + self.cols - 1) / self.cols;
                (rows * self.tile_h + (rows - 1) * self.gap - (self.body.bottom - self.body.top)).max(0)
            }
            Mode::Add { .. } => {
                let n = filtered(app).len() as i32;
                (n * self.row_h - (self.list.bottom - self.list.top)).max(0)
            }
        }
    }
}

pub fn layout(app: &App) -> Layout {
    let scale = app.scale;
    let s = |v: f32| (v * scale).round() as i32;
    let full = app.pnl.full;
    let adding = matches!(app.pnl.mode, Mode::Add { .. });
    let pad = s(12.0);
    let (tile_h, gap, row_h) = (s(60.0), s(8.0), s(40.0));
    let body_top = s(100.0);
    // Con muchos espacios se ensancha: cada ficha necesita sitio para su número, algo de nombre y la cruz.
    let n_tabs = app.cfg.active().len() as i32 + i32::from(app.cfg.active().len() < SLOTS);
    let tabs_min = pad * 2 + n_tabs * (s(76.0) + s(4.0)) + s(32.0) * 2 + s(20.0);
    let w = if full { app.pnl.full_area.right - app.pnl.full_area.left } else { s(660.0).max(tabs_min) };
    // La vista compacta mide lo que su contenido: de una a cuatro filas de teselas.
    let h = if full {
        app.pnl.full_area.bottom - app.pnl.full_area.top
    } else if adding {
        body_top + s(44.0) + row_h * 8 + s(60.0)
    } else {
        let n = app.windows_in(app.pnl.view).len() as i32 + 1;
        let rows = ((n + COLS - 1) / COLS).clamp(1, MAX_ROWS);
        body_top + rows * tile_h + (rows - 1) * gap + pad
    };
    let footer_h = if adding { s(60.0) } else if full { s(40.0) } else { 0 };
    let footer = rect(pad, h - footer_h, w - pad, h);
    let body = rect(pad, body_top, w - pad, if footer_h > 0 { footer.top } else { h - pad });

    // Fila de arriba: espacios como fichas a la medida de su nombre, «+» y, a la derecha, ampliar y cerrar.
    let (top, bh) = (s(10.0), s(32.0));
    let close = rect(w - pad - bh, top, w - pad, top + bh);
    let expand = rect(close.left - s(4.0) - bh, top, close.left - s(4.0), top + bh);
    let active = app.cfg.active();
    let more = active.len() < SLOTS;
    let tab_gap = s(4.0);
    let avail = expand.left - s(16.0) - pad - if more { bh + tab_gap } else { 0 };
    let natural: Vec<i32> = active
        .iter()
        .map(|i| unsafe { text_width(app.fonts.normal, &app.cfg.espacios[*i].nombre) } + s(50.0))
        .map(|v| v.clamp(s(64.0), s(170.0)))
        .collect();
    let total: i32 = natural.iter().sum::<i32>() + tab_gap * (natural.len() as i32 - 1).max(0);
    let shrink = if total > avail { avail as f32 / total as f32 } else { 1.0 };
    let mut x = pad;
    let mut tabs = Vec::new();
    for (k, i) in active.iter().enumerate() {
        let tw = ((natural[k] as f32 * shrink) as i32).max(s(72.0));
        tabs.push((*i, rect(x, top, x + tw, top + bh)));
        x += tw + tab_gap;
    }
    let new_tab = more.then(|| rect(x, top, x + bh, top + bh));

    // Segunda fila: nombre del espacio y, a la derecha, ir a él.
    let bar_top = s(52.0);
    let go = rect(w - pad - s(156.0), bar_top + s(4.0), w - pad, bar_top + s(36.0));
    let title = rect(pad - s(8.0), bar_top, go.left - s(12.0), bar_top + s(40.0));
    let cols = COLS;
    let tile_w = (body.right - body.left - gap * (cols - 1)) / cols;
    let filter = rect(body.left + s(30.0), body.top, body.right, body.top + s(36.0));
    let list = rect(body.left, filter.bottom + s(8.0), body.right, body.bottom);
    let fy = (footer.top + footer.bottom) / 2;
    let confirm = rect(footer.right - s(160.0), fy - s(16.0), footer.right, fy + s(16.0));
    let cancel = rect(confirm.left - s(8.0) - s(110.0), fy - s(16.0), confirm.left - s(8.0), fy + s(16.0));
    let cards = if full { card_grid(&body, app.windows_in(app.pnl.view).len() + 1, s(16.0), s(42.0)) } else { Vec::new() };
    Layout {
        w,
        h,
        tabs,
        new_tab,
        title,
        go,
        expand,
        close,
        body,
        footer,
        tile_w,
        tile_h,
        gap,
        cols,
        row_h,
        filter,
        list,
        confirm,
        cancel,
        cards,
        full,
        scale,
    }
}

/// Reparte `n` tarjetas en `area` eligiendo el número de columnas que da la previsualización más grande
/// (proporción 16:10 bajo una cabecera de `header` píxeles). Las filas se centran en vertical.
pub fn card_grid(area: &RECT, n: usize, gap: i32, header: i32) -> Vec<RECT> {
    let (aw, ah) = (area.right - area.left, area.bottom - area.top);
    let n = n.max(1) as i32;
    let mut best = (0i64, 1, 0, 0);
    for cols in 1..=n {
        let rows = (n + cols - 1) / cols;
        let cw = (aw - gap * (cols - 1)) / cols;
        let max_ch = (ah - gap * (rows - 1)) / rows;
        if cw <= 0 || max_ch <= header {
            continue;
        }
        let ph = (max_ch - header).min(cw * 10 / 16);
        let pw = (ph * 16 / 10).min(cw);
        let score = pw as i64 * ph as i64;
        if score > best.0 {
            best = (score, cols, pw, ph + header);
        }
    }
    let (_, cols, cw, ch) = best;
    if cw == 0 {
        return Vec::new();
    }
    let rows = (n + cols - 1) / cols;
    let total_h = rows * ch + (rows - 1) * gap;
    let top = area.top + ((ah - total_h) / 2).max(0);
    (0..n)
        .map(|i| {
            let (row, col) = (i / cols, i % cols);
            // La última fila, si va incompleta, también centrada.
            let in_row = if row == rows - 1 { n - row * cols } else { cols };
            let row_w = in_row * cw + (in_row - 1) * gap;
            let left = area.left + (aw - row_w) / 2;
            let x = left + col * (cw + gap);
            let y = top + row * (ch + gap);
            rect(x, y, x + cw, y + ch)
        })
        .collect()
}

fn inside(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

/// Ventanas de la lista de añadir que pasan el filtro.
pub fn filtered(app: &App) -> Vec<isize> {
    let Mode::Add { filter, items, .. } = &app.pnl.mode else { return Vec::new() };
    let f = filter.to_lowercase();
    items
        .iter()
        .copied()
        .filter(|h| app.tile_alive(*h))
        .filter(|h| {
            f.is_empty()
                || app.tile_title(*h).to_lowercase().contains(&f)
                || app.alias.get(h).is_some_and(|a| a.to_lowercase().contains(&f))
                || app.tile_info(*h).is_some_and(|i| i.name.to_lowercase().contains(&f))
        })
        .collect()
}

pub fn hit(app: &App, x: i32, y: i32) -> Hit {
    let l = layout(app);
    let p = &app.pnl;
    if !inside(&rect(0, 0, l.w, l.h), x, y) {
        return Hit::None;
    }
    if let Some((i, r)) = l.tabs.iter().find(|(_, r)| inside(r, x, y)) {
        // Un espacio se puede cerrar si queda otro abierto.
        return if l.tabs.len() > 1 && inside(&l.tab_close(r), x, y) { Hit::TabClose(*i) } else { Hit::Tab(*i) };
    }
    if l.new_tab.is_some_and(|r| inside(&r, x, y)) {
        return Hit::NewTab;
    }
    if inside(&l.close, x, y) {
        return Hit::Close;
    }
    if matches!(p.mode, Mode::Tiles) && inside(&l.expand, x, y) {
        return Hit::Expand;
    }
    let tiles = matches!(p.mode, Mode::Tiles);
    if tiles && p.view != app.current && inside(&l.go, x, y) {
        return Hit::Go;
    }
    if inside(&l.title, x, y) {
        return Hit::Title;
    }
    match &p.mode {
        Mode::Tiles if inside(&l.body, x, y) => {
            let n = app.windows_in(p.view).len();
            for i in 0..=n {
                let r = l.tile(i, p.scroll);
                if inside(&r, x, y) {
                    return if i == n {
                        Hit::AddTile
                    } else if inside(&l.tile_close(&r), x, y) {
                        Hit::TileClose(i)
                    } else if inside(&l.tile_edit(&r), x, y) {
                        Hit::TileEdit(i)
                    } else {
                        Hit::Tile(i)
                    };
                }
            }
        }
        Mode::Add { .. } => {
            if inside(&l.filter, x, y) {
                return Hit::Filter;
            }
            if inside(&l.list, x, y) {
                let n = filtered(app).len();
                if let Some(i) = (0..n).find(|i| inside(&l.row(*i, p.scroll), x, y)) {
                    return Hit::Row(i);
                }
            }
            if inside(&l.confirm, x, y) {
                return Hit::Confirm;
            }
            if inside(&l.cancel, x, y) {
                return Hit::Cancel;
            }
        }
        _ => {}
    }
    Hit::Body
}

// ---------- Pintado ----------

/// Lienzo de 32 bpp: formas con antialiasing por software y texto con GDI encima.
pub struct Canvas<'a> {
    dc: HDC,
    px: &'a mut [u32],
    w: i32,
    h: i32,
}

impl<'a> Canvas<'a> {
    pub fn new(dc: HDC, px: &'a mut [u32], w: i32, h: i32) -> Self {
        Canvas { dc, px, w, h }
    }

    /// Rectángulo redondeado relleno, mezclado con lo que haya debajo y recortado a `clip`.
    pub fn round(&mut self, r: RECT, radius: f32, color: u32, clip: &RECT) {
        unsafe { GdiFlush() };
        let (cr, cg, cb) = ((color & 0xFF) as f32, ((color >> 8) & 0xFF) as f32, ((color >> 16) & 0xFF) as f32);
        let (rw, rh) = (r.right - r.left, r.bottom - r.top);
        let (x0, x1) = (r.left.max(clip.left).max(0), r.right.min(clip.right).min(self.w));
        let (y0, y1) = (r.top.max(clip.top).max(0), r.bottom.min(clip.bottom).min(self.h));
        for y in y0..y1 {
            for x in x0..x1 {
                let (cov, _) = rounded_coverage(x - r.left, y - r.top, rw, rh, radius);
                if cov <= 0.0 {
                    continue;
                }
                let i = (y * self.w + x) as usize;
                let p = self.px[i];
                let mix = |c: f32, shift: u32| {
                    let old = ((p >> shift) & 0xFF) as f32;
                    ((c * cov + old * (1.0 - cov)).round() as u32).min(255)
                };
                self.px[i] = (mix(cr, 16) << 16) | (mix(cg, 8) << 8) | mix(cb, 0);
            }
        }
    }

    /// Contorno de `width` píxeles: color por fuera y `inner` por dentro.
    pub fn ring(&mut self, r: RECT, radius: f32, color: u32, inner: u32, width: i32, clip: &RECT) {
        self.round(r, radius, color, clip);
        let d = rect(r.left + width, r.top + width, r.right - width, r.bottom - width);
        self.round(d, (radius - width as f32).max(0.0), inner, clip);
    }
}

/// Mezcla dos COLORREF: `t` = 1 da `a`.
pub fn mix(a: u32, b: u32, t: f32) -> u32 {
    let ch = |s: u32| {
        let (x, y) = (((a >> s) & 0xFF) as f32, ((b >> s) & 0xFF) as f32);
        ((x * t + y * (1.0 - t)).round() as u32) << s
    };
    ch(0) | ch(8) | ch(16)
}

fn lighten(c: u32) -> u32 {
    mix(0xFFFFFF, c, 0.15)
}

pub unsafe fn paint(app: &App, hdc: HDC) {
    let l = layout(app);
    let mem = CreateCompatibleDC(hdc);
    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = l.w;
    bmi.bmiHeader.biHeight = -l.h;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;
    let mut bits: *mut c_void = null_mut();
    let dib = CreateDIBSection(mem, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if dib.is_null() || bits.is_null() {
        DeleteDC(mem);
        return;
    }
    let old = SelectObject(mem, dib as HGDIOBJ);
    let full = rect(0, 0, l.w, l.h);
    fill(mem, &full, BG);
    SetBkMode(mem, TRANSPARENT as _);
    let mut cv = Canvas { dc: mem, px: std::slice::from_raw_parts_mut(bits as *mut u32, (l.w * l.h) as usize), w: l.w, h: l.h };

    paint_tabs(app, &l, &mut cv, &full);
    paint_bar(app, &l, &mut cv, &full);
    match &app.pnl.mode {
        Mode::Tiles if l.full => paint_cards(app, &l, &mut cv),
        Mode::Tiles => paint_tiles(app, &l, &mut cv),
        Mode::Add { .. } => paint_add(app, &l, &mut cv, &full),
    }
    paint_footer(app, &l, &mut cv, &full);

    GdiFlush();
    BitBlt(hdc, 0, 0, l.w, l.h, mem, 0, 0, SRCCOPY);
    SelectObject(mem, old);
    DeleteObject(dib as HGDIOBJ);
    DeleteDC(mem);
}

/// Botón de icono: fondo al pasar por encima y el glifo centrado.
unsafe fn icon_button(cv: &mut Canvas, l: &Layout, r: RECT, g: &str, hover: bool, font: HFONT, clip: &RECT) {
    if hover {
        cv.round(r, l.s(6.0) as f32, BUTTON_HOVER, clip);
    }
    text(cv.dc, g, &r, if hover { TEXT } else { DIM }, font, DT_CENTER);
}

unsafe fn paint_tabs(app: &App, l: &Layout, cv: &mut Canvas, full: &RECT) {
    let p = &app.pnl;
    for &(i, r) in &l.tabs {
        let c = app.colors[i];
        let hovered = matches!(p.hover, Hit::Tab(x) | Hit::TabClose(x) if x == i);
        let drop_here = (p.ext_drag.is_some() && p.ext_hover == Hit::Tab(i)) || (p.dragging_tile() && p.hover == Hit::Tab(i));
        let selected = i == p.view;
        let bg = if drop_here {
            Some(mix(c, BG, 0.35))
        } else if selected {
            Some(SURFACE)
        } else if hovered {
            Some(0x282828)
        } else {
            None
        };
        if let Some(bg) = bg {
            cv.round(r, l.s(6.0) as f32, bg, full);
        }
        let n = app.windows_in(i).len();
        let lit = n > 0 || i == app.current || selected;
        // Número del atajo en su círculo de color (apagado si el espacio está vacío).
        let cy = (r.top + r.bottom) / 2;
        let badge = rect(r.left + l.s(8.0), cy - l.s(9.0), r.left + l.s(26.0), cy + l.s(9.0));
        let bc = if lit { c } else { mix(c, BG, 0.45) };
        cv.round(badge, l.s(9.0) as f32, bc, full);
        text(cv.dc, &(i + 1).to_string(), &badge, text_on(bc), app.fonts.small, DT_CENTER);
        let closable = hovered && l.tabs.len() > 1;
        let right = if closable { r.right - l.s(28.0) } else { r.right - l.s(8.0) };
        let tr = rect(r.left + l.s(34.0), r.top, right, r.bottom);
        let color = if selected { TEXT } else if lit { DIM } else { FAINT };
        text(cv.dc, &app.cfg.espacios[i].nombre, &tr, color, app.fonts.normal, DT_LEFT | DT_END_ELLIPSIS);
        if closable {
            let x = l.tab_close(&r);
            if p.hover == Hit::TabClose(i) {
                cv.round(x, l.s(4.0) as f32, 0x3A3A3A, full);
            }
            text(cv.dc, glyph::CLOSE, &x, DIM, app.fonts.icons_small, DT_CENTER);
        }
        // El espacio actual lleva debajo una rayita de su color.
        if i == app.current {
            let mid = (r.left + r.right) / 2;
            let u = rect(mid - l.s(8.0), r.bottom - l.s(3.0), mid + l.s(8.0), r.bottom);
            cv.round(u, l.s(1.5) as f32, c, full);
        }
    }
    if let Some(r) = l.new_tab {
        icon_button(cv, l, r, glyph::ADD, p.hover == Hit::NewTab, app.fonts.icons, full);
    }
    if matches!(p.mode, Mode::Tiles) {
        icon_button(cv, l, l.expand, if p.full { glyph::SHRINK } else { glyph::FULL }, p.hover == Hit::Expand, app.fonts.icons, full);
    }
    icon_button(cv, l, l.close, glyph::CLOSE, p.hover == Hit::Close, app.fonts.icons, full);
}

/// Mensaje de estado de la segunda fila (escribiendo, arrastrando…): texto y color.
fn bar_status(app: &App) -> Option<(String, u32)> {
    let p = &app.pnl;
    if p.rename.is_some() {
        return Some(("Intro guarda · Esc cancela".into(), DIM));
    }
    if p.tile_rename.is_some() {
        return Some(("Título propio · Intro guarda · vacío vuelve al original".into(), DIM));
    }
    if p.ext_drag.is_some() && p.ext_hover != Hit::None {
        let target = if let Hit::Tab(i) = p.ext_hover { i } else { p.view };
        let name = &app.cfg.espacios[target].nombre;
        let msg = if app.tab_source.is_some() { format!("Suelta: la pestaña vuelve a su ventana y entra en «{name}»") } else { format!("Suelta para añadirla a «{name}»") };
        return Some((msg, app.colors[target]));
    }
    if p.dragging_tile() {
        return Some(("Suéltala sobre otro espacio para moverla".into(), DIM));
    }
    None
}

unsafe fn paint_bar(app: &App, l: &Layout, cv: &mut Canvas, full: &RECT) {
    let p = &app.pnl;
    let c = app.colors[p.view];
    let t = l.title;
    let inner = rect(t.left + l.s(8.0), t.top, t.right, t.bottom);
    let after = if p.rename.is_some() {
        // El texto lo pinta el cuadro de texto nativo colocado encima.
        let frame = rect(t.left, t.top + l.s(2.0), t.right, t.bottom - l.s(2.0));
        cv.ring(frame, l.s(6.0) as f32, c, EDIT_BG, l.s(1.5).max(1), full);
        frame.right
    } else {
        if p.hover == Hit::Title {
            let name_w = text_width(app.fonts.title, &app.cfg.espacios[p.view].nombre);
            let hr = rect(t.left, t.top + l.s(2.0), (inner.left + name_w + l.s(8.0)).min(t.right), t.bottom - l.s(2.0));
            cv.round(hr, l.s(6.0) as f32, 0x282828, full);
        }
        let name = &app.cfg.espacios[p.view].nombre;
        let nw = text_width(app.fonts.title, name).min(inner.right - inner.left - l.s(120.0));
        text(cv.dc, name, &rect(inner.left, inner.top, inner.left + nw, inner.bottom), TEXT, app.fonts.title, DT_LEFT | DT_END_ELLIPSIS);
        inner.left + nw
    };
    let ir = rect(after + l.s(12.0), t.top + l.s(3.0), t.right, t.bottom);
    match bar_status(app) {
        Some((msg, color)) => text(cv.dc, &msg, &ir, color, app.fonts.small, DT_LEFT | DT_END_ELLIPSIS),
        None if p.rename.is_none() => {
            let n = app.windows_in(p.view).len();
            let info = match n {
                0 => "vacío".to_string(),
                1 => "1 ventana".to_string(),
                n => format!("{n} ventanas"),
            };
            text(cv.dc, &info, &ir, DIM, app.fonts.small, DT_LEFT | DT_END_ELLIPSIS);
        }
        None => {}
    }

    if matches!(p.mode, Mode::Tiles) {
        if p.view != app.current {
            let bg = if p.hover == Hit::Go { lighten(c) } else { c };
            cv.round(l.go, l.s(6.0) as f32, bg, full);
            text(cv.dc, "Ir a este espacio", &l.go, text_on(bg), app.fonts.bold, DT_CENTER);
        } else {
            // «Actual», con el punto de su color.
            let tw = text_width(app.fonts.small, "Espacio actual");
            let x = l.go.right - tw;
            let cy = (l.go.top + l.go.bottom) / 2;
            cv.round(rect(x - l.s(14.0), cy - l.s(3.0), x - l.s(8.0), cy + l.s(3.0)), l.s(3.0) as f32, c, full);
            text(cv.dc, "Espacio actual", &rect(x, l.go.top, l.go.right, l.go.bottom), DIM, app.fonts.small, DT_LEFT);
        }
    }
}

/// Fila de «Añadir» que es un navegador con sus pestañas debajo: no se marca, se marcan sus pestañas.
pub fn is_header_row(app: &App, h: isize) -> bool {
    let Mode::Add { items, .. } = &app.pnl.mode else { return false };
    h > 0 && items.iter().any(|k| *k < 0 && app.tile_window(*k) == h)
}

/// Segunda línea de una tesela de pestaña: navegador y estado.
fn tab_label(info: Option<&crate::winutil::AppInfo>, s: TabState) -> String {
    // El icono ya dice qué navegador es: aquí solo el estado, que cabe entero.
    let _ = info;
    match s {
        TabState::Selected => "Pestaña activa".to_string(),
        TabState::Background => "Pestaña en segundo plano".to_string(),
        TabState::Closed => "Cerrada · clic para reabrir".to_string(),
    }
}

/// Rectángulo de `w`×`h` encajado y centrado en `r` sin deformar.
pub fn fit(w: i32, h: i32, r: &RECT) -> RECT {
    let (rw, rh) = (r.right - r.left, r.bottom - r.top);
    if w <= 0 || h <= 0 || rw <= 0 || rh <= 0 {
        return *r;
    }
    let scale = (rw as f32 / w as f32).min(rh as f32 / h as f32);
    let (fw, fh) = ((w as f32 * scale) as i32, (h as f32 * scale) as i32);
    let (x, y) = (r.left + (rw - fw) / 2, r.top + (rh - fh) / 2);
    rect(x, y, x + fw, y + fh)
}

/// Vista de pantalla completa: una tarjeta grande por ventana con su previsualización.
unsafe fn paint_cards(app: &App, l: &Layout, cv: &mut Canvas) {
    let p = &app.pnl;
    let c = app.colors[p.view];
    let all = rect(0, 0, l.w, l.h);
    let dc = cv.dc;
    if p.ext_drag.is_some() && !matches!(p.ext_hover, Hit::None | Hit::Tab(_)) {
        let g = l.s(4.0);
        let b = l.body;
        cv.ring(rect(b.left - g, b.top - g, b.right + g, b.bottom + g), l.s(12.0) as f32, c, mix(c, BG, 0.10), l.s(2.0).max(1), &all);
    }
    let wins = app.windows_in(p.view);
    for i in 0..=wins.len() {
        let r = l.tile(i, 0);
        if r.right <= r.left {
            continue;
        }
        let radius = l.s(10.0) as f32;
        if i == wins.len() {
            let hov = p.hover == Hit::AddTile;
            cv.ring(r, radius, if hov { 0x5A5A5A } else { LINE }, if hov { TILE } else { BG }, l.s(1.0).max(1), &all);
            text(dc, "Añadir ventanas", &r, if hov { TEXT } else { DIM }, app.fonts.subtitle, DT_CENTER);
            continue;
        }
        let h = wins[i];
        let state = app.tab_state(h);
        let closed = state == Some(TabState::Closed);
        let hov = matches!(p.hover, Hit::Tile(x) | Hit::TileClose(x) | Hit::TileEdit(x) if x == i);
        let lifted = p.tile_drag.as_ref().is_some_and(|d| d.started && d.hwnd == h);
        let editing = p.tile_rename.as_ref().is_some_and(|(w, _)| *w == h);
        let bg = if lifted {
            mix(c, TILE, 0.25)
        } else if closed {
            if hov { 0x2A2A2A } else { CLOSED_BG }
        } else if hov {
            TILE_HOVER
        } else {
            TILE
        };
        cv.round(r, radius, bg, &all);
        // La última ventana usada del espacio, con el contorno de su color.
        if app.last_active[p.view] == h {
            cv.ring(r, radius, c, bg, l.s(2.0).max(1), &all);
        }

        let info = app.tile_info(h);
        if let Some(info) = info {
            let sz = l.s(22.0);
            DrawIconEx(dc, r.left + l.s(12.0), r.top + l.s(10.0), app.tile_icon(h, info.icon, sz), sz, sz, 0, null_mut(), DI_NORMAL);
        }
        if editing {
            cv.ring(l.tile_edit_box(&r), l.s(5.0) as f32, c, EDIT_BG, l.s(1.5).max(1), &all);
        } else {
            let right = if hov { r.right - l.s(62.0) } else { r.right - l.s(12.0) };
            let (main, font) = match app.alias.get(&h) {
                Some(a) => (a.clone(), if closed { app.fonts.strike } else { app.fonts.bold }),
                None => (app.tile_title(h), if closed { app.fonts.strike } else { app.fonts.normal }),
            };
            let tr = rect(r.left + l.s(42.0), r.top + l.s(4.0), right, r.top + l.s(24.0));
            text(dc, &main, &tr, if closed { DIM } else { TEXT }, font, DT_LEFT | DT_END_ELLIPSIS);
            let sub = match (app.alias.contains_key(&h), state) {
                (true, _) => app.tile_title(h),
                (false, Some(s)) => tab_label(info, s),
                (false, None) => info.map(|i| i.name.clone()).unwrap_or_default(),
            };
            text(dc, &sub, &rect(r.left + l.s(42.0), r.top + l.s(22.0), right, r.top + l.s(40.0)), DIM, app.fonts.small, DT_LEFT | DT_END_ELLIPSIS);
        }
        if hov && !editing {
            let e = l.tile_edit(&r);
            cv.round(e, l.s(4.0) as f32, if p.hover == Hit::TileEdit(i) { 0x444444 } else { 0x333333 }, &all);
            text(dc, glyph::EDIT, &e, TEXT, app.fonts.icons_small, DT_CENTER);
            let x = l.tile_close(&r);
            cv.round(x, l.s(4.0) as f32, if p.hover == Hit::TileClose(i) { 0x444444 } else { 0x333333 }, &all);
            text(dc, glyph::REMOVE, &x, TEXT, app.fonts.icons_small, DT_CENTER);
        }

        // Previsualización: en vivo la pinta Windows encima (miniatura DWM); si no, la última foto o el icono.
        let pr = l.preview(&r);
        cv.round(pr, l.s(6.0) as f32, 0x181818, &all);
        if app.has_thumb(h) {
            continue;
        }
        // Pestaña cerrada o en segundo plano: su ventana enseña otra cosa, así que no se usa su foto.
        if let Some(s) = state.filter(|s| *s != TabState::Selected) {
            if let Some(info) = info {
                let sz = l.s(48.0);
                let (cx, cy) = ((pr.left + pr.right) / 2, (pr.top + pr.bottom) / 2);
                DrawIconEx(dc, cx - sz / 2, cy - sz / 2 - l.s(12.0), app.tile_icon(h, info.icon, sz), sz, sz, 0, null_mut(), DI_NORMAL);
            }
            let msg = if s == TabState::Closed { "Pestaña cerrada · clic para reabrirla" } else { "Pestaña en segundo plano · clic para verla" };
            let tr = rect(pr.left, (pr.top + pr.bottom) / 2 + l.s(20.0), pr.right, (pr.top + pr.bottom) / 2 + l.s(44.0));
            text(dc, msg, &tr, DIM, app.fonts.small, DT_CENTER);
            continue;
        }
        let snap = app.snaps.get(&app.tile_window(h));
        if let Some(snap) = snap {
            let f = fit(snap.w, snap.h, &pr);
            let mem = CreateCompatibleDC(dc);
            let old = SelectObject(mem, snap.bmp as HGDIOBJ);
            SetStretchBltMode(dc, HALFTONE);
            SetBrushOrgEx(dc, 0, 0, null_mut());
            StretchBlt(dc, f.left, f.top, f.right - f.left, f.bottom - f.top, mem, 0, 0, snap.w, snap.h, SRCCOPY);
            SelectObject(mem, old);
            DeleteDC(mem);
            let badge = rect(f.left + l.s(8.0), f.bottom - l.s(30.0), f.left + l.s(96.0), f.bottom - l.s(8.0));
            cv.round(badge, l.s(11.0) as f32, 0x202020, &all);
            text(dc, "minimizada", &badge, DIM, app.fonts.small, DT_CENTER);
        } else {
            if let Some(info) = info {
                let sz = l.s(48.0);
                let (cx, cy) = ((pr.left + pr.right) / 2, (pr.top + pr.bottom) / 2);
                DrawIconEx(dc, cx - sz / 2, cy - sz / 2 - l.s(12.0), app.tile_icon(h, info.icon, sz), sz, sz, 0, null_mut(), DI_NORMAL);
            }
            let tr = rect(pr.left, (pr.top + pr.bottom) / 2 + l.s(20.0), pr.right, (pr.top + pr.bottom) / 2 + l.s(44.0));
            text(dc, "Minimizada: se verá en cuanto la uses una vez", &tr, DIM, app.fonts.small, DT_CENTER);
        }
    }
}

unsafe fn paint_tiles(app: &App, l: &Layout, cv: &mut Canvas) {
    let p = &app.pnl;
    let c = app.colors[p.view];
    let body = l.body;
    let all = rect(0, 0, l.w, l.h);
    let dropping = p.ext_drag.is_some() && !matches!(p.ext_hover, Hit::None | Hit::Tab(_));

    // Zona de soltar resaltada con el color del espacio.
    if dropping {
        let g = l.s(4.0);
        let r = rect(body.left - g, body.top - g, body.right + g, body.bottom + g);
        cv.ring(r, l.s(10.0) as f32, c, mix(c, BG, 0.10), l.s(2.0).max(1), &all);
    }

    let dc = cv.dc;
    SaveDC(dc);
    IntersectClipRect(dc, body.left, body.top, body.right, body.bottom);
    let wins = app.windows_in(p.view);
    let radius = l.s(6.0) as f32;
    for i in 0..=wins.len() {
        let r = l.tile(i, p.scroll);
        if r.bottom < body.top || r.top > body.bottom {
            continue;
        }
        let cy = (r.top + r.bottom) / 2;
        if i == wins.len() {
            let hov = p.hover == Hit::AddTile;
            if hov {
                cv.round(r, radius, TILE, &body);
            } else {
                cv.ring(r, radius, LINE, BG, l.s(1.0).max(1), &body);
            }
            let color = if hov { TEXT } else { DIM };
            let gw = l.s(16.0);
            let label = "Añadir ventanas";
            let tw = text_width(app.fonts.normal, label);
            let x = (r.left + r.right - gw - l.s(8.0) - tw) / 2;
            text(dc, glyph::ADD, &rect(x, r.top, x + gw, r.bottom), color, app.fonts.icons_small, DT_CENTER);
            text(dc, label, &rect(x + gw + l.s(8.0), r.top, r.right, r.bottom), color, app.fonts.normal, DT_LEFT);
            // Espacio vacío: la pista va en lo que queda de la fila.
            if wins.is_empty() {
                let hint = rect(r.right + l.s(16.0), r.top, body.right, r.bottom);
                text(dc, "o arrastra aquí cualquier ventana cogiéndola por su barra de título", &hint, FAINT, app.fonts.small, DT_LEFT | DT_END_ELLIPSIS);
            }
            continue;
        }
        let h = wins[i];
        let state = app.tab_state(h);
        let closed = state == Some(TabState::Closed);
        let hov = matches!(p.hover, Hit::Tile(x) | Hit::TileClose(x) | Hit::TileEdit(x) if x == i);
        let editing = p.tile_rename.as_ref().is_some_and(|(w, _)| *w == h);
        let lifted = p.tile_drag.as_ref().is_some_and(|d| d.started && d.hwnd == h);
        let bg = if lifted {
            mix(c, TILE, 0.30)
        } else if closed {
            if hov { TILE } else { CLOSED_BG }
        } else if hov {
            TILE_HOVER
        } else {
            TILE
        };
        cv.round(r, radius, bg, &body);
        // La última usada del espacio lleva la marca de su color a la izquierda.
        if app.last_active[p.view] == h {
            cv.round(rect(r.left + l.s(3.0), cy - l.s(9.0), r.left + l.s(6.0), cy + l.s(9.0)), l.s(1.5) as f32, c, &body);
        }
        let info = app.tile_info(h);
        if let Some(info) = info {
            let sz = l.s(24.0);
            DrawIconEx(dc, r.left + l.s(12.0), cy - sz / 2, app.tile_icon(h, info.icon, sz), sz, sz, 0, null_mut(), DI_NORMAL);
        }
        let tx = r.left + l.s(48.0);
        let right = if hov && !editing { l.tile_edit(&r).left - l.s(4.0) } else { r.right - l.s(10.0) };
        let real = app.tile_title(h);
        let (main, font) = match app.alias.get(&h) {
            Some(a) => (a.clone(), if closed { app.fonts.strike } else { app.fonts.bold }),
            None => (real.clone(), if closed { app.fonts.strike } else { app.fonts.bold }),
        };
        let sub = match (app.alias.contains_key(&h), state) {
            (true, _) => real,
            (false, Some(s)) => tab_label(info, s),
            (false, None) => info.map(|i| i.name.clone()).unwrap_or_default(),
        };
        if editing {
            // Marco del título propio; el texto lo pinta el cuadro de texto nativo.
            cv.ring(l.tile_edit_box(&r), l.s(5.0) as f32, c, EDIT_BG, l.s(1.5).max(1), &body);
        } else {
            text(dc, &main, &rect(tx, cy - l.s(19.0), right, cy + l.s(1.0)), if closed { DIM } else { TEXT }, font, DT_LEFT | DT_END_ELLIPSIS);
        }
        let sub_color = if closed { CLOSED_TEXT } else { DIM };
        text(dc, &sub, &rect(tx, cy + l.s(2.0), right, cy + l.s(20.0)), sub_color, app.fonts.small, DT_LEFT | DT_END_ELLIPSIS);
        if hov && !editing {
            for (hit, g, rr) in [(Hit::TileEdit(i), glyph::EDIT, l.tile_edit(&r)), (Hit::TileClose(i), glyph::REMOVE, l.tile_close(&r))] {
                if p.hover == hit {
                    cv.round(rr, l.s(4.0) as f32, 0x3D3D3D, &body);
                }
                text(dc, g, &rr, if p.hover == hit { TEXT } else { DIM }, app.fonts.icons_small, DT_CENTER);
            }
        }
    }
    RestoreDC(dc, -1);
}

unsafe fn paint_add(app: &App, l: &Layout, cv: &mut Canvas, full: &RECT) {
    let p = &app.pnl;
    let Mode::Add { filter, checked, .. } = &p.mode else { return };
    let c = app.colors[p.view];
    let dc = cv.dc;

    let fb = l.filter_box();
    cv.ring(fb, l.s(6.0) as f32, if filter.is_empty() { LINE } else { c }, EDIT_BG, l.s(1.0).max(1), full);
    text(dc, glyph::SEARCH, &rect(fb.left + l.s(8.0), fb.top, fb.left + l.s(28.0), fb.bottom), DIM, app.fonts.icons_small, DT_CENTER);

    let list = l.list;
    let items = filtered(app);
    SaveDC(dc);
    IntersectClipRect(dc, list.left, list.top, list.right, list.bottom);
    for (i, h) in items.iter().enumerate() {
        let r = l.row(i, p.scroll);
        if r.bottom < list.top || r.top > list.bottom {
            continue;
        }
        let hov = p.hover == Hit::Row(i);
        let row_bg = if hov { TILE } else { BG };
        if hov {
            cv.round(r, l.s(6.0) as f32, row_bg, &list);
        }
        let cy = (r.top + r.bottom) / 2;
        let cb = rect(r.left + l.s(10.0), cy - l.s(10.0), r.left + l.s(30.0), cy + l.s(10.0));
        if is_header_row(app, *h) {
            // Encabezado de un navegador: se eligen sus pestañas, no la ventana.
        } else if checked.contains(h) {
            cv.round(cb, l.s(4.0) as f32, c, &list);
            text(dc, glyph::CHECK, &cb, text_on(c), app.fonts.icons_small, DT_CENTER);
        } else {
            cv.ring(cb, l.s(4.0) as f32, 0x8A8A8A, row_bg, l.s(1.0).max(1), &list);
        }
        // Las pestañas van debajo de su navegador, sangradas.
        let tab = *h < 0;
        let indent = if tab { l.s(26.0) } else { 0 };
        let info = app.tile_info(*h);
        if let Some(info) = info {
            let sz = if tab { l.s(16.0) } else { l.s(20.0) };
            DrawIconEx(dc, r.left + l.s(42.0) + indent, cy - sz / 2, app.tile_icon(*h, info.icon, sz), sz, sz, 0, null_mut(), DI_NORMAL);
        }
        let tr = rect(r.left + l.s(72.0) + indent, r.top, r.right - l.s(200.0), r.bottom);
        let shown = app.alias.get(h).cloned().unwrap_or_else(|| app.tile_title(*h));
        text(dc, &shown, &tr, TEXT, app.fonts.normal, DT_LEFT | DT_END_ELLIPSIS);
        let nr = rect(r.right - l.s(190.0), r.top, r.right - l.s(60.0), r.bottom);
        let kind = if tab { "Pestaña".to_string() } else { info.map(|i| i.name.clone()).unwrap_or_default() };
        text(dc, &kind, &nr, DIM, app.fonts.small, DT_LEFT | DT_END_ELLIPSIS);
        if let Some(w) = app.ws_of(*h) {
            let d = rect(r.right - l.s(44.0), cy - l.s(9.0), r.right - l.s(26.0), cy + l.s(9.0));
            cv.round(d, l.s(9.0) as f32, app.colors[w], &list);
            text(dc, &(w + 1).to_string(), &d, text_on(app.colors[w]), app.fonts.small, DT_CENTER);
        }
    }
    if items.is_empty() {
        let msg = if filter.is_empty() { "No hay más ventanas abiertas." } else { "Ninguna ventana coincide con el filtro." };
        text(dc, msg, &rect(list.left, list.top, list.right, list.top + l.s(60.0)), DIM, app.fonts.normal, DT_CENTER);
    }
    RestoreDC(dc, -1);
}

unsafe fn paint_footer(app: &App, l: &Layout, cv: &mut Canvas, full: &RECT) {
    let p = &app.pnl;
    let c = app.colors[p.view];
    let f = l.footer;
    match &p.mode {
        Mode::Tiles if p.full => {
            let msg = bar_status(app).map(|(m, _)| m).unwrap_or_else(|| {
                "Clic en una ventana para ir a ella  ·  arrástrala a otro espacio para moverla  ·  F11 o Esc: vista compacta".to_string()
            });
            text(cv.dc, &msg, &f, FAINT, app.fonts.small, DT_LEFT | DT_END_ELLIPSIS);
        }
        Mode::Tiles => {}
        Mode::Add { checked, .. } => {
            // Línea fina que separa la lista de los botones.
            cv.round(rect(f.left, f.top, f.right, f.top + 1), 0.0, LINE, full);
            let n = checked.len();
            let sel = match n {
                0 => "Marca las ventanas que quieras añadir".to_string(),
                1 => "1 seleccionada".to_string(),
                n => format!("{n} seleccionadas"),
            };
            text(cv.dc, &sel, &rect(f.left, f.top, l.cancel.left - l.s(10.0), f.bottom), DIM, app.fonts.small, DT_LEFT);
            let cbg = if p.hover == Hit::Cancel { TILE_HOVER } else { TILE };
            cv.round(l.cancel, l.s(6.0) as f32, cbg, full);
            text(cv.dc, "Cancelar", &l.cancel, TEXT, app.fonts.normal, DT_CENTER);
            if n > 0 {
                let bg = if p.hover == Hit::Confirm { lighten(c) } else { c };
                cv.round(l.confirm, l.s(6.0) as f32, bg, full);
                let label = if n == 1 { "Añadir 1 ventana".to_string() } else { format!("Añadir {n} ventanas") };
                text(cv.dc, &label, &l.confirm, text_on(bg), app.fonts.bold, DT_CENTER);
            } else {
                cv.round(l.confirm, l.s(6.0) as f32, 0x262626, full);
                text(cv.dc, "Añadir", &l.confirm, FAINT, app.fonts.bold, DT_CENTER);
            }
        }
    }
}
