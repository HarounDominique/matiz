//! Vista general (clic en la píldora): la pantalla se oscurece y aparece una ventana flotante por cada espacio
//! abierto, con un borde fino de su color y sus ventanas en miniatura.
//!
//! - Clic en una tarjeta: se va a ese espacio. Clic en una miniatura: a esa ventana o pestaña.
//! - Arrastrar una miniatura a otra tarjeta la cambia de espacio.
//! - «Gestionar» abre el panel de ese espacio. «+ Nuevo espacio» abre uno (también soltando ahí una miniatura). Esc, clic en el fondo o cambiar de ventana: se cierra.

use crate::config::SLOTS;
use crate::panel::{card_grid, fit, mix, Canvas};
use crate::tabs::TabState;
use crate::ui::{glyph, rect, text, BG, DIM, FAINT, STROKE, SURFACE, SURFACE_HOVER, TEXT};
use crate::winutil::text_on;
use crate::{defer_if_busy, try_with, App};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const ITEM: u32 = SURFACE;
const ITEM_HOVER: u32 = SURFACE_HOVER;
/// Opacidad del fondo oscurecido.
const BACKDROP_ALPHA: u8 = 170;
const WM_MOUSELEAVE: u32 = 0x02A3;
const TIMER_REFRESH: usize = 1;
/// Índice de la tarjeta «+ Nuevo espacio» (después de las de los espacios).
pub const NEW: usize = SLOTS;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    /// En la tarjeta, fuera de las miniaturas.
    Card,
    Item(usize),
    Manage,
}

pub struct Drag {
    pub space: usize,
    pub key: isize,
    pub from: POINT,
    pub started: bool,
}

pub struct Overview {
    pub backdrop: HWND,
    /// Una ventana por espacio (se muestran las de los espacios abiertos) y la de «+ Nuevo espacio».
    pub cards: [HWND; SLOTS + 1],
    pub open: bool,
    /// Rectángulo en pantalla de cada tarjeta visible.
    pub rects: Vec<(usize, RECT)>,
    pub hover: Option<(usize, Hit)>,
    pub drag: Option<Drag>,
    pub drop_target: Option<usize>,
    /// Ventana ajena que se está arrastrando por su barra de título (se abrió la vista al llevarla a la píldora).
    pub ext: Option<isize>,
    /// Ventana ajena que empezó a moverse con todo cerrado: si llega a la píldora, se abre la vista.
    pub candidate: Option<isize>,
    /// Ratón seguido (TrackMouseEvent) en cada tarjeta.
    tracking: [bool; SLOTS + 1],
    /// Miniaturas en vivo: (espacio, tesela) → id de DWM.
    thumbs: RefCell<HashMap<(usize, isize), isize>>,
}

/// Disposición de una tarjeta, en coordenadas de su ventana.
pub struct CardLayout {
    pub manage: RECT,
    pub body: RECT,
    pub cells: Vec<RECT>,
    caption: i32,
}

impl CardLayout {
    fn preview(&self, cell: &RECT, s: impl Fn(f32) -> i32) -> RECT {
        rect(cell.left + s(6.0), cell.top + s(6.0), cell.right - s(6.0), cell.bottom - self.caption)
    }
}

fn sc(app: &App, v: f32) -> i32 {
    (v * app.scale).round() as i32
}

pub fn card_layout(app: &App, w: usize, cw: i32, ch: i32) -> CardLayout {
    let s = |v: f32| sc(app, v);
    let pad = s(14.0);
    let manage = rect(cw - pad - s(96.0), s(14.0), cw - pad, s(42.0));
    let body = rect(pad, s(56.0), cw - pad, ch - pad);
    let n = app.windows_in(w).len();
    let caption = s(30.0);
    let cells = if n == 0 { Vec::new() } else { top_grid(&body, n, s(10.0), caption) };
    CardLayout { manage, body, cells, caption }
}

/// Como `card_grid`, pero las filas empiezan arriba (las tarjetas de espacios con pocas ventanas no quedan con
/// las miniaturas flotando en medio).
fn top_grid(area: &RECT, n: usize, gap: i32, caption: i32) -> Vec<RECT> {
    let mut cells = card_grid(area, n, gap, caption);
    if let Some(min_top) = cells.iter().map(|r| r.top).min() {
        let dy = min_top - area.top;
        for r in &mut cells {
            r.top -= dy;
            r.bottom -= dy;
        }
    }
    cells
}

impl Overview {
    pub unsafe fn create(inst: HINSTANCE) -> Overview {
        let reg = |name: &str, proc_: WNDPROC| {
            let cls = crate::wide(name);
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                lpfnWndProc: proc_,
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: inst,
                hIcon: null_mut(),
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                hbrBackground: null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: cls.as_ptr(),
                hIconSm: null_mut(),
            };
            RegisterClassExW(&wc);
        };
        reg("GestorVentanas.Fondo", Some(backdrop_proc));
        reg("GestorVentanas.Tarjeta", Some(card_proc));
        let title = crate::wide("Gestor de ventanas");
        let backdrop = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
            crate::wide("GestorVentanas.Fondo").as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            inst,
            std::ptr::null(),
        );
        SetLayeredWindowAttributes(backdrop, 0, BACKDROP_ALPHA, LWA_ALPHA);
        let mut cards = [null_mut(); SLOTS + 1];
        for (i, c) in cards.iter_mut().enumerate() {
            *c = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                crate::wide("GestorVentanas.Tarjeta").as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                inst,
                std::ptr::null(),
            );
            SetWindowLongPtrW(*c, GWLP_USERDATA, i as isize + 1);
            crate::ui::round_corners(*c);
        }
        Overview {
            backdrop,
            cards,
            open: false,
            rects: Vec::new(),
            hover: None,
            drag: None,
            drop_target: None,
            ext: None,
            candidate: None,
            tracking: [false; SLOTS + 1],
            thumbs: RefCell::new(HashMap::new()),
        }
    }

    /// Se está arrastrando algo (una miniatura o una ventana de fuera) hacia las tarjetas.
    pub fn dragging(&self) -> bool {
        self.ext.is_some() || self.drag.as_ref().is_some_and(|d| d.started)
    }

    pub fn has_thumb(&self, w: usize, k: isize) -> bool {
        self.thumbs.borrow().contains_key(&(w, k))
    }

    fn space_at(&self, p: POINT) -> Option<usize> {
        self.rects.iter().find(|(_, r)| p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom).map(|(w, _)| *w)
    }
}

/// Monitor donde está la píldora (o el de la ventana activa).
unsafe fn monitor(app: &App) -> MONITORINFO {
    let h = if IsWindowVisible(app.overlay) != 0 { app.overlay } else { GetForegroundWindow() };
    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi);
    mi
}

impl App {
    pub fn open_overview(&mut self) {
        self.show_overview(true);
    }

    /// Abre la vista; sin `activate` no toma el foco (para no cortar el arrastre de una ventana en curso).
    fn show_overview(&mut self, activate: bool) {
        if self.panel_open() {
            self.close_panel();
        }
        self.prune();
        self.refresh_all_tabs();
        self.refresh();
        unsafe {
            let mi = monitor(self);
            let m = mi.rcMonitor;
            SetWindowPos(self.ov.backdrop, HWND_TOPMOST, m.left, m.top, m.right - m.left, m.bottom - m.top, SWP_NOACTIVATE);
            let from = if IsWindowVisible(self.ov.backdrop) != 0 { 90 } else { 0 };
            self.animate(self.ov.backdrop, from, BACKDROP_ALPHA, (m.left, m.top), (0, 0), 200, 0, crate::anim::End::Stay);
            if activate {
                SetWindowPos(self.ov.backdrop, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW);
                SetForegroundWindow(self.ov.backdrop);
                SetFocus(self.ov.backdrop);
            } else {
                SetWindowPos(self.ov.backdrop, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW | SWP_NOACTIVATE);
            }
            self.ov.open = true;
            self.ov.hover = None;
            self.ov.drag = None;
            self.ov.drop_target = None;
            self.layout_overview();
            SetTimer(self.ov.backdrop, TIMER_REFRESH, 1000, None);
        }
    }

    /// Coloca una tarjeta por espacio abierto en la zona de trabajo del monitor.
    pub fn layout_overview(&mut self) {
        unsafe {
            let wa = monitor(self).rcWork;
            let scale = self.scale;
            let s = move |v: f32| (v * scale).round() as i32;
            let area = rect(wa.left + s(48.0), wa.top + s(40.0), wa.right - s(48.0), wa.bottom - s(40.0));
            // Espacios con ventanas en una rejilla grande; los vacíos y «Nuevo espacio», en una fila baja debajo.
            let active = self.cfg.active();
            let (big, mut small): (Vec<usize>, Vec<usize>) = active.iter().partition(|w| !self.windows_in(**w).is_empty());
            if active.len() < SLOTS {
                small.push(NEW);
            }
            let gap = s(24.0);
            let strip_h = s(150.0);
            let mut rects: Vec<(usize, RECT)> = Vec::new();
            let grid_area = if small.is_empty() { area } else { rect(area.left, area.top, area.right, area.bottom - strip_h - gap) };
            if !big.is_empty() {
                rects.extend(big.iter().copied().zip(card_grid(&grid_area, big.len(), gap, s(56.0))));
            }
            if !small.is_empty() {
                let k = small.len() as i32;
                let cw = s(340.0).min((area.right - area.left - gap * (k - 1)) / k);
                let row_w = cw * k + gap * (k - 1);
                let top = rects.iter().map(|(_, r)| r.bottom).max().map_or(area.top, |b| b + gap);
                let left = (area.left + area.right - row_w) / 2;
                for (n, w) in small.iter().enumerate() {
                    let x = left + n as i32 * (cw + gap);
                    rects.push((*w, rect(x, top, x + cw, top + strip_h)));
                }
            }
            // Todo el bloque centrado en vertical.
            if let (Some(t), Some(b)) = (rects.iter().map(|(_, r)| r.top).min(), rects.iter().map(|(_, r)| r.bottom).max()) {
                let dy = area.top + ((area.bottom - area.top) - (b - t)) / 2 - t;
                for (_, r) in &mut rects {
                    r.top += dy;
                    r.bottom += dy;
                }
            }
            self.ov.rects = rects;
            let mut order = 0u64;
            for w in 0..=SLOTS {
                let card = self.ov.cards[w];
                match self.ov.rects.iter().find(|(x, _)| *x == w).map(|(_, r)| *r) {
                    Some(r) => {
                        let border = if w == NEW { STROKE } else { mix(self.colors[w], BG, 0.75) };
                        DwmSetWindowAttribute(card, DWMWA_BORDER_COLOR as _, &border as *const u32 as *const _, 4);
                        SetWindowPos(card, HWND_TOPMOST, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE);
                        // Las que aparecen ahora suben un poco con un fundido, una detrás de otra.
                        let appearing = IsWindowVisible(card) == 0 || self.anim.hiding(card);
                        if appearing {
                            self.animate(card, 0, 255, (r.left, r.top), (0, s(18.0)), 230, 40 + order * 28, crate::anim::End::Show);
                            order += 1;
                        }
                        SetWindowPos(card, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW | SWP_NOACTIVATE);
                        InvalidateRect(card, std::ptr::null(), 0);
                    }
                    None => {
                        ShowWindow(card, SW_HIDE);
                    }
                }
            }
        }
        self.update_overview_thumbs();
    }

    pub fn close_overview(&mut self) {
        if !self.ov.open {
            return;
        }
        self.ov.open = false;
        self.ov.drag = None;
        self.ov.ext = None;
        self.ov.drop_target = None;
        self.update_overview_thumbs();
        unsafe {
            KillTimer(self.ov.backdrop, TIMER_REFRESH);
            if !GetCapture().is_null() && self.ov.cards.contains(&GetCapture()) {
                ReleaseCapture();
            }
            // Se van con un fundido rápido.
            let s = (8.0 * self.scale) as i32;
            for c in self.ov.cards {
                if IsWindowVisible(c) != 0 {
                    let mut r: RECT = std::mem::zeroed();
                    GetWindowRect(c, &mut r);
                    self.animate(c, 255, 0, (r.left, r.top), (0, s), 120, 0, crate::anim::End::Hide);
                }
            }
            let mut r: RECT = std::mem::zeroed();
            GetWindowRect(self.ov.backdrop, &mut r);
            self.animate(self.ov.backdrop, BACKDROP_ALPHA, 0, (r.left, r.top), (0, 0), 150, 0, crate::anim::End::Hide);
        }
    }

    pub fn toggle_overview(&mut self) {
        if self.ov.open {
            self.close_overview()
        } else {
            self.open_overview()
        }
    }

    pub fn redraw_overview(&self) {
        if !self.ov.open {
            return;
        }
        for (w, _) in &self.ov.rects {
            unsafe { InvalidateRect(self.ov.cards[*w], std::ptr::null(), 0) };
        }
        self.update_overview_thumbs();
    }

    /// Miniaturas en vivo de las ventanas visibles; el resto se pinta con su última foto o su icono.
    fn update_overview_thumbs(&self) {
        let mut thumbs = self.ov.thumbs.borrow_mut();
        let mut wanted: Vec<((usize, isize), RECT)> = Vec::new();
        if self.ov.open {
            for (w, r) in self.ov.rects.iter().filter(|(w, _)| *w != NEW && !self.anim.running(self.ov.cards[*w])) {
                let l = card_layout(self, *w, r.right - r.left, r.bottom - r.top);
                for (i, k) in self.windows_in(*w).into_iter().enumerate() {
                    let Some(h) = self.tile_live_window(k) else { continue };
                    if k < 0 && self.tab_state(k) != Some(TabState::Selected) {
                        continue;
                    }
                    let hw = h as HWND;
                    let live = unsafe { IsIconic(hw) == 0 && IsWindowVisible(hw) != 0 && !crate::winutil::is_cloaked(hw) };
                    if live && self.ov.drag.as_ref().is_none_or(|d| !d.started || d.key != k) {
                        if let Some(cell) = l.cells.get(i) {
                            wanted.push(((*w, k), l.preview(cell, |v| sc(self, v))));
                        }
                    }
                }
            }
        }
        thumbs.retain(|key, id| {
            let keep = wanted.iter().any(|(w, _)| w == key);
            if !keep {
                unsafe { DwmUnregisterThumbnail(*id) };
            }
            keep
        });
        for ((w, k), area) in wanted {
            unsafe {
                let id = match thumbs.get(&(w, k)) {
                    Some(id) => *id,
                    None => {
                        let mut id = 0isize;
                        if DwmRegisterThumbnail(self.ov.cards[w], self.tile_window(k) as HWND, &mut id) != 0 {
                            continue;
                        }
                        thumbs.insert((w, k), id);
                        id
                    }
                };
                let mut size = SIZE { cx: 0, cy: 0 };
                DwmQueryThumbnailSourceSize(id, &mut size);
                let props = DWM_THUMBNAIL_PROPERTIES {
                    dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY | DWM_TNP_SOURCECLIENTAREAONLY,
                    rcDestination: fit(size.cx, size.cy, &area),
                    rcSource: std::mem::zeroed(),
                    opacity: 255,
                    fVisible: 1,
                    fSourceClientAreaOnly: 0,
                };
                DwmUpdateThumbnailProperties(id, &props);
            }
        }
    }

    /// Una ventana ajena empieza a moverse con el panel cerrado: se vigila si llega a la píldora.
    pub fn watch_window_drag(&mut self, h: isize) {
        self.ov.candidate = Some(h);
    }

    /// Mientras se arrastra una ventana ajena: abrir la vista al llegar a la píldora y marcar la tarjeta de debajo.
    pub fn on_window_drag_tick(&mut self) {
        let mut p = POINT { x: 0, y: 0 };
        unsafe { GetCursorPos(&mut p) };
        if let Some(h) = self.ov.candidate {
            if !self.ov.open {
                let mut r: RECT = unsafe { std::mem::zeroed() };
                unsafe { GetWindowRect(self.overlay, &mut r) };
                let m = sc(self, 10.0);
                let over = unsafe { IsWindowVisible(self.overlay) != 0 }
                    && p.x >= r.left - m
                    && p.x < r.right + m
                    && p.y >= r.top - m
                    && p.y < r.bottom + m;
                if over {
                    self.ov.candidate = None;
                    self.show_overview(false);
                    self.ov.ext = Some(h);
                    self.redraw_overview();
                }
                return;
            }
        }
        if self.ov.ext.is_some() {
            let target = self.ov.space_at(p);
            if target != self.ov.drop_target {
                self.ov.drop_target = target;
                self.redraw_overview();
            }
        }
    }

    /// Se soltó la ventana ajena: entra en el espacio de la tarjeta de debajo (o en uno nuevo); fuera, se cierra.
    pub fn on_window_drop(&mut self) {
        // Pestaña arrancada soltada en una tarjeta: el gancho la devolvió a su ventana y WM_TAB_DROP la mete.
        if self.tab_source.is_some() {
            if !crate::TORN_TAB_DRAG.load(std::sync::atomic::Ordering::Relaxed) {
                return;
            }
            self.tab_source = None;
            crate::TORN_TAB_DRAG.store(false, std::sync::atomic::Ordering::Relaxed);
        }
        self.end_drag_hook();
        self.ov.candidate = None;
        let Some(h) = self.ov.ext.take() else { return };
        match self.ov.drop_target.take() {
            Some(NEW) => self.overview_new_space(Some((h, None))),
            Some(t) => {
                self.add_window(h, t);
                self.prune();
                self.layout_overview();
            }
            None => {
                self.close_overview();
                return;
            }
        }
        // La vista sigue abierta con el resultado; ahora sí toma el foco (Esc, números…).
        unsafe {
            SetForegroundWindow(self.ov.backdrop);
            SetFocus(self.ov.backdrop);
        }
        self.redraw_overview();
    }

    /// Ir a un espacio, y si se eligió una ventana concreta, a esa.
    fn overview_go(&mut self, w: usize, k: Option<isize>) {
        self.close_overview();
        if let Some(k) = k {
            self.last_active[w] = k;
        }
        self.switch_to(w);
        if let Some(k) = k {
            if self.tab_state(k) == Some(TabState::Closed) {
                self.reopen_tab(k);
            }
        }
    }

    /// Abre un espacio nuevo desde la vista general: con `k`, mete ahí esa tesela y sigue en la vista; sin ella,
    /// abre el panel del espacio para ponerle nombre.
    /// `from`: el espacio del que se arrastró la tesela (sale de él), o nada si viene de fuera.
    fn overview_new_space(&mut self, k: Option<(isize, Option<usize>)>) {
        let Some(w) = self.open_workspace() else { return };
        match k {
            Some((k, from)) => {
                match from {
                    Some(f) => self.move_between(k, f, w),
                    None => self.add_window(k, w),
                }
                self.prune();
                self.layout_overview();
            }
            None => {
                self.close_overview();
                self.open_panel();
                self.set_view(w);
                self.pnl.rename = Some(String::new());
                self.start_editing("", "Nombre del espacio");
            }
        }
    }

    fn overview_hit(&self, w: usize, x: i32, y: i32) -> Hit {
        if w == NEW {
            return Hit::Card;
        }
        let Some((_, r)) = self.ov.rects.iter().find(|(s, _)| *s == w) else { return Hit::Card };
        let l = card_layout(self, w, r.right - r.left, r.bottom - r.top);
        let inside = |r: &RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
        if inside(&l.manage) {
            return Hit::Manage;
        }
        l.cells.iter().position(inside).map_or(Hit::Card, Hit::Item)
    }
}

unsafe fn card_input(a: &mut App, w: usize, msg: u32, lp: LPARAM) {
    if !a.ov.open {
        return;
    }
    let (x, y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
    let card = a.ov.cards[w];
    match msg {
        WM_MOUSEMOVE => {
            if !a.ov.tracking[w] {
                let mut tme = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: card, dwHoverTime: 0 };
                a.ov.tracking[w] = TrackMouseEvent(&mut tme) != 0;
            }
            if let Some(d) = a.ov.drag.as_mut() {
                let mut p = POINT { x: 0, y: 0 };
                GetCursorPos(&mut p);
                if !d.started && (p.x - d.from.x).abs() + (p.y - d.from.y).abs() > 6 {
                    d.started = true;
                    SetCursor(LoadCursorW(null_mut(), IDC_SIZEALL));
                }
                if d.started {
                    let space = d.space;
                    let target = a.ov.space_at(p).filter(|t| *t != space);
                    if target != a.ov.drop_target {
                        a.ov.drop_target = target;
                    }
                    a.redraw_overview();
                }
                return;
            }
            let hit = Some((w, a.overview_hit(w, x, y)));
            if hit != a.ov.hover {
                a.ov.hover = hit;
                a.redraw_overview();
            }
        }
        WM_MOUSELEAVE => {
            a.ov.tracking[w] = false;
            if a.ov.hover.is_some_and(|(s, _)| s == w) && a.ov.drag.is_none() {
                a.ov.hover = None;
                InvalidateRect(card, std::ptr::null(), 0);
            }
        }
        WM_LBUTTONDOWN => {
            if let Hit::Item(i) = a.overview_hit(w, x, y) {
                if let Some(k) = a.windows_in(w).get(i).copied() {
                    let mut p = POINT { x: 0, y: 0 };
                    GetCursorPos(&mut p);
                    a.ov.drag = Some(Drag { space: w, key: k, from: p, started: false });
                    SetCapture(card);
                }
            }
        }
        WM_LBUTTONUP => {
            if let Some(d) = a.ov.drag.take() {
                ReleaseCapture();
                let target = a.ov.drop_target.take();
                if d.started {
                    match target {
                        Some(NEW) => a.overview_new_space(Some((d.key, Some(d.space)))),
                        Some(t) => {
                            a.move_between(d.key, d.space, t);
                            a.prune();
                            a.layout_overview();
                        }
                        None => {}
                    }
                    a.ov.hover = None;
                    a.redraw_overview();
                } else {
                    a.overview_go(d.space, Some(d.key));
                }
                return;
            }
            match a.overview_hit(w, x, y) {
                Hit::Manage => {
                    a.close_overview();
                    a.open_panel();
                    a.set_view(w);
                }
                Hit::Card if w == NEW => a.overview_new_space(None),
                Hit::Card => a.overview_go(w, None),
                Hit::Item(_) => {}
            }
        }
        _ => {}
    }
}

unsafe extern "system" fn card_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let w = (GetWindowLongPtrW(h, GWLP_USERDATA) - 1) as usize;
    match msg {
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(h, &mut ps);
            let done = try_with(|a| if w == NEW { paint_new_card(a, hdc) } else { paint_card(a, w, hdc) });
            EndPaint(h, &ps);
            if done.is_none() {
                InvalidateRect(h, std::ptr::null(), 0);
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_MOUSEMOVE | WM_MOUSELEAVE | WM_LBUTTONDOWN | WM_LBUTTONUP if w <= SLOTS => {
            if !defer_if_busy(h, msg, wp, lp) {
                try_with(|a| card_input(a, w, msg, lp));
            }
            0
        }
        WM_SETCURSOR => {
            let dragging = try_with(|a| a.ov.drag.as_ref().is_some_and(|d| d.started)).unwrap_or(false);
            SetCursor(LoadCursorW(null_mut(), if dragging { IDC_SIZEALL } else { IDC_HAND }));
            1
        }
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}

unsafe extern "system" fn backdrop_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(h, &mut ps);
            let mut r: RECT = std::mem::zeroed();
            GetClientRect(h, &mut r);
            crate::ui::fill(hdc, &r, 0x000000);
            EndPaint(h, &ps);
            0
        }
        WM_ERASEBKGND => 1,
        WM_LBUTTONUP | WM_RBUTTONUP => {
            if !defer_if_busy(h, msg, wp, lp) {
                try_with(|a| a.close_overview());
            }
            0
        }
        WM_KEYDOWN => {
            if !defer_if_busy(h, msg, wp, lp) {
                try_with(|a| {
                    let vk = wp as u16;
                    if vk == VK_ESCAPE {
                        a.close_overview();
                    } else if (0x31..=0x39).contains(&vk) || (VK_NUMPAD1..=VK_NUMPAD9).contains(&vk) {
                        let n = if vk >= VK_NUMPAD1 { vk - VK_NUMPAD1 } else { vk - 0x31 } as usize;
                        if a.cfg.espacios[n].activo {
                            a.overview_go(n, None);
                        }
                    }
                });
            }
            0
        }
        WM_ACTIVATE => {
            // Otra ventana toma el foco (Alt+Tab, clic en la barra de tareas…): se cierra la vista.
            if (wp & 0xFFFF) as u32 == WA_INACTIVE && !defer_if_busy(h, msg, wp, lp) {
                try_with(|a| {
                    if !a.ov.cards.contains(&(lp as HWND)) {
                        a.close_overview();
                    }
                });
            }
            0
        }
        WM_TIMER if wp == TIMER_REFRESH => {
            if !defer_if_busy(h, msg, wp, lp) {
                try_with(|a| {
                    if a.ov.drag.is_none() {
                        a.prune();
                        a.refresh_all_tabs();
                        // Espacios que se abren, se cierran o se quedan vacíos cambian la disposición.
                        a.layout_overview();
                        a.redraw_overview();
                    }
                });
            }
            0
        }
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}

/// Lienzo de una tarjeta: DIB de 32 bpp del tamaño de la ventana; `f` pinta y después se vuelca.
unsafe fn with_canvas(hdc: HDC, cw: i32, ch: i32, bg: u32, f: impl FnOnce(&mut Canvas, HDC)) {
    let mem = CreateCompatibleDC(hdc);
    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = cw;
    bmi.bmiHeader.biHeight = -ch;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    let mut bits: *mut c_void = null_mut();
    let dib = CreateDIBSection(mem, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if dib.is_null() || bits.is_null() {
        DeleteDC(mem);
        return;
    }
    let old = SelectObject(mem, dib as HGDIOBJ);
    SetBkMode(mem, TRANSPARENT as _);
    crate::ui::fill(mem, &rect(0, 0, cw, ch), bg);
    let mut cv = Canvas::new(mem, std::slice::from_raw_parts_mut(bits as *mut u32, (cw * ch) as usize), cw, ch);
    f(&mut cv, mem);
    GdiFlush();
    BitBlt(hdc, 0, 0, cw, ch, mem, 0, 0, SRCCOPY);
    SelectObject(mem, old);
    DeleteObject(dib as HGDIOBJ);
    DeleteDC(mem);
}

/// Tarjeta «+ Nuevo espacio».
unsafe fn paint_new_card(app: &App, hdc: HDC) {
    let Some((_, sr)) = app.ov.rects.iter().find(|(s, _)| *s == NEW).copied() else { return };
    let (cw, ch) = (sr.right - sr.left, sr.bottom - sr.top);
    let dragging = app.ov.dragging();
    let target = app.ov.drop_target == Some(NEW);
    let hov = app.ov.hover.is_some_and(|(w, _)| w == NEW);
    let bg = if target { 0x2E2E2E } else if hov { 0x262626 } else { BG };
    with_canvas(hdc, cw, ch, bg, |cv, dc| {
        let s = |v: f32| sc(app, v);
        let all = rect(0, 0, cw, ch);
        let lit = hov || target;
        // Círculo con el «+» y el texto debajo.
        let (cx, cy) = (cw / 2, ch / 2 - s(14.0));
        let circle = rect(cx - s(18.0), cy - s(18.0), cx + s(18.0), cy + s(18.0));
        cv.round(circle, s(18.0) as f32, if lit { 0x3A3A3A } else { SURFACE }, &all);
        text(dc, glyph::ADD, &circle, if lit { TEXT } else { DIM }, app.fonts.icons, DT_CENTER);
        let t = rect(0, cy + s(24.0), cw, cy + s(46.0));
        text(dc, "Nuevo espacio", &t, if lit { TEXT } else { DIM }, app.fonts.bold, DT_CENTER);
        let hint = if dragging { "Suelta aquí para crearlo con esta ventana" } else { "o arrastra aquí una ventana" };
        text(dc, hint, &rect(0, t.bottom, cw, t.bottom + s(18.0)), FAINT, app.fonts.small, DT_CENTER);
    });
}

unsafe fn paint_card(app: &App, w: usize, hdc: HDC) {
    let Some((_, sr)) = app.ov.rects.iter().find(|(s, _)| *s == w).copied() else { return };
    let (cw, ch) = (sr.right - sr.left, sr.bottom - sr.top);
    let c = app.colors[w];
    let target = app.ov.drop_target == Some(w);
    let bg = if target { mix(c, BG, 0.14) } else { BG };
    with_canvas(hdc, cw, ch, bg, |cv, mem| {
        let all = rect(0, 0, cw, ch);
        let s = |v: f32| sc(app, v);
        let l = card_layout(app, w, cw, ch);
        let hovered = app.ov.hover.map(|(x, h)| (x == w, h));
        let card_hover = hovered.is_some_and(|(x, _)| x);
        let current = w == app.current;
        if target {
            cv.ring(rect(s(2.0), s(2.0), cw - s(2.0), ch - s(2.0)), s(8.0) as f32, c, bg, s(2.0).max(1), &all);
        }

        // Cabecera: número en su círculo, nombre, cuántas ventanas y si es el actual.
        let badge = rect(s(14.0), s(16.0), s(38.0), s(40.0));
        cv.round(badge, s(12.0) as f32, c, &all);
        text(mem, &(w + 1).to_string(), &badge, text_on(c), app.fonts.bold, DT_CENTER);
        let n = app.windows_in(w).len();
        let count = match n {
            0 => "vacío".to_string(),
            1 => "1 ventana".to_string(),
            n => format!("{n} ventanas"),
        };
        let right = if card_hover { l.manage.left - s(8.0) } else { cw - s(14.0) };
        let name = &app.cfg.espacios[w].nombre;
        text(mem, name, &rect(s(48.0), s(10.0), right, s(30.0)), TEXT, app.fonts.subtitle, DT_LEFT | DT_END_ELLIPSIS);
        let sub = rect(s(48.0), s(29.0), right, s(46.0));
        if current {
            // «Actual» como etiqueta del color del espacio.
            let tw = crate::ui::text_width(app.fonts.small, "Actual") + s(14.0);
            let tag = rect(sub.left, sub.top + s(1.0), sub.left + tw, sub.bottom - s(1.0));
            cv.round(tag, s(4.0) as f32, mix(c, BG, 0.30), &all);
            text(mem, "Actual", &tag, TEXT, app.fonts.small, DT_CENTER);
            text(mem, &count, &rect(tag.right + s(8.0), sub.top, sub.right, sub.bottom), DIM, app.fonts.small, DT_LEFT | DT_END_ELLIPSIS);
        } else {
            text(mem, &count, &sub, DIM, app.fonts.small, DT_LEFT | DT_END_ELLIPSIS);
        }
        if card_hover {
            let on = hovered == Some((true, Hit::Manage));
            cv.round(l.manage, s(6.0) as f32, if on { 0x3A3A3A } else { SURFACE }, &all);
            text(mem, "Gestionar", &l.manage, TEXT, app.fonts.normal, DT_CENTER);
        }

        let wins = app.windows_in(w);
        if wins.is_empty() {
            let dragging = app.ov.dragging();
            let b = l.body;
            let (cx, cy) = ((b.left + b.right) / 2, (b.top + b.bottom) / 2 - s(10.0));
            text(mem, glyph::WINDOWS, &rect(cx - s(20.0), cy - s(20.0), cx + s(20.0), cy + s(8.0)), FAINT, app.fonts.icons, DT_CENTER);
            let msg = if dragging { "Suelta aquí para moverla a este espacio" } else { "Sin ventanas" };
            text(mem, msg, &rect(b.left, cy + s(10.0), b.right, cy + s(30.0)), DIM, app.fonts.small, DT_CENTER);
        }
        for (i, &k) in wins.iter().enumerate() {
            let Some(cell) = l.cells.get(i).copied() else { continue };
            let state = app.tab_state(k);
            let closed = state == Some(TabState::Closed);
            let lifted = app.ov.drag.as_ref().is_some_and(|d| d.started && d.key == k);
            let hov = hovered == Some((true, Hit::Item(i))) && !lifted;
            let cbg = if lifted { mix(c, ITEM, 0.25) } else if hov { ITEM_HOVER } else { ITEM };
            let radius = s(8.0) as f32;
            cv.round(cell, radius, cbg, &all);
            if app.last_active[w] == k {
                cv.ring(cell, radius, mix(c, cbg, 0.85), cbg, s(2.0).max(1), &all);
            }
            let pr = l.preview(&cell, s);
            cv.round(pr, s(5.0) as f32, 0x181818, &all);

            // Pie: icono y título.
            let info = app.tile_info(k);
            let cap = rect(cell.left + s(10.0), cell.bottom - l.caption, cell.right - s(10.0), cell.bottom);
            let isz = s(16.0);
            if let Some(info) = info {
                let cy = (cap.top + cap.bottom) / 2;
                DrawIconEx(mem, cap.left, cy - isz / 2, app.tile_icon(k, info.icon, isz), isz, isz, 0, null_mut(), DI_NORMAL);
            }
            let title = app.alias.get(&k).cloned().unwrap_or_else(|| app.tile_title(k));
            let font = if closed { app.fonts.strike } else { app.fonts.small };
            text(mem, &title, &rect(cap.left + isz + s(8.0), cap.top, cap.right, cap.bottom), if closed { DIM } else { TEXT }, font, DT_LEFT | DT_END_ELLIPSIS);

            if app.ov.has_thumb(w, k) || lifted {
                continue;
            }
            // Sin miniatura en vivo: foto de antes de minimizarla o, si no hay (o es otra pestaña), su icono.
            let snap = if state.is_none() || state == Some(TabState::Selected) { app.snaps.get(&app.tile_window(k)) } else { None };
            if let Some(snap) = snap {
                let f = fit(snap.w, snap.h, &pr);
                let src = CreateCompatibleDC(mem);
                let o = SelectObject(src, snap.bmp as HGDIOBJ);
                SetStretchBltMode(mem, HALFTONE);
                SetBrushOrgEx(mem, 0, 0, null_mut());
                StretchBlt(mem, f.left, f.top, f.right - f.left, f.bottom - f.top, src, 0, 0, snap.w, snap.h, SRCCOPY);
                SelectObject(src, o);
                DeleteDC(src);
            } else if let Some(info) = info {
                let sz = s(32.0).min((pr.bottom - pr.top) * 2 / 3);
                let (cx, cy) = ((pr.left + pr.right) / 2, (pr.top + pr.bottom) / 2);
                DrawIconEx(mem, cx - sz / 2, cy - sz / 2, app.tile_icon(k, info.icon, sz), sz, sz, 0, null_mut(), DI_NORMAL);
                if closed {
                    let tr = rect(pr.left, cy + sz / 2 + s(4.0), pr.right, cy + sz / 2 + s(22.0));
                    text(mem, "cerrada", &tr, DIM, app.fonts.small, DT_CENTER);
                }
            }
        }
    });
}
