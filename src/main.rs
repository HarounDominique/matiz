#![windows_subsystem = "windows"]
//! Gestor de ventanas por espacios de trabajo con color.
//!
//! Un solo hilo con bucle de mensajes Win32. El estado vive en `APP`; los procedimientos de ventana
//! lo toman con `try_borrow_mut` y, si está ocupado (reentrada), reenvían el mensaje a la cola.

mod anim;
mod config;
mod favicon;
mod overview;
mod split;
mod panel;
mod tabs;
mod tiling;
mod tray;
mod ui;
mod winutil;

use config::{Config, Saved, SavedTab, SavedWindow, SLOTS};
use tabs::{TabState, Tracked};
use panel::{Hit, Mode, Panel, TileDrag};
use ui::rect;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::{CreateMutexW, GetCurrentProcessId};
use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows_sys::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use winutil::{app_info, app_windows, assignable, log, paint_window, pid_of, root, unpaint_window, wide, AppInfo};

pub const WM_TRAY: u32 = WM_APP + 1;
const WM_SHOW_PANEL: u32 = WM_APP + 2;
const WM_FOREGROUND: u32 = WM_APP + 3;
const WM_MOVESIZE: u32 = WM_APP + 4;
/// Clic del ratón con el panel abierto: wParam 1 = botón pulsado fuera del panel y la píldora, 0 = botón soltado.
const WM_OUTSIDE: u32 = WM_APP + 5;
/// Tecla especial en el cuadro de texto: wParam 1 = Intro, 2 = Esc, 3 = perdió el foco.
const WM_EDIT: u32 = WM_APP + 6;
/// Se soltó sobre el panel una pestaña de navegador arrancada (ya devuelta a su ventana con Esc).
const WM_TAB_DROP: u32 = WM_APP + 7;
const EDIT_ENTER: usize = 1;
const EDIT_ESCAPE: usize = 2;
const EDIT_BLUR: usize = 3;
// Mensajes del control EDIT (en windows-sys están bajo Win32_UI_Controls, que no hace falta por lo demás).
const EM_SETCUEBANNER: u32 = 0x1501;
const EM_GETSEL: u32 = 0x00B0;
const EM_SETSEL: u32 = 0x00B1;
const EM_REPLACESEL: u32 = 0x00C2;
const EM_LIMITTEXT: u32 = 0x00C5;

/// No viene en windows-sys con las features usadas.
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_MOUSEHOVER: u32 = 0x02A1;

const TIMER_TOAST: usize = 2;
const TIMER_PANEL: usize = 3;
const TIMER_DRAG: usize = 4;
/// Poco después de soltar una pestaña arrancada: ya ha vuelto a su ventana y se puede leer.
const TIMER_TAB_DROP: usize = 5;
/// Poco después de cambiar la ventana activa: la píldora vuelve a ponerse por delante (también de la barra de tareas).
const TIMER_RAISE: usize = 6;
/// Revisa las ventanas recién aparecidas por si se han abierto fuera de la pantalla.
const TIMER_NEW_WINDOWS: usize = 7;
/// Panel abierto al pasar el cursor: vigila si el cursor se va para ocultarlo.
const TIMER_HOVER: usize = 8;
/// Fotogramas de las animaciones.
const TIMER_ANIM: usize = 9;
/// Cursor quieto sobre la ficha de otro espacio en el panel: se pasa a verlo.
const TIMER_TAB_HOVER: usize = 10;
/// Espera de las ventanas propias de las pestañas separadas.
const TIMER_SPLIT: usize = 11;
/// Ha aparecido una ventana nueva (wParam = ventana).
const WM_NEW_WINDOW: u32 = WM_APP + 8;

const HK_SWITCH: i32 = 1; // 1..=9
const HK_MOVE: i32 = 11; // 11..=19
const HK_UNASSIGN: i32 = 20;
const HK_PANEL: i32 = 21;

const CMD_SWITCH: usize = 100;
const CMD_MOVE: usize = 200;
const CMD_PANEL: usize = 300;
const CMD_EDIT: usize = 301;
const CMD_RELOAD: usize = 302;
const CMD_AUTOSTART: usize = 303;
const CMD_EXIT: usize = 304;

const MAIN_CLASS: &str = "GestorVentanas.Main";

static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
static OVERLAY_HWND: AtomicIsize = AtomicIsize::new(0);
static PANEL_HWND: AtomicIsize = AtomicIsize::new(0);
static EDIT_BRUSH: AtomicIsize = AtomicIsize::new(0);
/// Se está arrastrando una pestaña arrancada de un navegador con el panel abierto.
static TORN_TAB_DRAG: AtomicBool = AtomicBool::new(false);
static EDIT_ORIG_PROC: AtomicIsize = AtomicIsize::new(0);

/// Arrastre manual de la píldora: cursor y posición de la ventana al pulsar.
/// Pestaña de navegador guardada en un espacio. Su clave en `assign` es negativa (las ventanas, positiva).
pub struct TabTile {
    /// Ventana del navegador que la contiene; 0 si esa ventana ya no existe.
    pub window: isize,
    pub t: Tracked,
    /// Dirección de la página, para reabrirla.
    pub url: Option<String>,
    /// Icono que enseña el navegador para esta pestaña.
    pub favicon: Option<favicon::Favicon>,
}

struct PillDrag {
    cursor: POINT,
    origin: POINT,
    moved: bool,
}

pub struct App {
    pub cfg: Config,
    pub colors: [u32; SLOTS],
    /// Tesela → espacio, en orden de asignación. Clave positiva: ventana; negativa: pestaña (`tab_tiles`).
    pub assign: Vec<(isize, usize)>,
    pub tab_tiles: HashMap<isize, TabTile>,
    next_tab_key: isize,
    /// Número de pestañas de cada ventana la última vez que se leyó.
    tab_counts: HashMap<isize, usize>,
    tabs: Option<tabs::Tabs>,
    /// Pestaña reabierta en una ventana nueva: se ata a la primera ventana de navegador que tome el foco.
    rebind: Option<(isize, u64)>,
    /// Pestaña arrancada que se soltó en el panel: (ventana de origen, espacio).
    tab_drop: Option<(isize, usize)>,
    /// Título de la pestaña arrancada (leído al empezar el arrastre) e intentos de encontrarla ya de vuelta.
    torn_title: Option<String>,
    /// Pestañas sacadas a ventanas propias mientras se está en su espacio.
    splits: split::Splits,
    tab_drop_tries: u8,
    /// Última vez que se recortaron iconos de cada navegador (para no fotografiarlo a cada momento).
    favicon_at: HashMap<isize, u64>,
    /// Ventanas recién aparecidas que se vigilan un momento: (ventana, hasta cuándo, veces recolocada).
    new_windows: Vec<(isize, u64, u8)>,
    pub last_active: [isize; SLOTS],
    /// Última ventana ajena con el foco (la que se mueve con Mayús+número en el panel o desde el menú).
    pub last_foreign: isize,
    pub current: usize,
    pub main: HWND,
    pub overlay: HWND,
    pub toast: HWND,
    pub panel: HWND,
    /// Cuadro de texto nativo que se coloca sobre lo que se está escribiendo (nombres y filtro).
    pub edit: HWND,
    pub pnl: Panel,
    /// Icono y nombre de aplicación por ventana.
    pub info: HashMap<isize, AppInfo>,
    /// Títulos propios puestos por el usuario (solo para ventanas de algún espacio).
    pub alias: HashMap<isize, String>,
    pub scale: f32,
    pub fonts: ui::Fonts,
    pub toast_text: String,
    pub toast_color: u32,
    pub tray_icon: HICON,
    /// Posición del indicador elegida por el usuario al arrastrarlo.
    pub overlay_pos: Option<(i32, i32)>,
    pill_drag: Option<PillDrag>,
    /// Se está vigilando si el cursor se queda quieto sobre la píldora.
    pill_tracking: bool,
    /// Tras cerrar el panel con el cursor encima de la píldora, no se vuelve a abrir solo hasta que el cursor salga.
    pill_hover_armed: bool,
    /// El panel lo abrió el cursor al pasar: el clic que venía detrás no lo cierra.
    pill_opened_by_hover: bool,
    /// Panel abierto como vista previa (por el cursor, sin clic): se oculta al quitar el cursor.
    hover_preview: bool,
    /// Desde cuándo está el cursor fuera de la píldora y del panel (0 = dentro).
    hover_left_at: u64,
    /// Gancho de ratón activo mientras el panel está abierto (para cerrarlo al pinchar fuera).
    mouse_hook: HHOOK,
    /// El gancho se puso solo para un arrastre de pestaña hacia la vista general (se quita al soltar).
    drag_hook: bool,
    /// Se pulsó fuera del panel y aún no se ha soltado ni empezado a arrastrar una ventana.
    outside_pending: bool,
    /// Últimas ventanas ajenas con el foco, la más reciente al final.
    fg_history: Vec<isize>,
    /// Ventanas que existían al abrir el panel: una pestaña arrancada después no está aquí.
    known_windows: Vec<isize>,
    /// Ventana del navegador de la que salió la pestaña que se está arrastrando.
    pub tab_source: Option<isize>,
    /// Última foto de cada ventana, para enseñarla minimizada en la vista de pantalla completa.
    pub snaps: HashMap<isize, winutil::Snap>,
    /// Miniaturas en vivo (DWM) registradas en el panel: ventana → id.
    thumbs: RefCell<HashMap<isize, isize>>,
    /// Animaciones de aparición y cierre en curso.
    pub anim: anim::Animator,
    /// El panel compacto está encima de la píldora: al cambiar de alto crece hacia arriba.
    panel_above: bool,
    /// Posición de la vista compacta para volver a ella al salir de pantalla completa.
    compact_rect: Option<RECT>,
    /// Vista general con una tarjeta flotante por espacio (clic en la píldora).
    pub ov: overview::Overview,
    /// Cuándo se cerró el panel por un clic fuera (para que el clic en la bandeja no lo reabra).
    closed_at: u64,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Ejecuta `f` con el estado si está libre; `None` si hay reentrada.
fn try_with<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

fn busy() -> bool {
    APP.with(|a| a.try_borrow_mut().is_err())
}

impl App {
    fn prune(&mut self) {
        self.rebind_orphan_tabs();
        let tab_tiles = &self.tab_tiles;
        self.assign.retain(|(h, _)| if *h > 0 { unsafe { IsWindow(*h as HWND) != 0 } } else { tab_tiles.contains_key(h) });
        let assigned: Vec<isize> = self.assign.iter().map(|(h, _)| *h).collect();
        // Las pestañas propuestas en «Añadir» viven mientras se está eligiendo.
        let candidates: Vec<isize> = match &self.pnl.mode {
            Mode::Add { items, .. } => items.iter().copied().filter(|k| *k < 0).collect(),
            Mode::Tiles => Vec::new(),
        };
        self.tab_tiles.retain(|k, _| assigned.contains(k) || candidates.contains(k));
        for t in self.tab_tiles.values_mut() {
            if t.window != 0 && unsafe { IsWindow(t.window as HWND) == 0 } {
                t.window = 0;
                t.t.state = TabState::Closed;
            }
        }
        self.tab_counts.retain(|h, _| unsafe { IsWindow(*h as HWND) != 0 });
        self.alias.retain(|h, _| assigned.contains(h));
        let windows: Vec<isize> = assigned.iter().map(|k| self.tile_window(*k)).collect();
        self.snaps.retain(|h, _| windows.contains(h));
        let dead: Vec<isize> = self.info.keys().copied().filter(|h| unsafe { IsWindow(*h as HWND) == 0 }).collect();
        for h in dead {
            if let Some(i) = self.info.remove(&h) {
                if i.owned {
                    unsafe { DestroyIcon(i.icon) };
                }
            }
        }
    }

    /// Quita el gancho de ratón puesto solo para un arrastre de pestaña (si el panel no lo necesita).
    fn end_drag_hook(&mut self) {
        if self.drag_hook {
            self.drag_hook = false;
            if !self.panel_open() && !self.mouse_hook.is_null() {
                unsafe { UnhookWindowsHookEx(self.mouse_hook) };
                self.mouse_hook = null_mut();
            }
        }
    }

    /// Pestañas cuya ventana ha desaparecido: si la misma pestaña está ahora en otra ventana del navegador (se
    /// devolvió a su grupo o se juntaron ventanas), pasa a ser de esa ventana en vez de quedar cerrada.
    fn rebind_orphan_tabs(&mut self) {
        let orphans: Vec<isize> = self
            .tab_tiles
            .iter()
            .filter(|(_, t)| t.window != 0 && unsafe { IsWindow(t.window as HWND) == 0 })
            .map(|(k, _)| *k)
            .collect();
        if orphans.is_empty() {
            return;
        }
        let browsers: Vec<isize> = unsafe { app_windows() }.into_iter().filter(|h| tabs::is_browser_class(&unsafe { winutil::class_name(*h as HWND) })).collect();
        let mut lists: Vec<(isize, Vec<tabs::TabInfo>)> = Vec::new();
        for h in browsers {
            if let Some(list) = self.tabs.as_ref().and_then(|t| t.list(h)) {
                lists.push((h, list));
            }
        }
        let mut touched = Vec::new();
        for k in orphans {
            let Some(t) = self.tab_tiles.get_mut(&k) else { continue };
            let found = lists.iter().find_map(|(h, list)| find_torn(list, &t.t.title).map(|p| (*h, p, list[p].selected, list[p].name.clone())));
            if let Some((h, pos, selected, name)) = found {
                t.window = h;
                t.t.title = name;
                t.t.pos = pos;
                t.t.state = if selected { TabState::Selected } else { TabState::Background };
                touched.push(h);
            }
        }
        if touched.is_empty() {
            return;
        }
        for h in touched {
            self.refresh_tabs(h);
        }
        self.save();
    }

    /// Espacio de una tesela; si está en varios, el actual si es uno de ellos.
    pub fn ws_of(&self, h: isize) -> Option<usize> {
        if self.in_space(h, self.current) {
            return Some(self.current);
        }
        self.assign.iter().find(|(x, _)| *x == h).map(|(_, w)| *w)
    }

    pub fn in_space(&self, h: isize, w: usize) -> bool {
        self.assign.iter().any(|(x, y)| *x == h && *y == w)
    }

    /// Teselas de un espacio (ventanas y pestañas), en orden de asignación.
    pub fn windows_in(&self, w: usize) -> Vec<isize> {
        self.assign
            .iter()
            .filter(|(h, x)| *x == w && (*h < 0 || unsafe { IsWindow(*h as HWND) != 0 }))
            .map(|(h, _)| *h)
            .collect()
    }

    /// Ventana de una tesela: la propia ventana, o la del navegador que tiene la pestaña (0 si ya no existe).
    pub fn tile_window(&self, k: isize) -> isize {
        if k > 0 {
            k
        } else {
            self.tab_tiles.get(&k).map_or(0, |t| t.window)
        }
    }

    pub fn tab_state(&self, k: isize) -> Option<TabState> {
        self.tab_tiles.get(&k).map(|t| t.t.state)
    }

    /// Ventana a la que lleva la tesela, si existe y (para una pestaña) la pestaña no está cerrada.
    fn tile_live_window(&self, k: isize) -> Option<isize> {
        let h = self.tile_window(k);
        let open = self.tab_state(k) != Some(TabState::Closed);
        (h != 0 && open && unsafe { IsWindow(h as HWND) != 0 }).then_some(h)
    }

    pub fn tile_alive(&self, k: isize) -> bool {
        let h = self.tile_window(k);
        h != 0 && unsafe { IsWindow(h as HWND) != 0 }
    }

    pub fn tile_title(&self, k: isize) -> String {
        match self.tab_tiles.get(&k) {
            Some(t) => t.t.title.clone(),
            None => unsafe { winutil::title(k as HWND) },
        }
    }

    pub fn tile_info(&self, k: isize) -> Option<&AppInfo> {
        self.info.get(&self.tile_window(k))
    }

    /// ¿Alguna tesela lleva a esta ventana?
    fn tracks_window(&self, h: isize) -> bool {
        self.assign.iter().any(|(k, _)| self.tile_window(*k) == h)
    }

    fn new_tab_tile(&mut self, window: isize, title: String, pos: usize, state: TabState, url: Option<String>) -> isize {
        let k = self.next_tab_key;
        self.next_tab_key -= 1;
        self.tab_tiles.insert(k, TabTile { window, t: Tracked { title, pos, state }, url, favicon: None });
        k
    }

    /// Icono de una tesela: el de su pestaña si ya se tiene; si no, el de la aplicación.
    pub fn tile_icon(&self, k: isize, fallback: HICON, px: i32) -> HICON {
        self.tab_tiles.get(&k).and_then(|t| t.favicon.as_ref()).map_or(fallback, |f| f.for_size(px))
    }

    /// Recorta de la barra de pestañas los iconos que falten (o de pestañas que han cambiado de página).
    /// `list` son las pestañas recién leídas de `window`; como mucho una foto cada 3 s por ventana.
    fn update_favicons(&mut self, window: isize, list: &[tabs::TabInfo]) {
        let wanted: Vec<isize> = self
            .tab_tiles
            .iter()
            .filter(|(_, t)| t.window == window && t.t.state != TabState::Closed)
            .filter(|(_, t)| t.favicon.as_ref().is_none_or(|f| f.title != t.t.title))
            .map(|(k, _)| *k)
            .collect();
        if wanted.is_empty() {
            return;
        }
        let now = unsafe { GetTickCount64() };
        if self.favicon_at.get(&window).is_some_and(|t| now - t < 3000) {
            return;
        }
        let hw = window as HWND;
        if unsafe { IsIconic(hw) != 0 || winutil::is_cloaked(hw) } {
            return;
        }
        self.favicon_at.insert(window, now);
        let Some((px, w, h)) = (unsafe { favicon::capture(hw) }) else { return };
        let mut wr: RECT = unsafe { std::mem::zeroed() };
        unsafe { GetWindowRect(hw, &mut wr) };
        let dpi = unsafe { GetDpiForWindow(hw) }.max(96);
        let size = (16 * dpi as i32 + 48) / 96;
        for k in wanted {
            let Some(t) = self.tab_tiles.get_mut(&k) else { continue };
            let Some([l, tp, r, b]) = list.get(t.t.pos).and_then(|i| i.bounds) else { continue };
            let tab = RECT { left: l - wr.left, top: tp - wr.top, right: r - wr.left, bottom: b - wr.top };
            if let Some(pixels) = favicon::extract(&px, w, h, tab, size) {
                if let Some(f) = favicon::Favicon::new(size, pixels, t.t.title.clone()) {
                    t.favicon = Some(f);
                }
            }
        }
    }

    /// Un navegador se guarda siempre por pestaña: la clave de su pestaña seleccionada (la que ya se sigue o
    /// una nueva). `None` si no es un navegador o no se pueden leer sus pestañas.
    fn selected_tab_key(&mut self, window: isize) -> Option<isize> {
        if !tabs::is_browser_class(&unsafe { winutil::class_name(window as HWND) }) {
            return None;
        }
        let Some(list) = self.tabs.as_ref().and_then(|t| t.list(window)) else {
            // Sus pestañas aún no se pueden leer (ventana recién creada): entra como pestaña con el título de la
            // ventana, para que no se pierda si la ventana se junta luego con otra (se reengancha por título).
            let title = unsafe { winutil::title(window as HWND) };
            let name = title.rsplit_once(" - ").or_else(|| title.rsplit_once(" — ")).map_or(title.as_str(), |(n, _)| n).trim().to_string();
            if name.is_empty() {
                return None;
            }
            let existing = self.tab_tiles.iter().find(|(_, t)| t.window == window && t.t.title == name).map(|(k, _)| *k);
            return Some(existing.unwrap_or_else(|| self.new_tab_tile(window, name, 0, TabState::Selected, None)));
        };
        self.tab_counts.insert(window, list.len());
        let (pos, tab) = list.into_iter().enumerate().find(|(_, t)| t.selected)?;
        let existing = self
            .tab_tiles
            .iter()
            .find(|(_, t)| t.window == window && t.t.title == tab.name && t.t.state != TabState::Closed)
            .map(|(k, _)| *k);
        Some(existing.unwrap_or_else(|| self.new_tab_tile(window, tab.name, pos, TabState::Selected, None)))
    }

    /// Convierte los navegadores guardados como ventana entera (de antes de las pestañas) en su pestaña
    /// seleccionada, con el mismo espacio y título propio.
    fn migrate_browser_windows(&mut self) {
        let windows: Vec<(isize, usize)> = self.assign.iter().copied().filter(|(k, _)| *k > 0).collect();
        let mut changed = false;
        for (h, w) in windows {
            let Some(k) = self.selected_tab_key(h) else { continue };
            // Si esa pestaña ya estaba guardada aparte, se queda solo esta entrada.
            self.assign.retain(|(x, _)| *x != k);
            if let Some(slot) = self.assign.iter_mut().find(|(x, _)| *x == h) {
                *slot = (k, w);
            }
            if let Some(a) = self.alias.remove(&h) {
                self.alias.insert(k, a);
            }
            for la in self.last_active.iter_mut() {
                if *la == h {
                    *la = k;
                }
            }
            if let Some(t) = self.tab_tiles.get_mut(&k) {
                if let Some(url) = self.tabs.as_ref().and_then(|t| t.address(h)) {
                    t.url = Some(url);
                }
            }
            changed = true;
        }
        if changed {
            self.refresh_all_tabs();
            self.save();
        }
    }

    /// Calcula el icono y el nombre de las ventanas que aún no los tienen.
    fn ensure_info(&mut self, hs: &[isize]) {
        for k in hs {
            let h = self.tile_window(*k);
            if h != 0 && !self.info.contains_key(&h) {
                let i = unsafe { app_info(h as HWND) };
                self.info.insert(h, i);
            }
        }
    }

    /// Colorea el borde de una ventana con su espacio. Las pestañas no: el borde de su navegador lo decide
    /// la pestaña seleccionada (`refresh_tabs`).
    fn paint(&self, h: isize, w: usize) {
        if h > 0 {
            paint_window(h as HWND, self.colors[w], self.cfg.colorear_barra_titulo);
        }
    }

    /// Vuelve a leer las pestañas de un navegador y pone al día las guardadas: título, posición y si siguen
    /// abiertas. El borde del navegador toma el color del espacio de la pestaña seleccionada.
    fn refresh_tabs(&mut self, window: isize) {
        if window == 0 || !self.tab_tiles.values().any(|t| t.window == window) {
            return;
        }
        let Some(list) = self.tabs.as_ref().and_then(|t| t.list(window)) else { return };
        let previous = self.tab_counts.insert(window, list.len());
        let snapshot = |a: &Self| -> Vec<(TabState, Option<String>)> {
            a.tab_tiles.values().filter(|t| t.window == window).map(|t| (t.t.state, t.url.clone())).collect()
        };
        let before = snapshot(self);
        {
            let mut refs: Vec<&mut Tracked> = self.tab_tiles.values_mut().filter(|t| t.window == window).map(|t| &mut t.t).collect();
            tabs::reconcile(&mut refs, &list, previous);
        }
        self.update_favicons(window, &list);
        let selected = self.tab_tiles.iter().find(|(_, t)| t.window == window && t.t.state == TabState::Selected).map(|(k, _)| *k);
        if let Some(k) = selected {
            if let Some(url) = self.tabs.as_ref().and_then(|t| t.address(window)) {
                if let Some(t) = self.tab_tiles.get_mut(&k) {
                    t.url = Some(url);
                }
            }
        }
        if self.ws_of(window).is_none() {
            match selected.and_then(|k| self.ws_of(k)) {
                Some(w) => paint_window(window as HWND, self.colors[w], self.cfg.colorear_barra_titulo),
                None => unpaint_window(window as HWND),
            }
        }
        // Se guarda si alguna se ha cerrado o reabierto, o ha cambiado su dirección.
        if snapshot(self) != before {
            self.save();
        }
    }

    fn refresh_all_tabs(&mut self) {
        let mut windows: Vec<isize> = self.tab_tiles.values().map(|t| t.window).filter(|h| *h != 0).collect();
        windows.sort_unstable();
        windows.dedup();
        for h in windows {
            self.refresh_tabs(h);
        }
    }

    /// Selecciona en su navegador la pestaña de una tesela (si sigue abierta).
    fn select_tab(&mut self, k: isize) {
        let Some(window) = self.tile_live_window(k) else { return };
        self.refresh_tabs(window);
        if let Some(t) = self.tab_tiles.get(&k) {
            if t.t.state != TabState::Closed {
                let pos = t.t.pos;
                if let Some(tabs) = &self.tabs {
                    tabs.select(window, pos);
                }
            }
        }
    }

    /// Reabre una pestaña cerrada con su dirección: en su ventana si sigue abierta, o en el navegador por defecto.
    fn reopen_tab(&mut self, k: isize) {
        let Some(t) = self.tab_tiles.get(&k) else { return };
        let title = t.t.title.clone();
        let Some(url) = t.url.as_deref().and_then(safe_url) else {
            self.toast("No se guardó la dirección de esta pestaña".into(), 0x505050, self.panel);
            return;
        };
        let window = t.window;
        unsafe {
            if window != 0 && IsWindow(window as HWND) != 0 {
                if let Some(exe) = winutil::exe_path(pid_of(window as HWND)) {
                    // Con su ventana delante, el navegador abre la dirección como pestaña nueva de esa ventana.
                    winutil::force_foreground(window as HWND);
                    let firefox = exe.to_ascii_lowercase().ends_with("firefox.exe");
                    let args = if firefox { format!("-new-tab \"{url}\"") } else { format!("\"{url}\"") };
                    ShellExecuteW(null_mut(), wide("open").as_ptr(), wide(&exe).as_ptr(), wide(&args).as_ptr(), null(), SW_SHOWNORMAL);
                }
            } else {
                ShellExecuteW(null_mut(), wide("open").as_ptr(), wide(&url).as_ptr(), null(), null(), SW_SHOWNORMAL);
                self.rebind = Some((k, GetTickCount64() + 15_000));
            }
        }
        self.toast(format!("Reabriendo «{title}»"), self.colors[self.pnl.view], self.panel);
    }

    fn save(&self) {
        let ventanas = self
            .assign
            .iter()
            .map(|(h, w)| {
                let window = self.tile_window(*h);
                SavedWindow {
                    hwnd: window,
                    pid: if window != 0 { unsafe { pid_of(window as HWND) } } else { 0 },
                    espacio: *w,
                    alias: self.alias.get(h).cloned(),
                    pestana: self.tab_tiles.get(h).map(|t| SavedTab {
                        titulo: t.t.title.clone(),
                        posicion: t.t.pos,
                        cerrada: t.t.state == TabState::Closed,
                        url: t.url.clone(),
                        icono: t.favicon.as_ref().map(|f| f.encode()),
                    }),
                }
            })
            .collect();
        let indicador_pos = self.overlay_pos.map(|(x, y)| [x, y]);
        config::save_state(&Saved { actual: self.current, ventanas, indicador_pos });
    }

    fn tooltip(&self) -> String {
        format!("Gestor de ventanas · {}", ui::label(self, self.current))
    }

    fn panel_open(&self) -> bool {
        unsafe { IsWindowVisible(self.panel) != 0 && !self.anim.hiding(self.panel) }
    }

    /// Anima una ventana (ver `anim::Animator::start`) y arranca los fotogramas si hace falta.
    #[allow(clippy::too_many_arguments)]
    fn animate(&mut self, h: HWND, from: u8, to: u8, pos: (i32, i32), offset: (i32, i32), dur: u64, delay: u64, end: anim::End) {
        unsafe {
            self.anim.start(h, from, to, pos, offset, dur, delay, end);
            SetTimer(self.main, TIMER_ANIM, 10, None);
        }
    }

    fn on_anim_tick(&mut self) {
        let done = unsafe { self.anim.tick() };
        if self.anim.list.is_empty() {
            unsafe { KillTimer(self.main, TIMER_ANIM) };
        }
        // Terminada la entrada, ya se pueden poner las miniaturas en vivo (DWM no las funde).
        if done.iter().any(|(h, e)| *h == self.panel && *e == anim::End::Show) {
            self.redraw_panel();
        }
        if done.iter().any(|(h, e)| self.ov.cards.contains(h) && *e == anim::End::Show) {
            self.redraw_overview();
        }
    }

    fn redraw_panel(&self) {
        self.fit_panel();
        if self.panel_open() {
            unsafe { InvalidateRect(self.panel, null(), 0) };
        }
        self.update_thumbs();
        self.place_editor();
    }

    /// La vista compacta mide lo que su contenido: si cambia, se ajusta sin moverse del lado de la píldora.
    fn fit_panel(&self) {
        if !self.panel_open() || self.pnl.full {
            return;
        }
        let l = panel::layout(self);
        unsafe {
            let mut r: RECT = std::mem::zeroed();
            GetWindowRect(self.panel, &mut r);
            if r.right - r.left != l.w || r.bottom - r.top != l.h {
                let top = if self.panel_above { r.bottom - l.h } else { r.top };
                SetWindowPos(self.panel, null_mut(), r.left, top, l.w, l.h, SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
    }

    /// Fotografía una ventana si no hay foto o la que hay tiene más de `max_age` ms.
    fn snapshot(&mut self, h: isize, max_age: u64) {
        let now = unsafe { GetTickCount64() };
        if self.snaps.get(&h).is_some_and(|s| now - s.at < max_age) {
            return;
        }
        if let Some(s) = unsafe { winutil::snapshot(h as HWND, (640.0 * self.scale) as i32) } {
            self.snaps.insert(h, s);
        }
    }

    pub fn has_thumb(&self, h: isize) -> bool {
        self.thumbs.borrow().contains_key(&h)
    }

    /// Miniaturas en vivo de las ventanas visibles del espacio, encima de su tarjeta (solo en pantalla completa).
    fn update_thumbs(&self) {
        let mut thumbs = self.thumbs.borrow_mut();
        let mut wanted: Vec<(isize, RECT)> = Vec::new();
        if self.panel_open() && !self.anim.running(self.panel) && self.pnl.full && matches!(self.pnl.mode, Mode::Tiles) {
            let l = panel::layout(self);
            for (i, k) in self.windows_in(self.pnl.view).into_iter().enumerate() {
                // Una pestaña solo se ve en vivo si es la seleccionada de su ventana.
                let Some(h) = self.tile_live_window(k) else { continue };
                if k < 0 && self.tab_state(k) != Some(TabState::Selected) {
                    continue;
                }
                let hw = h as HWND;
                let live = unsafe { IsIconic(hw) == 0 && IsWindowVisible(hw) != 0 && !winutil::is_cloaked(hw) };
                if live {
                    wanted.push((k, l.preview(&l.tile(i, 0))));
                }
            }
        }
        thumbs.retain(|h, id| {
            let keep = wanted.iter().any(|(w, _)| w == h);
            if !keep {
                unsafe { DwmUnregisterThumbnail(*id) };
            }
            keep
        });
        for (h, area) in wanted {
            unsafe {
                let id = match thumbs.get(&h) {
                    Some(id) => *id,
                    None => {
                        let mut id = 0isize;
                        if DwmRegisterThumbnail(self.panel, self.tile_window(h) as HWND, &mut id) != 0 {
                            continue;
                        }
                        thumbs.insert(h, id);
                        id
                    }
                };
                let mut size = SIZE { cx: 0, cy: 0 };
                DwmQueryThumbnailSourceSize(id, &mut size);
                let dest = panel::fit(size.cx, size.cy, &area);
                let props = DWM_THUMBNAIL_PROPERTIES {
                    dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY | DWM_TNP_SOURCECLIENTAREAONLY,
                    rcDestination: dest,
                    rcSource: std::mem::zeroed(),
                    opacity: 255,
                    fVisible: 1,
                    fSourceClientAreaOnly: 0,
                };
                DwmUpdateThumbnailProperties(id, &props);
            }
        }
    }

    /// Cambia entre la vista compacta y la de pantalla completa con previsualizaciones.
    fn toggle_full(&mut self) {
        if !self.panel_open() {
            return;
        }
        self.commit_tile_rename();
        unsafe {
            if self.pnl.full {
                self.pnl.full = false;
                let l = panel::layout(self);
                let r = self.compact_rect.take().unwrap_or(rect(0, 0, l.w, l.h));
                SetWindowPos(self.panel, HWND_TOPMOST, r.left, r.top, l.w, l.h, SWP_NOACTIVATE);
                self.animate(self.panel, 0, 255, (r.left, r.top), (0, 0), 140, 0, anim::End::Show);
            } else {
                let mut r: RECT = std::mem::zeroed();
                GetWindowRect(self.panel, &mut r);
                self.compact_rect = Some(r);
                let wa = ui::work_area_of(self.panel);
                self.pnl.full = true;
                self.pnl.full_area = wa;
                self.pnl.scroll = 0;
                SetWindowPos(self.panel, HWND_TOPMOST, wa.left, wa.top, wa.right - wa.left, wa.bottom - wa.top, SWP_NOACTIVATE);
                self.animate(self.panel, 0, 255, (wa.left, wa.top), (0, (12.0 * self.scale) as i32), 180, 0, anim::End::Show);
            }
        }
        self.pnl.hover = Hit::None;
        self.redraw_panel();
    }

    /// Qué se está escribiendo: caja, fuente y altura del texto.
    fn editor_target(&self) -> Option<(RECT, HFONT, i32)> {
        if !self.panel_open() {
            return None;
        }
        let l = panel::layout(self);
        if self.pnl.rename.is_some() {
            return Some((l.title, self.fonts.title, l.s(18.0)));
        }
        if let Some((h, _)) = &self.pnl.tile_rename {
            let i = self.windows_in(self.pnl.view).iter().position(|x| x == h)?;
            let r = l.tile(i, self.pnl.scroll);
            let b = l.tile_edit_box(&r);
            // Si la tesela se ha desplazado fuera de la vista, el cuadro se esconde.
            if b.top < l.body.top || b.bottom > l.body.bottom {
                return None;
            }
            return Some((b, self.fonts.bold, l.s(14.0)));
        }
        if let Mode::Add { .. } = self.pnl.mode {
            return Some((l.filter, self.fonts.normal, l.s(14.0)));
        }
        None
    }

    /// Coloca (o esconde) el cuadro de texto nativo sobre lo que se está escribiendo.
    fn place_editor(&self) {
        unsafe {
            match self.editor_target() {
                Some((r, font, px)) => {
                    let l = panel::layout(self);
                    let h = px + l.s(8.0);
                    let (x, w) = (r.left + l.s(10.0), r.right - r.left - l.s(18.0));
                    let y = (r.top + r.bottom - h) / 2;
                    SendMessageW(self.edit, WM_SETFONT, font as WPARAM, 0);
                    SetWindowPos(self.edit, HWND_TOP, x, y, w, h, SWP_SHOWWINDOW | SWP_NOACTIVATE);
                }
                None => {
                    if IsWindowVisible(self.edit) != 0 {
                        let had_focus = GetFocus() == self.edit;
                        ShowWindow(self.edit, SW_HIDE);
                        if had_focus {
                            SetFocus(self.panel);
                        }
                    }
                }
            }
        }
    }

    /// Empieza a escribir: pone el texto inicial, el texto de ayuda y selecciona todo.
    fn start_editing(&mut self, text: &str, cue: &str) {
        self.pin_panel();
        unsafe {
            SetWindowTextW(self.edit, wide(text).as_ptr());
            SendMessageW(self.edit, EM_SETCUEBANNER, 1, wide(cue).as_ptr() as LPARAM);
            self.redraw_panel();
            SetFocus(self.edit);
            SendMessageW(self.edit, EM_SETSEL, 0, -1);
        }
    }

    /// El texto del cuadro ha cambiado: se copia a lo que se está editando.
    fn sync_editor(&mut self) {
        let text = unsafe { winutil::title(self.edit) };
        if let Some(buf) = self.pnl.rename.as_mut() {
            *buf = text;
        } else if let Some((_, buf)) = self.pnl.tile_rename.as_mut() {
            *buf = text;
        } else if let Mode::Add { filter, .. } = &mut self.pnl.mode {
            if *filter != text {
                *filter = text;
                self.pnl.scroll = 0;
                self.redraw_panel();
            }
        }
    }

    /// Intro, Esc o pérdida de foco en el cuadro de texto.
    fn on_edit_key(&mut self, key: usize) {
        if self.pnl.rename.is_some() {
            if key == EDIT_ESCAPE {
                self.pnl.rename = None;
                self.redraw_panel();
            } else {
                self.sync_editor();
                self.commit_rename();
            }
        } else if self.pnl.tile_rename.is_some() {
            if key == EDIT_ESCAPE {
                self.pnl.tile_rename = None;
                self.redraw_panel();
            } else {
                self.sync_editor();
                self.commit_tile_rename();
            }
        } else if let Mode::Add { .. } = self.pnl.mode {
            match key {
                EDIT_ENTER => self.confirm_add(),
                EDIT_ESCAPE => {
                    self.pnl.mode = Mode::Tiles;
                    self.pnl.scroll = 0;
                    self.redraw_panel();
                }
                _ => {}
            }
        }
    }

    /// Repinta todo lo que enseña el espacio actual.
    fn refresh(&mut self) {
        let all: Vec<isize> = self.assign.iter().map(|(h, _)| *h).collect();
        self.ensure_info(&all);
        unsafe {
            let icon = tray::color_icon(self.colors[self.current]);
            tray::update(self.main, icon, &self.tooltip());
            if !self.tray_icon.is_null() {
                DestroyIcon(self.tray_icon);
            }
            self.tray_icon = icon;
            ui::layout_overlay(self);
        }
        self.redraw_panel();
    }

    fn toast(&mut self, text: String, color: u32, near: HWND) {
        self.toast_text = text;
        self.toast_color = color;
        unsafe {
            ui::show_toast(self, near);
            SetTimer(self.main, TIMER_TOAST, 700, None);
        }
    }

    fn switch_to(&mut self, w: usize) {
        self.ensure_active(w);
        // Las pestañas separadas de otro espacio vuelven a su ventana; las de este se separan.
        self.unsplit(Some(w));
        self.prune();
        self.refresh_all_tabs();
        self.split_space(w);
        // Teselas del espacio que llevan a algo abierto, y sus ventanas (una por navegador).
        let targets: Vec<isize> = self.windows_in(w).into_iter().filter(|k| self.tile_live_window(*k).is_some()).collect();
        let mut target_windows: Vec<isize> = Vec::new();
        for k in &targets {
            let h = self.tile_window(*k);
            if !target_windows.contains(&h) {
                target_windows.push(h);
            }
        }
        unsafe {
            // Minimizar lo de otros espacios sin activar nada (salvo navegadores con pestañas de este).
            let mut others: Vec<isize> = Vec::new();
            for (k, x) in &self.assign {
                if let Some(h) = self.tile_live_window(*k) {
                    if *x != w && !target_windows.contains(&h) && !others.contains(&h) {
                        others.push(h);
                    }
                }
            }
            if self.cfg.minimizar_sin_asignar {
                others.extend(app_windows().into_iter().filter(|h| !self.tracks_window(*h)));
            }
            for h in others {
                if IsIconic(h as HWND) == 0 {
                    // Foto para la vista de pantalla completa, solo si la última es vieja (no frena el cambio).
                    if self.tracks_window(h) {
                        self.snapshot(h, 60_000);
                    }
                    ShowWindowAsync(h as HWND, SW_SHOWMINNOACTIVE);
                }
            }
            // Todas las ventanas del espacio a la vista, repartidas por los monitores en mosaico.
            self.tile_space(w);
            // Restaurar lo del espacio; la última activa, al final y con el foco.
            let focus_key = if targets.contains(&self.last_active[w]) { self.last_active[w] } else { targets.last().copied().unwrap_or(0) };
            let focus = self.tile_window(focus_key);
            for h in target_windows.iter().filter(|h| **h != focus).chain(target_windows.iter().filter(|h| **h == focus)) {
                let h = *h as HWND;
                if IsIconic(h) != 0 {
                    if IsHungAppWindow(h) != 0 {
                        ShowWindowAsync(h, SW_RESTORE);
                    } else {
                        ShowWindow(h, SW_RESTORE);
                    }
                } else {
                    SetWindowPos(h, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
                }
            }
            if focus != 0 {
                winutil::force_foreground(focus as HWND);
                if focus_key < 0 {
                    self.select_tab(focus_key);
                }
            }
            self.current = w;
            self.pnl.view = w;
            self.refresh();
            let near = if focus != 0 { focus as HWND } else { GetForegroundWindow() };
            self.toast(ui::label(self, w), self.colors[w], near);
        }
        self.save();
    }

    /// Reparte las ventanas abiertas del espacio por los monitores en mosaico; la última usada, en el principal.
    pub fn tile_space(&mut self, w: usize) {
        if !self.cfg.organizar_al_cambiar {
            return;
        }
        let targets: Vec<isize> = self.windows_in(w).into_iter().filter(|k| self.tile_live_window(*k).is_some()).collect();
        let mut order: Vec<isize> = Vec::new();
        for k in &targets {
            let h = self.tile_window(*k);
            if !order.contains(&h) {
                order.push(h);
            }
        }
        let focus_window = self.tile_window(if targets.contains(&self.last_active[w]) { self.last_active[w] } else { 0 });
        if let Some(i) = order.iter().position(|h| *h == focus_window) {
            let h = order.remove(i);
            order.insert(0, h);
        }
        let slots = tiling::layout(&unsafe { tiling::work_areas() }, order.len());
        for (h, (r, maximize)) in order.iter().zip(slots) {
            unsafe { tiling::place(*h as HWND, r, maximize) };
        }
    }

    /// Mete ventanas en un espacio. Las que van a un espacio que no es el actual se minimizan.
    fn assign_many(&mut self, hs: &[isize], w: usize) {
        // Un navegador entra por su pestaña seleccionada, no como ventana entera.
        let hs: Vec<isize> = hs.iter().map(|h| if *h > 0 { self.selected_tab_key(*h).unwrap_or(*h) } else { *h }).collect();
        let hs: Vec<isize> = hs
            .iter()
            .copied()
            .filter(|h| if *h > 0 { unsafe { assignable(*h as HWND) } } else { self.tab_tiles.contains_key(h) })
            .collect();
        if hs.is_empty() {
            return;
        }
        self.ensure_active(w);
        for &h in &hs {
            // Una misma ventana o pestaña puede estar en varios espacios: solo se evita repetirla en este.
            self.assign.retain(|(x, y)| !(*x == h && *y == w));
            self.assign.push((h, w));
            self.paint(h, w);
            if w == self.current {
                self.last_active[w] = h;
            }
        }
        // Antes de minimizar nada: estado e iconos de las pestañas (con la ventana aún visible).
        for &h in &hs {
            if h < 0 {
                self.refresh_tabs(self.tile_window(h));
            }
        }
        // Lo que va a otro espacio se minimiza, salvo un navegador que también tiene algo del actual.
        if w != self.current {
            for &h in &hs {
                let Some(win) = self.tile_live_window(h) else { continue };
                let used_here = self.assign.iter().any(|(k, x)| *x == self.current && self.tile_window(*k) == win);
                if !used_here {
                    self.snapshot(win, 0);
                    unsafe { ShowWindowAsync(win as HWND, SW_SHOWMINNOACTIVE) };
                }
            }
        }
        let n_tabs = hs.iter().filter(|h| **h < 0).count();
        let what = match (hs.len(), n_tabs) {
            (1, _) => String::new(),
            (n, t) if t == n => format!("{n} pestañas "),
            (n, 0) => format!("{n} ventanas "),
            (n, _) => format!("{n} elementos "),
        };
        let near = self.tile_window(hs[0]);
        let near = if near != 0 { near as HWND } else { self.panel };
        self.toast(format!("{what}→ {}", ui::label(self, w)), self.colors[w], near);
        self.refresh();
        self.save();
    }

    /// Usar un espacio cerrado (por atajo, por ejemplo) lo abre.
    fn ensure_active(&mut self, w: usize) {
        if !self.cfg.espacios[w].activo {
            self.cfg.espacios[w].activo = true;
            config::save_config(&self.cfg);
        }
    }

    /// Abre el primer espacio libre. `None` si ya están los nueve abiertos.
    fn open_workspace(&mut self) -> Option<usize> {
        let w = (0..SLOTS).find(|i| !self.cfg.espacios[*i].activo)?;
        self.ensure_active(w);
        self.refresh();
        Some(w)
    }

    /// Cierra un espacio: sus ventanas siguen abiertas, solo salen del espacio. Siempre queda uno.
    fn close_workspace(&mut self, w: usize) {
        let active = self.cfg.active();
        if active.len() <= 1 || !active.contains(&w) {
            return;
        }
        let mut browsers = Vec::new();
        for h in self.windows_in(w) {
            if h > 0 {
                unpaint_window(h as HWND);
            } else if let Some(t) = self.tab_tiles.remove(&h) {
                browsers.push(t.window);
            }
            self.alias.remove(&h);
        }
        self.assign.retain(|(_, x)| *x != w);
        for b in browsers {
            if b != 0 && !self.tracks_window(b) {
                unpaint_window(b as HWND);
            }
        }
        let name = std::mem::replace(&mut self.cfg.espacios[w].nombre, format!("Espacio {}", w + 1));
        self.cfg.espacios[w].activo = false;
        config::save_config(&self.cfg);
        let first = self.cfg.active()[0];
        if self.current == w {
            self.current = first;
        }
        if self.pnl.view == w {
            self.pnl.view = self.current;
            self.pnl.mode = Mode::Tiles;
            self.pnl.rename = None;
        }
        self.toast(format!("Espacio «{name}» cerrado"), 0x505050, self.panel);
        self.refresh();
        self.save();
    }

    /// Espacio abierto anterior o siguiente al que se está viendo.
    fn neighbour_view(&self, forward: bool) -> usize {
        let active = self.cfg.active();
        let k = active.iter().position(|i| *i == self.pnl.view).unwrap_or(0);
        let n = active.len();
        active[if forward { (k + 1) % n } else { (k + n - 1) % n }]
    }

    /// Mueve a `w` sacándola de todos los espacios (atajo y menú «Mover a»).
    fn move_window(&mut self, h: isize, w: usize) {
        self.assign.retain(|(x, y)| *x != h || *y == w);
        self.assign_many(&[h], w);
    }

    /// Añade a `w` sin sacarla de los espacios en los que ya esté.
    pub fn add_window(&mut self, h: isize, w: usize) {
        self.assign_many(&[h], w);
    }

    /// Pasa de un espacio a otro (arrastrar una tesela): sigue en los demás en los que estuviera.
    pub fn move_between(&mut self, h: isize, from: usize, to: usize) {
        if from != to {
            self.assign.retain(|(x, y)| !(*x == h && *y == from));
        }
        self.assign_many(&[h], to);
    }

    /// Saca una tesela de un espacio (`Some`) o de todos (`None`). Si ya no queda en ninguno, se olvida.
    fn unassign(&mut self, h: isize, only: Option<usize>) {
        if self.ws_of(h).is_none() {
            return;
        }
        self.assign.retain(|(x, y)| *x != h || only.is_some_and(|w| *y != w));
        if self.ws_of(h).is_some() {
            self.paint(h, self.ws_of(h).unwrap_or(self.current));
            self.toast(format!("Fuera de {}", ui::label(self, only.unwrap_or(self.current))), 0x505050, self.panel);
            self.refresh();
            self.save();
            return;
        }
        {
            self.alias.remove(&h);
            let window = if h > 0 { h } else { self.tab_tiles.remove(&h).map_or(0, |t| t.window) };
            if window != 0 && !self.tracks_window(window) {
                unpaint_window(window as HWND);
            } else if h < 0 {
                self.refresh_tabs(window);
            }
            let what = if h > 0 { "Ventana fuera de los espacios" } else { "Pestaña fuera de los espacios" };
            let near = if window != 0 { window as HWND } else { self.panel };
            self.toast(what.into(), 0x505050, near);
            self.refresh();
            self.save();
        }
    }

    /// Trae una ventana al frente sin cambiar de espacio ni minimizar nada: es para explorar desde el
    /// panel, que sigue abierto por encima.
    fn show_window(&mut self, k: isize) {
        if self.tab_state(k) == Some(TabState::Closed) {
            self.reopen_tab(k);
            return;
        }
        let Some(h) = self.tile_live_window(k) else { return };
        unsafe {
            if IsIconic(h as HWND) != 0 {
                ShowWindow(h as HWND, SW_RESTORE);
            }
            winutil::force_foreground(h as HWND);
            if k < 0 {
                self.select_tab(k);
            }
            SetWindowPos(self.panel, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
        self.redraw_panel();
    }

    /// Una ventana ajena ha tomado el foco: si es de otro espacio, ese pasa a ser el actual.
    fn on_foreground(&mut self, h: HWND) {
        let h = unsafe { root(h) };
        if !unsafe { assignable(h) } {
            return;
        }
        let previous = self.last_foreign;
        if previous != h as isize && self.ws_of(previous).is_some() {
            self.snapshot(previous, 30_000);
        }
        self.last_foreign = h as isize;
        self.fg_history.retain(|x| *x != h as isize);
        self.fg_history.push(h as isize);
        if self.fg_history.len() > 8 {
            self.fg_history.remove(0);
        }
        // Pestaña reabierta en una ventana nueva: esa ventana pasa a ser la suya.
        if let Some((k, deadline)) = self.rebind {
            if unsafe { GetTickCount64() } < deadline && tabs::is_browser_class(&unsafe { winutil::class_name(h) }) {
                self.rebind = None;
                if let Some(t) = self.tab_tiles.get_mut(&k) {
                    t.window = h as isize;
                }
            }
        }
        // Una pestaña devuelta a su grupo vive ahora en esta ventana: se le reasigna antes de mirar a qué espacio va.
        if tabs::is_browser_class(&unsafe { winutil::class_name(h) }) {
            self.rebind_orphan_tabs();
        }
        let mut target = self.ws_of(h as isize).map(|w| (w, h as isize));
        if target.is_none() && self.tab_tiles.values().any(|t| t.window == h as isize) {
            // Navegador con pestañas guardadas: manda la pestaña seleccionada.
            self.refresh_tabs(h as isize);
            target = self
                .tab_tiles
                .iter()
                .find(|(_, t)| t.window == h as isize && t.t.state == TabState::Selected)
                .and_then(|(k, _)| self.ws_of(*k).map(|w| (w, *k)));
        }
        if let Some((w, k)) = target {
            self.last_active[w] = k;
            self.paint(k, w);
            if w != self.current {
                self.current = w;
                self.refresh();
                self.save();
            }
        }
    }

    fn apply_config(&mut self, cfg: Config) {
        self.cfg = cfg;
        for i in 0..SLOTS {
            self.colors[i] = self.cfg.colorref(i);
        }
        for (h, w) in self.assign.clone() {
            if h > 0 {
                unpaint_window(h as HWND);
                self.paint(h, w);
            }
        }
        self.refresh_all_tabs();
        self.refresh();
    }

    fn register_hotkeys(&self) {
        unsafe {
            for id in (1..=9).chain(11..=21) {
                UnregisterHotKey(self.main, id);
            }
        }
        let (sw, mv) = (parse_mods(&self.cfg.atajo_cambiar), parse_mods(&self.cfg.atajo_mover));
        let mut failed = Vec::new();
        let mut reg = |id: i32, mods: u32, vk: u32, name: String| unsafe {
            if RegisterHotKey(self.main, id, mods | MOD_NOREPEAT, vk) == 0 {
                failed.push(name);
            }
        };
        for n in 1..=9u32 {
            reg(HK_SWITCH + n as i32 - 1, sw, 0x30 + n, format!("{}+{n}", self.cfg.atajo_cambiar));
            reg(HK_MOVE + n as i32 - 1, mv, 0x30 + n, format!("{}+{n}", self.cfg.atajo_mover));
        }
        reg(HK_UNASSIGN, mv, 0x30, format!("{}+0", self.cfg.atajo_mover));
        reg(HK_PANEL, sw, VK_SPACE as u32, format!("{}+Espacio", self.cfg.atajo_cambiar));
        if failed.is_empty() {
            log("atajos registrados");
        } else {
            let msg = format!("Atajos ocupados por otra aplicación: {}", failed.join(", "));
            log(&msg);
            unsafe { tray::notify(self.main, "Gestor de ventanas", &msg) };
        }
    }

    fn shutdown(&mut self) {
        // Las pestañas separadas vuelven a su ventana antes de salir.
        self.unsplit(None);
        self.save();
        for (h, _) in &self.assign {
            let w = self.tile_window(*h);
            if w != 0 {
                unpaint_window(w as HWND);
            }
        }
        unsafe { tray::remove(self.main) };
    }

    // ---------- Panel ----------

    fn open_panel(&mut self) {
        self.prune();
        self.refresh_all_tabs();
        self.refresh();
        self.pnl.view = self.current;
        self.pnl.mode = Mode::Tiles;
        self.pnl.rename = None;
        self.pnl.scroll = 0;
        self.pnl.hover = Hit::None;
        let l = panel::layout(self);
        unsafe {
            // Anclado a la píldora: encima si está en la mitad de abajo de la pantalla, debajo si no.
            let (x, y) = if IsWindowVisible(self.overlay) != 0 {
                let mut pr: RECT = std::mem::zeroed();
                GetWindowRect(self.overlay, &mut pr);
                let wa = ui::work_area_of(self.overlay);
                let x = ((pr.left + pr.right) / 2 - l.w / 2).clamp(wa.left + 8, (wa.right - l.w - 8).max(wa.left + 8));
                let below = pr.top < (wa.top + wa.bottom) / 2;
                self.panel_above = !below;
                let y = if below { pr.bottom + 8 } else { pr.top - l.h - 8 };
                (x, y.clamp(wa.top + 8, (wa.bottom - l.h - 8).max(wa.top + 8)))
            } else {
                let wa = ui::work_area_of(GetForegroundWindow());
                ((wa.left + wa.right - l.w) / 2, (wa.top + wa.bottom - l.h) / 2)
            };
            // Aparece con un fundido, viniendo un poco desde la píldora.
            let was_open = IsWindowVisible(self.panel) != 0 && !self.anim.hiding(self.panel);
            SetWindowPos(self.panel, HWND_TOPMOST, x, y, l.w, l.h, SWP_NOACTIVATE);
            if !was_open {
                let dy = (10.0 * self.scale) as i32 * if self.panel_above { 1 } else { -1 };
                self.animate(self.panel, 0, 255, (x, y), (0, dy), 170, 0, anim::End::Show);
            }
            if self.hover_preview {
                // Vista previa: no se quita el foco a la ventana en la que se está trabajando.
                SetWindowPos(self.panel, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW | SWP_NOACTIVATE);
            } else {
                SetWindowPos(self.panel, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW);
                SetForegroundWindow(self.panel);
            }
            SetTimer(self.main, TIMER_PANEL, 1000, None);
            self.known_windows = app_windows();
            if self.mouse_hook.is_null() {
                self.mouse_hook = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), GetModuleHandleW(null()), 0);
            }
            self.outside_pending = false;
        }
        self.redraw_panel();
    }

    /// El panel deja de ser vista previa: se queda abierto hasta pinchar fuera.
    fn pin_panel(&mut self) {
        if self.hover_preview {
            self.hover_preview = false;
            unsafe { KillTimer(self.main, TIMER_HOVER) };
        }
    }

    fn close_panel(&mut self) {
        self.pin_panel();
        self.commit_rename();
        self.commit_tile_rename();
        self.pnl.mode = Mode::Tiles;
        self.pnl.tile_drag = None;
        self.pnl.ext_drag = None;
        // Siempre se vuelve a abrir en la vista compacta.
        self.pnl.full = false;
        self.compact_rect = None;
        self.update_thumbs();
        unsafe {
            KillTimer(self.main, TIMER_PANEL);
            if IsWindowVisible(self.panel) != 0 && !self.anim.hiding(self.panel) {
                let mut r: RECT = std::mem::zeroed();
                GetWindowRect(self.panel, &mut r);
                let dy = (6.0 * self.scale) as i32 * if self.panel_above { 1 } else { -1 };
                self.animate(self.panel, 255, 0, (r.left, r.top), (0, dy), 120, 0, anim::End::Hide);
            }
            if !self.mouse_hook.is_null() {
                UnhookWindowsHookEx(self.mouse_hook);
                self.mouse_hook = null_mut();
            }
        }
        self.outside_pending = false;
    }

    fn toggle_panel(&mut self) {
        if self.panel_open() {
            self.close_panel()
        } else {
            self.open_panel()
        }
    }

    fn set_view(&mut self, w: usize) {
        self.commit_rename();
        self.pnl.view = w;
        self.pnl.mode = Mode::Tiles;
        self.pnl.scroll = 0;
        self.redraw_panel();
    }

    fn start_rename(&mut self) {
        self.commit_tile_rename();
        let name = self.cfg.espacios[self.pnl.view].nombre.clone();
        self.pnl.rename = Some(name.clone());
        self.start_editing(&name, "Nombre del espacio");
    }

    fn commit_rename(&mut self) {
        if let Some(buf) = self.pnl.rename.take() {
            let name = buf.trim();
            if !name.is_empty() {
                self.cfg.espacios[self.pnl.view].nombre = name.to_string();
                config::save_config(&self.cfg);
                self.refresh();
            }
        }
        self.redraw_panel();
    }

    fn start_tile_rename(&mut self, h: isize) {
        self.commit_rename();
        let current = self.alias.get(&h).cloned().unwrap_or_default();
        self.pnl.tile_rename = Some((h, current.clone()));
        self.start_editing(&current, "Título propio (vacío = el original)");
    }

    /// Guarda el título propio que se estaba escribiendo; vacío vuelve al título original.
    fn commit_tile_rename(&mut self) {
        if let Some((h, buf)) = self.pnl.tile_rename.take() {
            let t = buf.trim();
            if t.is_empty() {
                self.alias.remove(&h);
            } else if self.ws_of(h).is_some() {
                self.alias.insert(h, t.to_string());
            }
            self.save();
        }
        self.redraw_panel();
    }

    fn enter_add(&mut self) {
        let view = self.pnl.view;
        let windows: Vec<isize> = unsafe { app_windows() }.into_iter().filter(|h| !self.in_space(*h, view)).collect();
        // Cada navegador lleva debajo sus pestañas, para poder meter solo las que hagan falta.
        let mut items = Vec::new();
        for h in windows {
            items.push(h);
            if !tabs::is_browser_class(&unsafe { winutil::class_name(h as HWND) }) {
                continue;
            }
            let Some(list) = self.tabs.as_ref().and_then(|t| t.list(h)) else { continue };
            self.tab_counts.insert(h, list.len());
            let first_candidate = items.len();
            for (i, tab) in list.iter().cloned().enumerate() {
                let already = self.windows_in(view).iter().any(|k| {
                    self.tab_tiles.get(k).is_some_and(|t| t.window == h && t.t.title == tab.name && t.t.state != TabState::Closed)
                });
                if !already {
                    let state = if tab.selected { TabState::Selected } else { TabState::Background };
                    items.push(self.new_tab_tile(h, tab.name, i, state, None));
                }
            }
            // Iconos de las pestañas propuestas, para reconocerlas en la lista.
            if items.len() > first_candidate {
                self.favicon_at.remove(&h);
                self.update_favicons(h, &list);
            }
        }
        self.ensure_info(&items);
        self.pnl.mode = Mode::Add { filter: String::new(), checked: Vec::new(), items };
        self.pnl.scroll = 0;
        self.start_editing("", "Escribe para filtrar por título o aplicación…");
    }

    fn confirm_add(&mut self) {
        let checked = match &self.pnl.mode {
            Mode::Add { checked, .. } => checked.clone(),
            Mode::Tiles => return,
        };
        self.pnl.mode = Mode::Tiles;
        self.pnl.scroll = 0;
        let view = self.pnl.view;
        self.assign_many(&checked, view);
        self.prune();
        self.save();
        self.redraw_panel();
    }
}

/// Dirección que se puede abrir sin riesgo: solo páginas web y ficheros locales, sin comillas.
fn safe_url(url: &str) -> Option<String> {
    let u = url.trim();
    if u.is_empty() || u.contains('"') || u.chars().any(char::is_control) {
        return None;
    }
    let lower = u.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("file:///") {
        return Some(u.to_string());
    }
    if lower.contains("://") {
        return None;
    }
    // Chrome enseña las rutas locales sin «file:///» y las webs sin «https://».
    let b = u.as_bytes();
    if b.len() > 2 && b[1] == b':' && (b[2] == b'/' || b[2] == b'\\') {
        return Some(format!("file:///{}", u.replace('\\', "/")));
    }
    Some(format!("https://{u}"))
}

fn parse_mods(s: &str) -> u32 {
    s.split('+').fold(0, |m, t| {
        m | match t.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "control" => MOD_CONTROL,
            "alt" => MOD_ALT,
            "shift" | "mayus" | "mayús" => MOD_SHIFT,
            "win" => MOD_WIN,
            _ => 0,
        }
    })
}

// ---------- Procedimientos de ventana ----------

/// Mensajes que tocan el estado: si está ocupado, vuelven a la cola.
fn defer_if_busy(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> bool {
    if busy() {
        unsafe { PostMessageW(h, msg, wp, lp) };
        true
    } else {
        false
    }
}

/// Borra los espacios del final y la palabra que los precede.
fn delete_word(buf: &mut String) {
    let trimmed = buf.trim_end().len();
    buf.truncate(trimmed);
    let cut = buf.char_indices().rev().find(|(_, c)| c.is_whitespace()).map(|(i, c)| i + c.len_utf8()).unwrap_or(0);
    buf.truncate(cut);
}

fn xy(lp: LPARAM) -> (i32, i32) {
    ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32)
}

unsafe extern "system" fn main_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_HOTKEY | WM_TRAY | WM_SHOW_PANEL | WM_FOREGROUND | WM_MOVESIZE | WM_OUTSIDE | WM_TAB_DROP | WM_NEW_WINDOW | WM_TIMER => {
            if !defer_if_busy(h, msg, wp, lp) {
                handle_main(msg, wp, lp);
            }
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        m if m != 0 && m == TASKBAR_CREATED.load(Ordering::Relaxed) => {
            if !defer_if_busy(h, msg, wp, lp) {
                try_with(|a| {
                    tray::add(a.main, a.tray_icon, &a.tooltip());
                    a.register_hotkeys();
                });
            }
            0
        }
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}

unsafe fn handle_main(msg: u32, wp: WPARAM, lp: LPARAM) {
    match msg {
        WM_HOTKEY => {
            let id = wp as i32;
            try_with(|a| match id {
                HK_SWITCH..=9 => a.switch_to((id - HK_SWITCH) as usize),
                HK_MOVE..=19 => {
                    let fg = root(GetForegroundWindow()) as isize;
                    a.move_window(fg, (id - HK_MOVE) as usize);
                }
                HK_UNASSIGN => a.unassign(root(GetForegroundWindow()) as isize, None),
                HK_PANEL => a.toggle_panel(),
                _ => {}
            });
        }
        WM_SHOW_PANEL => {
            try_with(|a| a.open_panel());
        }
        WM_FOREGROUND => {
            raise_overlay();
            try_with(|a| {
                // La barra de tareas se sube por encima al activarse, a veces un instante después del evento.
                SetTimer(a.main, TIMER_RAISE, 250, None);
                a.on_foreground(wp as HWND);
            });
        }
        WM_MOVESIZE => {
            try_with(|a| on_movesize(a, wp as HWND, lp as u32));
        }
        WM_TAB_DROP => {
            try_with(|a| on_tab_drop(a));
        }
        WM_NEW_WINDOW => {
            try_with(|a| {
                let h = wp as isize;
                if !a.new_windows.iter().any(|(x, _, _)| *x == h) {
                    // Algunas aplicaciones se colocan después de mostrarse: se vigila unos dos segundos.
                    a.new_windows.push((h, GetTickCount64() + 2000, 0));
                    SetTimer(a.main, TIMER_NEW_WINDOWS, 150, None);
                }
            });
        }
        WM_OUTSIDE => {
            try_with(|a| {
                if wp == 1 {
                    a.outside_pending = true;
                } else if a.outside_pending {
                    a.close_panel();
                    a.closed_at = GetTickCount64();
                }
            });
        }
        WM_TIMER => match wp {
            TIMER_TOAST => {
                try_with(|a| {
                    KillTimer(a.main, TIMER_TOAST);
                    ShowWindow(a.toast, SW_HIDE);
                });
            }
            TIMER_PANEL => {
                // Títulos que cambian y ventanas que se cierran.
                try_with(|a| {
                    a.prune();
                    a.refresh_all_tabs();
                    a.redraw_panel();
                });
            }
            TIMER_TAB_HOVER => {
                try_with(|a| {
                    KillTimer(a.main, TIMER_TAB_HOVER);
                    let calm = a.pnl.tile_drag.is_none() && a.pnl.rename.is_none() && a.pnl.tile_rename.is_none() && matches!(a.pnl.mode, Mode::Tiles);
                    if let Hit::Tab(i) = a.pnl.hover {
                        if i != a.pnl.view && calm && a.panel_open() {
                            a.set_view(i);
                        }
                    }
                });
            }
            TIMER_ANIM => {
                try_with(|a| a.on_anim_tick());
            }
            TIMER_HOVER => {
                try_with(|a| {
                    if !a.hover_preview || !a.panel_open() {
                        a.pin_panel();
                        return;
                    }
                    // Arrastrando algo: no se cierra.
                    if a.pill_drag.is_some() || a.pnl.ext_drag.is_some() || a.pnl.tile_drag.is_some() {
                        a.hover_left_at = 0;
                        return;
                    }
                    let mut p = POINT { x: 0, y: 0 };
                    GetCursorPos(&mut p);
                    let inside = |h: HWND| {
                        let mut r: RECT = std::mem::zeroed();
                        GetWindowRect(h, &mut r);
                        p.x >= r.left - 6 && p.x < r.right + 6 && p.y >= r.top - 6 && p.y < r.bottom + 6
                    };
                    let now = GetTickCount64();
                    if inside(a.overlay) || inside(a.panel) {
                        a.hover_left_at = 0;
                    } else if a.hover_left_at == 0 {
                        a.hover_left_at = now;
                    } else if now - a.hover_left_at > 350 {
                        a.close_panel();
                    }
                });
            }
            TIMER_NEW_WINDOWS => {
                try_with(|a| {
                    let now = GetTickCount64();
                    // Con el botón pulsado puede ser una pestaña que se está arrastrando: no se mueve hasta soltarla.
                    let dragging = GetAsyncKeyState(VK_LBUTTON as i32) as u16 & 0x8000 != 0;
                    for (h, _, fixes) in a.new_windows.iter_mut().filter(|_| !dragging) {
                        if *fixes < 3 && IsWindow(*h as HWND) != 0 && winutil::fix_offscreen(*h as HWND) {
                            *fixes += 1;
                            log("ventana nueva fuera de la pantalla: centrada");
                        }
                    }
                    a.new_windows.retain(|(h, until, fixes)| now < *until && *fixes < 3 && IsWindow(*h as HWND) != 0);
                    if a.new_windows.is_empty() {
                        KillTimer(a.main, TIMER_NEW_WINDOWS);
                    }
                });
            }
            TIMER_RAISE => {
                KillTimer(MAIN_HWND.load(Ordering::Relaxed) as HWND, TIMER_RAISE);
                raise_overlay();
            }
            TIMER_SPLIT => {
                try_with(|a| a.on_split_tick());
            }
            TIMER_TAB_DROP => {
                try_with(|a| {
                    KillTimer(a.main, TIMER_TAB_DROP);
                    add_dropped_tab(a);
                });
            }
            TIMER_DRAG => {
                try_with(|a| {
                    if a.ov.candidate.is_some() || a.ov.ext.is_some() {
                        if a.torn_title.is_none() {
                            if let Some(h) = a.ov.candidate.or(a.ov.ext) {
                                a.torn_title = torn_title(a, h);
                            }
                        }
                        a.on_window_drag_tick();
                        return;
                    }
                    if a.torn_title.is_none() {
                        if let Some(h) = a.pnl.ext_drag {
                            a.torn_title = torn_title(a, h);
                        }
                    }
                    let mut p = POINT { x: 0, y: 0 };
                    GetCursorPos(&mut p);
                    ScreenToClient(a.panel, &mut p);
                    let hover = match panel::hit(a, p.x, p.y) {
                        Hit::Tab(i) => Hit::Tab(i),
                        Hit::None => Hit::None,
                        _ => Hit::Body,
                    };
                    if hover != a.pnl.ext_hover {
                        a.pnl.ext_hover = hover;
                        a.redraw_panel();
                    }
                });
            }
            _ => {}
        },
        WM_TRAY => match lp as u32 {
            WM_LBUTTONUP => {
                try_with(|a| {
                    // El mismo clic en la bandeja ya cerró el panel por ser «fuera»: no reabrirlo.
                    if !a.panel_open() && GetTickCount64().saturating_sub(a.closed_at) < 400 {
                        return;
                    }
                    a.toggle_panel()
                });
            }
            WM_RBUTTONUP | WM_CONTEXTMENU => tray_menu(),
            _ => {}
        },
        _ => {}
    }
}

/// Una ventana ajena empieza o termina de moverse. Con el panel abierto, soltarla encima la añade
/// al espacio que se está viendo (o al de la pestaña sobre la que se suelte).
unsafe fn on_movesize(a: &mut App, h: HWND, event: u32) {
    if !a.panel_open() {
        // Con todo cerrado: llevar la ventana a la píldora abre la vista general para elegir su espacio.
        let h = root(h) as isize;
        if event == EVENT_SYSTEM_MOVESIZESTART {
            if assignable(h as HWND) && !a.ov.open {
                a.watch_window_drag(h);
                SetTimer(a.main, TIMER_DRAG, 40, None);
                // Pestaña recién arrancada de un navegador: al soltarla en una tarjeta vuelve a su ventana.
                let recent = a.new_windows.iter().any(|(x, _, _)| *x == h);
                a.tab_source = if recent && tabs::is_browser_class(&winutil::class_name(h as HWND)) {
                    browser_source(a, h, |_| true)
                } else {
                    None
                };
                a.torn_title = torn_title(a, h);
                TORN_TAB_DRAG.store(a.tab_source.is_some(), Ordering::Relaxed);
                if a.tab_source.is_some() && a.mouse_hook.is_null() {
                    a.mouse_hook = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), GetModuleHandleW(null()), 0);
                    a.drag_hook = true;
                }
            }
        } else if a.ov.candidate.is_some() || a.ov.ext.is_some() {
            KillTimer(a.main, TIMER_DRAG);
            a.on_window_drop();
        }
        return;
    }
    let h = root(h) as isize;
    if event == EVENT_SYSTEM_MOVESIZESTART {
        // El clic fuera era para arrastrar una ventana (quizá al panel): no cierra el panel.
        a.outside_pending = false;
        a.tab_source = torn_tab_source(a, h);
        a.torn_title = torn_title(a, h);
        TORN_TAB_DRAG.store(a.tab_source.is_some(), Ordering::Relaxed);
        if assignable(h as HWND) {
            a.pnl.ext_drag = Some(h);
            a.pnl.ext_hover = Hit::None;
            SetTimer(a.main, TIMER_DRAG, 40, None);
        }
        return;
    }
    KillTimer(a.main, TIMER_DRAG);
    TORN_TAB_DRAG.store(false, Ordering::Relaxed);
    a.tab_source = None;
    let Some(dragged) = a.pnl.ext_drag.take() else { return };
    let target = match a.pnl.ext_hover {
        Hit::Tab(i) => Some(i),
        Hit::None => None,
        _ => Some(a.pnl.view),
    };
    a.pnl.ext_hover = Hit::None;
    if let Some(t) = target {
        a.add_window(dragged, t);
        // El panel vuelve al frente por si la ventana soltada quedó encima.
        SetWindowPos(a.panel, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
    a.redraw_panel();
}

/// Título de la única pestaña de una ventana recién arrancada de un navegador (la pestaña que se arrastra).
unsafe fn torn_title(a: &App, h: isize) -> Option<String> {
    a.tab_source?;
    if let Some([only]) = a.tabs.as_ref().and_then(|t| t.list(h)).as_deref() {
        return Some(only.name.clone());
    }
    // Al empezar el arrastre el navegador aún no ha montado la barra de pestañas: vale el título de la ventana.
    let title = winutil::title(h as HWND);
    let name = title.rsplit_once(" - ").or_else(|| title.rsplit_once(" — ")).map_or(title.as_str(), |(n, _)| n).trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// La pestaña de `list` que es la arrancada: mismo título, o uno contenido en el otro (el de la ventana puede
/// llevar añadidos del navegador).
fn find_torn(list: &[tabs::TabInfo], wanted: &str) -> Option<usize> {
    list.iter().position(|t| t.name == wanted).or_else(|| {
        list.iter()
            .enumerate()
            .filter(|(_, t)| !t.name.is_empty() && (wanted.starts_with(t.name.as_str()) || t.name.starts_with(wanted)))
            .max_by_key(|(_, t)| t.name.len())
            .map(|(i, _)| i)
    })
}

/// Si la ventana que empieza a moverse es una pestaña recién arrancada de un navegador, la ventana de la
/// que salió: una ventana del mismo proceso que tuvo el foco hace poco y que ya existía al abrir el panel.
unsafe fn torn_tab_source(a: &App, h: isize) -> Option<isize> {
    let class = winutil::class_name(h as HWND);
    if !matches!(class.as_str(), "Chrome_WidgetWin_1" | "MozillaWindowClass") || a.known_windows.contains(&h) {
        return None;
    }
    browser_source(a, h, |x| a.known_windows.contains(&x))
}

/// Ventana del navegador de la que salió la pestaña arrancada `h`: la del mismo proceso que tuvo el foco más
/// recientemente, o si no hay ninguna apuntada (la app acaba de arrancar), la que está justo debajo.
unsafe fn browser_source(a: &App, h: isize, ok: impl Fn(isize) -> bool) -> Option<isize> {
    let pid = pid_of(h as HWND);
    let class = winutil::class_name(h as HWND);
    let fits = |x: isize| x != h && ok(x) && IsWindow(x as HWND) != 0 && pid_of(x as HWND) == pid;
    a.fg_history.iter().rev().copied().find(|x| fits(*x)).or_else(|| {
        app_windows().into_iter().find(|x| fits(*x) && IsIconic(*x as HWND) == 0 && winutil::class_name(*x as HWND) == class)
    })
}

/// La pestaña ya volvió a su ventana (Esc): esa ventana entra en el espacio sobre el que se soltó.
unsafe fn on_tab_drop(a: &mut App) {
    KillTimer(a.main, TIMER_DRAG);
    a.end_drag_hook();
    // Soltada en una tarjeta de la vista general: entra en ese espacio (o en uno nuevo).
    if a.ov.ext.is_some() || a.ov.candidate.is_some() {
        a.ov.ext = None;
        a.ov.candidate = None;
        let target = match a.ov.drop_target.take() {
            Some(overview::NEW) => a.open_workspace(),
            other => other,
        };
        match (a.tab_source.take(), target) {
            (Some(source), Some(t)) => {
                a.tab_drop = Some((source, t));
                a.tab_drop_tries = 0;
                SetTimer(a.main, TIMER_TAB_DROP, 350, None);
            }
            _ => a.close_overview(),
        }
        return;
    }
    let target = match a.pnl.ext_hover {
        Hit::Tab(i) => i,
        _ => a.pnl.view,
    };
    a.pnl.ext_drag = None;
    a.pnl.ext_hover = Hit::None;
    if let Some(source) = a.tab_source.take() {
        // La pestaña tarda un momento en volver a su sitio: se lee poco después.
        a.tab_drop = Some((source, target));
        a.tab_drop_tries = 0;
        SetTimer(a.main, TIMER_TAB_DROP, 350, None);
    }
    a.redraw_panel();
}

/// La pestaña soltada ya está en su ventana y seleccionada: entra ella en el espacio (no la ventana entera).
unsafe fn add_dropped_tab(a: &mut App) {
    let Some((source, target)) = a.tab_drop.take() else { return };
    let list = a.tabs.as_ref().and_then(|t| t.list(source));
    // La pestaña soltada se busca por su título: al volver puede tardar, y mientras tanto la seleccionada es otra.
    let wanted = a.torn_title.clone();
    let selected = list.and_then(|list| {
        let n = list.len();
        let found = match &wanted {
            Some(title) => find_torn(&list, title),
            None => list.iter().position(|t| t.selected),
        };
        found.map(|i| (i, list[i].name.clone(), n))
    });
    if selected.is_none() && wanted.is_some() && a.tab_drop_tries < 8 {
        a.tab_drop_tries += 1;
        a.tab_drop = Some((source, target));
        SetTimer(a.main, TIMER_TAB_DROP, 250, None);
        return;
    }
    a.torn_title = None;
    let selected = selected.or_else(|| {
        // No apareció con ese título: la seleccionada, como antes.
        let list = a.tabs.as_ref().and_then(|t| t.list(source))?;
        let n = list.len();
        list.into_iter().enumerate().find(|(_, t)| t.selected).map(|(i, t)| (i, t.name, n))
    });
    match selected {
        Some((pos, name, n)) => {
            a.tab_counts.insert(source, n);
            let existing = a
                .tab_tiles
                .iter()
                .find(|(_, t)| t.window == source && t.t.title == name && t.t.state != TabState::Closed)
                .map(|(k, _)| *k);
            let k = existing.unwrap_or_else(|| a.new_tab_tile(source, name, pos, TabState::Selected, None));
            a.add_window(k, target);
            a.refresh_tabs(source);
        }
        // Si no se pueden leer sus pestañas, entra la ventana entera, como antes.
        None => a.add_window(source, target),
    }
    SetWindowPos(a.panel, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    a.redraw_panel();
    if a.ov.open {
        a.layout_overview();
        SetForegroundWindow(a.ov.backdrop);
        SetFocus(a.ov.backdrop);
    }
}

unsafe fn tray_menu() {
    let Some((menu, main)) = try_with(|a| {
        a.prune();
        let menu = CreatePopupMenu();
        let moves = CreatePopupMenu();
        for i in a.cfg.active() {
            let n = a.windows_in(i).len();
            let text = if n > 0 { format!("{}\t{n}", ui::label(a, i)) } else { ui::label(a, i) };
            let flags = if i == a.current { MF_STRING | MF_CHECKED } else { MF_STRING };
            AppendMenuW(menu, flags, CMD_SWITCH + i, wide(&text).as_ptr());
            AppendMenuW(moves, MF_STRING, CMD_MOVE + i, wide(&ui::label(a, i)).as_ptr());
        }
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        let target = winutil::title(a.last_foreign as HWND);
        let move_flags = if a.last_foreign != 0 && !target.is_empty() { MF_POPUP } else { MF_POPUP | MF_GRAYED };
        let short: String = target.chars().take(40).collect();
        AppendMenuW(menu, move_flags, moves as usize, wide(&format!("Mover «{short}» a")).as_ptr());
        AppendMenuW(menu, MF_STRING, CMD_PANEL, wide("Abrir panel").as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(menu, MF_STRING, CMD_EDIT, wide("Editar configuración").as_ptr());
        AppendMenuW(menu, MF_STRING, CMD_RELOAD, wide("Recargar configuración").as_ptr());
        let auto = if tray::autostart_enabled() { MF_STRING | MF_CHECKED } else { MF_STRING };
        AppendMenuW(menu, auto, CMD_AUTOSTART, wide("Iniciar con Windows").as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(menu, MF_STRING, CMD_EXIT, wide("Salir").as_ptr());
        (menu, a.main)
    }) else {
        return;
    };
    let mut p = POINT { x: 0, y: 0 };
    GetCursorPos(&mut p);
    SetForegroundWindow(main);
    let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, p.x, p.y, 0, main, null()) as usize;
    PostMessageW(main, WM_NULL, 0, 0);
    DestroyMenu(menu);
    match cmd {
        0 => {}
        CMD_EXIT => {
            try_with(|a| a.shutdown());
            DestroyWindow(main);
        }
        _ => {
            try_with(|a| match cmd {
                c if (CMD_SWITCH..CMD_SWITCH + SLOTS).contains(&c) => a.switch_to(c - CMD_SWITCH),
                c if (CMD_MOVE..CMD_MOVE + SLOTS).contains(&c) => a.move_window(a.last_foreign, c - CMD_MOVE),
                CMD_PANEL => a.open_panel(),
                CMD_EDIT => {
                    let path = wide(&config::config_path().display().to_string());
                    ShellExecuteW(null_mut(), wide("open").as_ptr(), path.as_ptr(), null(), null(), SW_SHOWNORMAL);
                }
                CMD_RELOAD => {
                    let (cfg, err) = config::load_config();
                    if let Some(e) = err {
                        log(&e);
                        tray::notify(a.main, "Gestor de ventanas", &e);
                    } else {
                        a.apply_config(cfg);
                        a.register_hotkeys();
                    }
                }
                CMD_AUTOSTART => tray::set_autostart(!tray::autostart_enabled()),
                _ => {}
            });
        }
    }
}

// ---------- Píldora y aviso ----------

unsafe extern "system" fn overlay_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        // Se pintan con UpdateLayeredWindow (ui::render_pill): aquí no hay nada que pintar.
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            BeginPaint(h, &mut ps);
            EndPaint(h, &ps);
            0
        }
        WM_ERASEBKGND => 1,
        WM_NCHITTEST if !is_overlay(h) => HTTRANSPARENT as LRESULT,
        WM_SETCURSOR if is_overlay(h) => {
            SetCursor(LoadCursorW(null_mut(), IDC_HAND));
            1
        }
        // Clic: abre o cierra el panel. Arrastrar: mueve la píldora y recuerda la posición.
        WM_LBUTTONDOWN | WM_MOUSEMOVE | WM_LBUTTONUP | WM_MOUSEHOVER | WM_MOUSELEAVE if is_overlay(h) => {
            if !defer_if_busy(h, msg, wp, lp) {
                try_with(|a| pill_input(a, msg));
            }
            0
        }
        WM_RBUTTONUP if is_overlay(h) => {
            tray_menu();
            0
        }
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}

fn is_overlay(h: HWND) -> bool {
    h as isize == OVERLAY_HWND.load(Ordering::Relaxed)
}

unsafe fn pill_input(a: &mut App, msg: u32) {
    let mut cur = POINT { x: 0, y: 0 };
    GetCursorPos(&mut cur);
    match msg {
        WM_LBUTTONDOWN => {
            let mut r: RECT = std::mem::zeroed();
            GetWindowRect(a.overlay, &mut r);
            a.pill_drag = Some(PillDrag { cursor: cur, origin: POINT { x: r.left, y: r.top }, moved: false });
            SetCapture(a.overlay);
        }
        WM_MOUSEMOVE => {
            // Cursor quieto un rato sobre la píldora: se abre el panel (WM_MOUSEHOVER).
            if !a.pill_tracking && a.pill_drag.is_none() {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE | if a.cfg.abrir_al_pasar_ms > 0 { TME_HOVER } else { 0 },
                    hwndTrack: a.overlay,
                    dwHoverTime: a.cfg.abrir_al_pasar_ms,
                };
                a.pill_tracking = TrackMouseEvent(&mut tme) != 0;
            }
            let Some(d) = a.pill_drag.as_mut() else { return };
            let (dx, dy) = (cur.x - d.cursor.x, cur.y - d.cursor.y);
            if !d.moved && dx.abs() + dy.abs() > 4 {
                d.moved = true;
            }
            if d.moved {
                let (x, y) = (d.origin.x + dx, d.origin.y + dy);
                SetWindowPos(a.overlay, null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
        WM_LBUTTONUP => {
            let Some(d) = a.pill_drag.take() else { return };
            ReleaseCapture();
            if d.moved {
                let mut r: RECT = std::mem::zeroed();
                GetWindowRect(a.overlay, &mut r);
                a.overlay_pos = Some((r.left, r.top));
                // Se recoloca dentro de su pantalla y se guarda ya corregida.
                ui::layout_overlay(a);
                GetWindowRect(a.overlay, &mut r);
                a.overlay_pos = Some((r.left, r.top));
                a.save();
                if a.panel_open() {
                    a.open_panel();
                }
            } else {
                // El clic abre (o cierra) la vista general; el panel queda para el cursor quieto encima.
                a.pill_opened_by_hover = false;
                a.toggle_overview();
                a.pill_hover_armed = false;
            }
        }
        WM_MOUSEHOVER => {
            a.pill_tracking = false;
            if a.pill_hover_armed && a.pill_drag.is_none() && !a.panel_open() && !a.ov.open {
                a.hover_preview = true;
                a.hover_left_at = 0;
                a.open_panel();
                a.pill_opened_by_hover = true;
                SetTimer(a.main, TIMER_HOVER, 120, None);
            }
            // Una sola vez por visita: hasta que el cursor salga de la píldora.
            a.pill_hover_armed = false;
        }
        WM_MOUSELEAVE => {
            a.pill_tracking = false;
            a.pill_hover_armed = true;
            a.pill_opened_by_hover = false;
        }
        _ => {}
    }
}

// ---------- Panel ----------

unsafe extern "system" fn panel_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(h, &mut ps);
            let done = try_with(|a| panel::paint(a, hdc));
            EndPaint(h, &ps);
            if done.is_none() {
                InvalidateRect(h, null(), 0);
            }
            0
        }
        WM_ERASEBKGND => 1,
        // Colores del cuadro de texto nativo, a juego con el panel.
        WM_CTLCOLOREDIT => {
            let hdc = wp as HDC;
            SetTextColor(hdc, ui::TEXT);
            SetBkColor(hdc, panel::EDIT_BG);
            EDIT_BRUSH.load(Ordering::Relaxed) as LRESULT
        }
        WM_COMMAND if ((wp >> 16) & 0xFFFF) as u32 == EN_CHANGE => {
            if !defer_if_busy(h, msg, wp, lp) {
                try_with(|a| a.sync_editor());
            }
            0
        }
        WM_EDIT => {
            if !defer_if_busy(h, msg, wp, lp) {
                try_with(|a| a.on_edit_key(wp));
            }
            0
        }
        WM_KEYDOWN | WM_CHAR | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK | WM_MOUSEMOVE | WM_MOUSELEAVE
        | WM_MOUSEWHEEL => {
            if !defer_if_busy(h, msg, wp, lp) {
                try_with(|a| panel_input(a, msg, wp, lp));
            }
            0
        }
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}

unsafe fn panel_input(a: &mut App, msg: u32, wp: WPARAM, lp: LPARAM) {
    // Clic o tecla en el panel: deja de ser vista previa.
    if matches!(msg, WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_KEYDOWN | WM_CHAR) {
        a.pin_panel();
    }
    match msg {
        WM_KEYDOWN => panel_key(a, wp as u16),
        WM_MOUSEMOVE => {
            let (x, y) = xy(lp);
            if !a.pnl.tracking {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: a.panel,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut tme);
                a.pnl.tracking = true;
            }
            let mut changed = false;
            if let Some(d) = a.pnl.tile_drag.as_mut() {
                if !d.started && (x - d.from.0).abs() + (y - d.from.1).abs() > 6 {
                    d.started = true;
                    changed = true;
                }
            }
            let hit = panel::hit(a, x, y);
            if hit != a.pnl.hover || changed {
                a.pnl.hover = hit;
                a.redraw_panel();
                // Sobre la ficha de otro espacio: se enseña al momento (sin clic), salvo arrastrando o escribiendo.
                let calm = a.pnl.tile_drag.is_none() && a.pnl.rename.is_none() && a.pnl.tile_rename.is_none() && matches!(a.pnl.mode, Mode::Tiles);
                match hit {
                    Hit::Tab(i) if i != a.pnl.view && calm => {
                        SetTimer(a.main, TIMER_TAB_HOVER, 120, None);
                    }
                    _ => {
                        KillTimer(a.main, TIMER_TAB_HOVER);
                    }
                }
            }
        }
        WM_MOUSELEAVE => {
            a.pnl.tracking = false;
            if a.pnl.tile_drag.is_none() {
                a.pnl.hover = Hit::None;
                a.redraw_panel();
            }
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp >> 16) & 0xFFFF) as i16 as i32;
            let l = panel::layout(a);
            let max = l.max_scroll(a);
            a.pnl.scroll = (a.pnl.scroll - delta * l.s(48.0) / 120).clamp(0, max);
            a.redraw_panel();
        }
        WM_LBUTTONDOWN => {
            let (x, y) = xy(lp);
            let hit = panel::hit(a, x, y);
            if a.pnl.rename.is_some() && hit != Hit::Title {
                a.commit_rename();
            }
            if a.pnl.tile_rename.is_some() {
                a.commit_tile_rename();
                // El clic que cierra la edición no hace nada más (no te lleva a la ventana).
                if matches!(hit, Hit::Tile(_)) {
                    return;
                }
            }
            match hit {
                Hit::Tab(i) => a.set_view(i),
                Hit::TabClose(i) => a.close_workspace(i),
                Hit::NewTab => {
                    if let Some(w) = a.open_workspace() {
                        a.set_view(w);
                        // Se escribe el nombre al momento; Intro sin escribir deja «Espacio N».
                        a.pnl.rename = Some(String::new());
                        a.start_editing("", "Nombre del espacio");
                    }
                }
                Hit::Tile(i) => {
                    if let Some(&h) = a.windows_in(a.pnl.view).get(i) {
                        a.pnl.tile_drag = Some(TileDrag { hwnd: h, from: (x, y), started: false });
                        SetCapture(a.panel);
                    }
                }
                Hit::TileEdit(i) => {
                    if let Some(&h) = a.windows_in(a.pnl.view).get(i) {
                        a.start_tile_rename(h);
                    }
                }
                Hit::TileClose(i) => {
                    if let Some(&h) = a.windows_in(a.pnl.view).get(i) {
                        a.unassign(h, Some(a.pnl.view));
                    }
                }
                Hit::AddTile => a.enter_add(),
                Hit::Expand => a.toggle_full(),
                Hit::Go => {
                    let v = a.pnl.view;
                    a.close_panel();
                    a.switch_to(v);
                }
                Hit::Close => a.close_panel(),
                Hit::Title => {
                    if a.pnl.rename.is_none() {
                        a.start_rename();
                    }
                }
                Hit::Row(i) => {
                    let items = panel::filtered(a);
                    let header = items.get(i).is_some_and(|h| panel::is_header_row(a, *h));
                    if let (Some(&h), Mode::Add { checked, .. }, false) = (items.get(i), &mut a.pnl.mode, header) {
                        if let Some(pos) = checked.iter().position(|x| *x == h) {
                            checked.remove(pos);
                        } else {
                            checked.push(h);
                        }
                    }
                    a.redraw_panel();
                }
                Hit::Confirm => a.confirm_add(),
                Hit::Cancel => {
                    a.pnl.mode = Mode::Tiles;
                    a.pnl.scroll = 0;
                    a.redraw_panel();
                }
                _ => {}
            }
        }
        WM_LBUTTONDBLCLK => {
            let (x, y) = xy(lp);
            match panel::hit(a, x, y) {
                Hit::Tab(i) => {
                    a.set_view(i);
                    a.start_rename();
                }
                // Doble clic en una zona vacía: pantalla completa o vuelta a la vista compacta.
                Hit::Body | Hit::None if matches!(a.pnl.mode, Mode::Tiles) => a.toggle_full(),
                _ => {}
            }
        }
        WM_LBUTTONUP => {
            let Some(d) = a.pnl.tile_drag.take() else { return };
            ReleaseCapture();
            let (x, y) = xy(lp);
            if d.started {
                if let Hit::Tab(t) = panel::hit(a, x, y) {
                    if t != a.pnl.view {
                        a.move_between(d.hwnd, a.pnl.view, t);
                    }
                }
                a.redraw_panel();
            } else if a.tab_state(d.hwnd) == Some(TabState::Closed) {
                a.reopen_tab(d.hwnd);
            } else if a.pnl.full {
                // En pantalla completa el panel lo tapa todo: se va a esa ventana y se cierra.
                let v = a.pnl.view;
                a.last_active[v] = d.hwnd;
                a.close_panel();
                a.switch_to(v);
            } else {
                // Clic en la tesela: enseñar esa ventana; el panel sigue abierto para seguir explorando.
                a.show_window(d.hwnd);
            }
        }
        _ => {}
    }
}

unsafe fn panel_key(a: &mut App, vk: u16) {
    if let Mode::Add { .. } = a.pnl.mode {
        match vk {
            VK_ESCAPE => {
                a.pnl.mode = Mode::Tiles;
                a.pnl.scroll = 0;
                a.redraw_panel();
            }
            VK_RETURN => a.confirm_add(),
            _ => {}
        }
        return;
    }
    let shift = GetKeyState(VK_SHIFT as i32) < 0;
    let digit = match vk {
        0x31..=0x39 => Some((vk - 0x31) as usize),
        v if (VK_NUMPAD1..=VK_NUMPAD9).contains(&v) => Some((v - VK_NUMPAD1) as usize),
        _ => None,
    };
    match (vk, digit) {
        (_, Some(i)) if shift => {
            let target = a.last_foreign;
            a.move_window(target, i);
        }
        (_, Some(i)) => {
            a.close_panel();
            a.switch_to(i);
        }
        (VK_LEFT, _) => a.set_view(a.neighbour_view(false)),
        (VK_RIGHT, _) | (VK_TAB, _) => a.set_view(a.neighbour_view(true)),
        (VK_RETURN, _) => {
            let v = a.pnl.view;
            a.close_panel();
            a.switch_to(v);
        }
        (VK_F2, _) => a.start_rename(),
        (VK_F11, _) => a.toggle_full(),
        (VK_ESCAPE, _) if a.pnl.full => a.toggle_full(),
        (VK_ESCAPE, _) => a.close_panel(),
        _ => {}
    }
}

/// Cuadro de texto nativo: Intro, Esc y pérdida de foco se avisan al panel; se añaden Ctrl+Retroceso
/// (borrar la palabra anterior) y Ctrl+A (seleccionar todo).
unsafe extern "system" fn edit_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let panel = PANEL_HWND.load(Ordering::Relaxed) as HWND;
    match msg {
        WM_KEYDOWN if wp as u16 == VK_RETURN => {
            PostMessageW(panel, WM_EDIT, EDIT_ENTER, 0);
            return 0;
        }
        WM_KEYDOWN if wp as u16 == VK_ESCAPE => {
            PostMessageW(panel, WM_EDIT, EDIT_ESCAPE, 0);
            return 0;
        }
        // Intro y Esc ya tratados: sin pitido.
        WM_CHAR if matches!(wp, 0x0A | 0x0D | 0x1B) => return 0,
        WM_CHAR if wp == 0x7F => {
            delete_word_before_caret(h);
            return 0;
        }
        WM_CHAR if wp == 0x01 => {
            SendMessageW(h, EM_SETSEL, 0, -1);
            return 0;
        }
        WM_KILLFOCUS => {
            PostMessageW(panel, WM_EDIT, EDIT_BLUR, 0);
        }
        _ => {}
    }
    let orig: WNDPROC = std::mem::transmute(EDIT_ORIG_PROC.load(Ordering::Relaxed));
    CallWindowProcW(orig, h, msg, wp, lp)
}

unsafe fn delete_word_before_caret(h: HWND) {
    let (mut start, mut end) = (0u32, 0u32);
    SendMessageW(h, EM_GETSEL, &mut start as *mut u32 as WPARAM, &mut end as *mut u32 as LPARAM);
    if start != end {
        SendMessageW(h, EM_REPLACESEL, 1, wide("").as_ptr() as LPARAM);
        return;
    }
    let text: Vec<u16> = winutil::title(h).encode_utf16().collect();
    let caret = (start as usize).min(text.len());
    let mut before = String::from_utf16_lossy(&text[..caret]);
    delete_word(&mut before);
    let new_start = before.encode_utf16().count();
    SendMessageW(h, EM_SETSEL, new_start, caret as LPARAM);
    SendMessageW(h, EM_REPLACESEL, 1, wide("").as_ptr() as LPARAM);
}

// ---------- Ganchos de eventos ----------

/// Gancho de ratón de bajo nivel (solo con el panel abierto): avisa de los clics fuera del panel y de la píldora.
unsafe extern "system" fn mouse_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 {
        let main = MAIN_HWND.load(Ordering::Relaxed) as HWND;
        match wp as u32 {
            WM_LBUTTONDOWN | WM_RBUTTONDOWN => {
                let pt = (*(lp as *const MSLLHOOKSTRUCT)).pt;
                if !over_own_window(pt) {
                    PostMessageW(main, WM_OUTSIDE, 1, 0);
                }
            }
            WM_LBUTTONUP | WM_RBUTTONUP => {
                let info = &*(lp as *const MSLLHOOKSTRUCT);
                let injected = info.flags & LLMHF_INJECTED != 0;
                // Soltar una pestaña arrancada encima del panel: en vez de dejarla huérfana en una ventana nueva,
                // se cancela el arrastre con Esc (el navegador la devuelve a su sitio) y luego se suelta el botón.
                if wp as u32 == WM_LBUTTONUP && !injected && TORN_TAB_DRAG.load(Ordering::Relaxed) && (over_panel(info.pt) || over_card(info.pt)) {
                    TORN_TAB_DRAG.store(false, Ordering::Relaxed);
                    send_escape_then_release();
                    PostMessageW(main, WM_TAB_DROP, 0, 0);
                    return 1;
                }
                PostMessageW(main, WM_OUTSIDE, 0, 0);
            }
            _ => {}
        }
    }
    CallNextHookEx(null_mut(), code, wp, lp)
}

/// Sobre una tarjeta de la vista general.
unsafe fn over_card(pt: POINT) -> bool {
    let h = WindowFromPoint(pt);
    !h.is_null() && winutil::class_name(GetAncestor(h, GA_ROOT)) == "GestorVentanas.Tarjeta"
}

unsafe fn over_panel(pt: POINT) -> bool {
    let h = PANEL_HWND.load(Ordering::Relaxed) as HWND;
    let mut r: RECT = std::mem::zeroed();
    IsWindowVisible(h) != 0 && GetWindowRect(h, &mut r) != 0 && pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom
}

unsafe fn send_escape_then_release() {
    let key = |up: bool| {
        let mut i: INPUT = std::mem::zeroed();
        i.r#type = INPUT_KEYBOARD;
        i.Anonymous.ki = KEYBDINPUT { wVk: VK_ESCAPE, wScan: 0, dwFlags: if up { KEYEVENTF_KEYUP } else { 0 }, time: 0, dwExtraInfo: 0 };
        i
    };
    let mut release: INPUT = std::mem::zeroed();
    release.r#type = INPUT_MOUSE;
    release.Anonymous.mi = MOUSEINPUT { dx: 0, dy: 0, mouseData: 0, dwFlags: MOUSEEVENTF_LEFTUP, time: 0, dwExtraInfo: 0 };
    let inputs = [key(false), key(true), release];
    SendInput(inputs.len() as u32, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32);
}

unsafe fn over_own_window(pt: POINT) -> bool {
    [&PANEL_HWND, &OVERLAY_HWND].iter().any(|a| {
        let h = a.load(Ordering::Relaxed) as HWND;
        let mut r: RECT = std::mem::zeroed();
        IsWindowVisible(h) != 0
            && GetWindowRect(h, &mut r) != 0
            && pt.x >= r.left
            && pt.x < r.right
            && pt.y >= r.top
            && pt.y < r.bottom
    })
}

/// Pone la píldora por delante de todo lo que también está siempre encima, como la barra de tareas.
unsafe fn raise_overlay() {
    let h = OVERLAY_HWND.load(Ordering::Relaxed) as HWND;
    if !h.is_null() && IsWindowVisible(h) != 0 {
        SetWindowPos(h, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER);
    }
}

unsafe extern "system" fn on_foreground_event(_: HWINEVENTHOOK, _: u32, h: HWND, id_object: i32, _: i32, _: u32, _: u32) {
    // Solo se encola: el estado se toca desde el bucle de mensajes.
    if id_object == OBJID_WINDOW && !h.is_null() {
        PostMessageW(MAIN_HWND.load(Ordering::Relaxed) as HWND, WM_FOREGROUND, h as WPARAM, 0);
    }
}

/// Una ventana se muestra: si es de primer nivel y de otro programa, se avisa para vigilar dónde se abre.
unsafe extern "system" fn on_show_event(_: HWINEVENTHOOK, _: u32, h: HWND, id_object: i32, id_child: i32, _: u32, _: u32) {
    if id_object == OBJID_WINDOW && id_child == CHILDID_SELF as i32 && !h.is_null() && GetAncestor(h, GA_ROOT) == h {
        PostMessageW(MAIN_HWND.load(Ordering::Relaxed) as HWND, WM_NEW_WINDOW, h as WPARAM, 0);
    }
}

unsafe extern "system" fn on_movesize_event(_: HWINEVENTHOOK, event: u32, h: HWND, id_object: i32, _: i32, _: u32, _: u32) {
    if id_object == OBJID_WINDOW && !h.is_null() {
        PostMessageW(MAIN_HWND.load(Ordering::Relaxed) as HWND, WM_MOVESIZE, h as WPARAM, event as LPARAM);
    }
}

// ---------- Arranque ----------

unsafe fn register_class(name: &str, proc_: WNDPROC, inst: HINSTANCE, style: u32) {
    let cls = wide(name);
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style,
        lpfnWndProc: proc_,
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: inst,
        hIcon: null_mut(),
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        hbrBackground: null_mut(),
        lpszMenuName: null(),
        lpszClassName: cls.as_ptr(),
        hIconSm: null_mut(),
    };
    RegisterClassExW(&wc);
}

unsafe fn create(ex: u32, class: &str, style: u32, inst: HINSTANCE) -> HWND {
    let cls = wide(class);
    let title = wide("Gestor de ventanas");
    CreateWindowExW(ex, cls.as_ptr(), title.as_ptr(), style, 0, 0, 0, 0, null_mut(), null_mut(), inst, null())
}

fn main() {
    std::panic::set_hook(Box::new(|info| log(&format!("error interno: {info}"))));
    unsafe {
        // Una sola instancia: si ya hay otra, se le pide que abra el panel.
        let profile = config::profile();
        let mutex_name = wide(&match &profile {
            Some(p) => format!("Local\\GestorVentanas-{p}"),
            None => "Local\\GestorVentanas".to_string(),
        });
        let _mutex = CreateMutexW(null(), 0, mutex_name.as_ptr());
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let other = FindWindowW(wide(MAIN_CLASS).as_ptr(), null());
            if !other.is_null() && profile.is_none() {
                AllowSetForegroundWindow(pid_of(other));
                PostMessageW(other, WM_SHOW_PANEL, 0, 0);
            }
            return;
        }

        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let scale = GetDpiForSystem() as f32 / 96.0;
        let inst = GetModuleHandleW(null());

        register_class(MAIN_CLASS, Some(main_proc), inst, 0);
        register_class("GestorVentanas.Overlay", Some(overlay_proc), inst, 0);
        register_class("GestorVentanas.Panel", Some(panel_proc), inst, CS_DBLCLKS | CS_DROPSHADOW);

        let main = create(0, MAIN_CLASS, 0, inst);
        MAIN_HWND.store(main as isize, Ordering::Relaxed);
        let floating = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_NOACTIVATE;
        let overlay = create(floating, "GestorVentanas.Overlay", WS_POPUP, inst);
        let toast = create(floating | WS_EX_TRANSPARENT, "GestorVentanas.Overlay", WS_POPUP, inst);
        OVERLAY_HWND.store(overlay as isize, Ordering::Relaxed);
        let panel_hwnd = create(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, "GestorVentanas.Panel", WS_POPUP, inst);
        PANEL_HWND.store(panel_hwnd as isize, Ordering::Relaxed);
        let edit = CreateWindowExW(
            0,
            wide("EDIT").as_ptr(),
            wide("").as_ptr(),
            WS_CHILD | ES_AUTOHSCROLL as u32,
            0,
            0,
            0,
            0,
            panel_hwnd,
            null_mut(),
            inst,
            null(),
        );
        SendMessageW(edit, EM_LIMITTEXT, 60, 0);
        EDIT_ORIG_PROC.store(SetWindowLongPtrW(edit, GWLP_WNDPROC, edit_proc as *const () as isize), Ordering::Relaxed);
        EDIT_BRUSH.store(CreateSolidBrush(panel::EDIT_BG) as isize, Ordering::Relaxed);
        ui::round_corners(panel_hwnd);
        let border: u32 = 0x3A3A3A;
        DwmSetWindowAttribute(panel_hwnd, DWMWA_BORDER_COLOR as _, &border as *const u32 as *const _, 4);

        TASKBAR_CREATED.store(RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()), Ordering::Relaxed);

        let (cfg, cfg_err) = config::load_config();
        let mut colors = [0u32; SLOTS];
        for (i, c) in colors.iter_mut().enumerate() {
            *c = cfg.colorref(i);
        }

        // Recuperar asignaciones de una ejecución anterior si las ventanas siguen vivas.
        let saved = config::load_state();
        let own = GetCurrentProcessId();
        // Las pestañas se recuperan aunque su navegador ya no exista (salen cerradas y se pueden reabrir).
        let mut assign: Vec<(isize, usize)> = Vec::new();
        let mut alias: HashMap<isize, String> = HashMap::new();
        let mut tab_tiles: HashMap<isize, TabTile> = HashMap::new();
        let mut next_tab_key: isize = -1;
        for s in &saved.ventanas {
            let h = s.hwnd as HWND;
            let alive = s.hwnd != 0 && IsWindow(h) != 0 && pid_of(h) == s.pid && s.pid != own;
            if s.espacio >= SLOTS {
                continue;
            }
            let key = match &s.pestana {
                Some(p) => {
                    let k = next_tab_key;
                    next_tab_key -= 1;
                    let state = if alive && !p.cerrada { TabState::Background } else { TabState::Closed };
                    let window = if alive { s.hwnd } else { 0 };
                    let favicon = p.icono.as_deref().and_then(|s| favicon::Favicon::decode(s, p.titulo.clone()));
                    tab_tiles.insert(k, TabTile { window, t: Tracked { title: p.titulo.clone(), pos: p.posicion, state }, url: p.url.clone(), favicon });
                    k
                }
                None if alive => s.hwnd,
                None => continue,
            };
            assign.push((key, s.espacio));
            if let Some(a) = &s.alias {
                alias.insert(key, a.clone());
            }
        }
        let current = saved.actual.min(SLOTS - 1);
        // Los espacios con ventanas recuperadas y el actual tienen que estar abiertos.
        let mut cfg = cfg;
        let mut opened = false;
        for w in assign.iter().map(|(_, w)| *w).chain(std::iter::once(current)) {
            if !cfg.espacios[w].activo {
                cfg.espacios[w].activo = true;
                opened = true;
            }
        }
        if opened {
            config::save_config(&cfg);
        }
        let tray_icon = tray::color_icon(colors[current]);
        let app = App {
            cfg,
            colors,
            assign,
            tab_tiles,
            next_tab_key,
            tab_counts: HashMap::new(),
            tabs: tabs::Tabs::new(),
            rebind: None,
            tab_drop: None,
            torn_title: None,
            splits: split::Splits::default(),
            tab_drop_tries: 0,
            new_windows: Vec::new(),
            favicon_at: HashMap::new(),
            last_active: [0; SLOTS],
            last_foreign: 0,
            current,
            main,
            overlay,
            toast,
            panel: panel_hwnd,
            edit,
            pnl: Panel::new(),
            info: HashMap::new(),
            alias,
            scale,
            fonts: ui::fonts(scale),
            toast_text: String::new(),
            toast_color: 0,
            tray_icon,
            overlay_pos: saved.indicador_pos.map(|[x, y]| (x, y)),
            pill_drag: None,
            pill_tracking: false,
            pill_hover_armed: true,
            pill_opened_by_hover: false,
            hover_preview: false,
            hover_left_at: 0,
            mouse_hook: null_mut(),
            drag_hook: false,
            outside_pending: false,
            closed_at: 0,
            fg_history: Vec::new(),
            known_windows: Vec::new(),
            tab_source: None,
            snaps: HashMap::new(),
            ov: overview::Overview::create(inst),
            thumbs: RefCell::new(HashMap::new()),
            compact_rect: None,
            panel_above: false,
            anim: anim::Animator::default(),
        };
        for (h, w) in &app.assign {
            app.paint(*h, *w);
        }
        if profile.is_none() {
            tray::add(main, tray_icon, &app.tooltip());
        }
        APP.with(|a| *a.borrow_mut() = Some(app));

        try_with(|a| {
            if profile.is_none() {
                a.register_hotkeys();
            }
            a.migrate_browser_windows();
            a.refresh_all_tabs();
            a.refresh();
            if let Some(e) = &cfg_err {
                log(e);
                tray::notify(a.main, "Gestor de ventanas", e);
            }
        });
        log("arrancado");

        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
        let hooks = [
            SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, null_mut(), Some(on_foreground_event), 0, 0, flags),
            SetWinEventHook(EVENT_SYSTEM_MOVESIZESTART, EVENT_SYSTEM_MOVESIZEEND, null_mut(), Some(on_movesize_event), 0, 0, flags),
            if profile.is_none() {
                SetWinEventHook(EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW, null_mut(), Some(on_show_event), 0, 0, flags)
            } else {
                null_mut()
            },
        ];

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        for h in hooks {
            UnhookWinEvent(h);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn without_word(start: &str) -> String {
        let mut s = start.to_string();
        delete_word(&mut s);
        s
    }

    #[test]
    fn ctrl_retroceso_borra_la_palabra_anterior() {
        assert_eq!(without_word("PR 493 gestor"), "PR 493 ");
        assert_eq!(without_word("PR 493 "), "PR ");
        assert_eq!(without_word("Revisión"), "");
        assert_eq!(without_word(""), "");
    }
}

#[cfg(test)]
mod torn_tests {
    use super::*;

    fn tab(name: &str) -> tabs::TabInfo {
        tabs::TabInfo { name: name.into(), selected: false, bounds: None }
    }

    #[test]
    fn la_pestana_arrancada_se_encuentra_por_titulo_aunque_lleve_anadidos() {
        let list = [tab("Correo"), tab("Uso de memoria"), tab("Calendario")];
        assert_eq!(find_torn(&list, "Calendario"), Some(2));
        assert_eq!(find_torn(&list, "Calendario - Perfil 1"), Some(2));
        assert_eq!(find_torn(&list, "Otra"), None);
    }
}
