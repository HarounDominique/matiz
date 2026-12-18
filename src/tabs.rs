//! Pestañas de los navegadores (Chrome, Edge, Brave, Firefox) leídas con UI Automation, la misma vía que usan
//! los lectores de pantalla. Solo se lee la barra de pestañas y la barra de direcciones: nunca el contenido de
//! las páginas (los subárboles de documento se saltan).

use std::cell::RefCell;
use std::collections::HashMap;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::Accessibility::*;

#[derive(Clone, Debug, PartialEq)]
pub struct TabInfo {
    pub name: String,
    pub selected: bool,
    /// Rectángulo de la pestaña en la pantalla (izquierda, arriba, derecha, abajo), si se conoce.
    pub bounds: Option<[i32; 4]>,
}

/// Elementos ya localizados de una ventana: la barra de pestañas y la de direcciones.
struct Found {
    strip: IUIAutomationElement,
    address: Option<IUIAutomationElement>,
}

pub struct Tabs {
    uia: IUIAutomation,
    found: RefCell<HashMap<isize, Found>>,
}

/// Clases de ventana de los navegadores con pestañas que se saben leer.
pub fn is_browser_class(class: &str) -> bool {
    matches!(class, "Chrome_WidgetWin_1" | "MozillaWindowClass")
}

impl Tabs {
    /// Arranca COM en este hilo y crea el cliente de UI Automation.
    pub fn new() -> Option<Self> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
            Some(Tabs { uia, found: RefCell::new(HashMap::new()) })
        }
    }

    pub fn forget(&self, h: isize) {
        self.found.borrow_mut().remove(&h);
    }

    /// Recorre la interfaz del navegador (sin entrar en las páginas) hasta dar con la barra de pestañas.
    fn locate(&self, h: isize) -> Option<()> {
        if self.found.borrow().contains_key(&h) {
            return Some(());
        }
        unsafe {
            let root = self.uia.ElementFromHandle(HWND(h as *mut _)).ok()?;
            let walker = self.uia.ControlViewWalker().ok()?;
            let mut queue = std::collections::VecDeque::from([(root, 0u32)]);
            // Barra de direcciones: un cuadro de texto en Chrome y Edge, un cuadro combinado en Firefox.
            let (mut strip, mut address, mut combo) = (None, None, None);
            let firefox = crate::winutil::class_name(h as _) == "MozillaWindowClass";
            let mut visited = 0;
            while let Some((el, depth)) = queue.pop_front() {
                visited += 1;
                if visited > 1500 {
                    break;
                }
                let ct = el.CurrentControlType().unwrap_or_default();
                if ct == UIA_DocumentControlTypeId {
                    continue;
                }
                if ct == UIA_TabControlTypeId && strip.is_none() && self.items_of(&el).is_some_and(|v| !v.is_empty()) {
                    strip = Some(el.clone());
                }
                if ct == UIA_EditControlTypeId && address.is_none() {
                    address = Some(el.clone());
                }
                if ct == UIA_ComboBoxControlTypeId && combo.is_none() {
                    combo = Some(el.clone());
                }
                if strip.is_some() && (address.is_some() || (firefox && combo.is_some())) {
                    break;
                }
                if depth >= 16 {
                    continue;
                }
                let mut child = walker.GetFirstChildElement(&el).ok();
                while let Some(c) = child {
                    child = walker.GetNextSiblingElement(&c).ok();
                    queue.push_back((c, depth + 1));
                }
            }
            let address = if firefox { combo.or(address) } else { address };
            self.found.borrow_mut().insert(h, Found { strip: strip?, address });
            Some(())
        }
    }

    /// Pestañas de una barra, con su nombre y si están seleccionadas, en una sola petición.
    fn items_of(&self, strip: &IUIAutomationElement) -> Option<Vec<(IUIAutomationElement, TabInfo)>> {
        unsafe {
            // La barra tiene pocos elementos: se piden todos y se filtran las pestañas por su tipo ya cacheado.
            let cond = self.uia.CreateTrueCondition().ok()?;
            let cache = self.uia.CreateCacheRequest().ok()?;
            cache.AddProperty(UIA_ControlTypePropertyId).ok()?;
            cache.AddProperty(UIA_NamePropertyId).ok()?;
            cache.AddProperty(UIA_SelectionItemIsSelectedPropertyId).ok()?;
            cache.AddProperty(UIA_BoundingRectanglePropertyId).ok()?;
            let all = strip.FindAllBuildCache(TreeScope_Descendants, &cond, &cache).ok()?;
            let n = all.Length().ok()?;
            let mut out = Vec::with_capacity(n as usize);
            for i in 0..n {
                let el = all.GetElement(i).ok()?;
                if el.CachedControlType().ok() != Some(UIA_TabItemControlTypeId) {
                    continue;
                }
                let name = el.CachedName().map(|b| b.to_string()).unwrap_or_default();
                let selected = el
                    .GetCachedPropertyValue(UIA_SelectionItemIsSelectedPropertyId)
                    .ok()
                    .and_then(|v| bool::try_from(&v).ok())
                    .unwrap_or(false);
                let bounds = el
                    .CachedBoundingRectangle()
                    .ok()
                    .filter(|r| r.right > r.left && r.bottom > r.top)
                    .map(|r| [r.left, r.top, r.right, r.bottom]);
                out.push((el, TabInfo { name: clean_name(&name), selected, bounds }));
            }
            Some(out)
        }
    }

    /// Pestañas de la ventana `h`, o None si no es un navegador que se sepa leer.
    pub fn list(&self, h: isize) -> Option<Vec<TabInfo>> {
        self.locate(h)?;
        let strip = self.found.borrow().get(&h)?.strip.clone();
        match self.items_of(&strip) {
            Some(v) if !v.is_empty() => Some(v.into_iter().map(|(_, t)| t).collect()),
            // La barra cacheada ya no vale (ventana recreada, pantalla completa...): se busca otra vez.
            _ => {
                self.forget(h);
                self.locate(h)?;
                let strip = self.found.borrow().get(&h)?.strip.clone();
                Some(self.items_of(&strip)?.into_iter().map(|(_, t)| t).collect())
            }
        }
    }

    /// Selecciona la pestaña número `index` de la ventana `h`.
    pub fn select(&self, h: isize, index: usize) -> bool {
        if self.locate(h).is_none() {
            return false;
        }
        let Some(strip) = self.found.borrow().get(&h).map(|f| f.strip.clone()) else { return false };
        let Some(items) = self.items_of(&strip) else { return false };
        let Some((el, _)) = items.get(index) else { return false };
        unsafe {
            if let Ok(p) = el.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId) {
                if p.Select().is_ok() {
                    return true;
                }
            }
            if let Ok(p) = el.GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(UIA_LegacyIAccessiblePatternId) {
                return p.DoDefaultAction().is_ok();
            }
        }
        false
    }

    /// Cierra la pestaña número `index` de la ventana `h` con su botón de cerrar.
    pub fn close(&self, h: isize, index: usize) -> bool {
        if self.locate(h).is_none() {
            return false;
        }
        let Some(strip) = self.found.borrow().get(&h).map(|f| f.strip.clone()) else { return false };
        let Some(items) = self.items_of(&strip) else { return false };
        let Some((el, _)) = items.get(index) else { return false };
        unsafe {
            let Ok(cond) = self.uia.CreateTrueCondition() else { return false };
            let Ok(buttons) = el.FindAll(TreeScope_Descendants, &cond) else { return false };
            let n = buttons.Length().unwrap_or(0);
            let mut close = None;
            for i in 0..n {
                let Ok(b) = buttons.GetElement(i) else { continue };
                if b.CurrentControlType().ok() != Some(UIA_ButtonControlTypeId) {
                    continue;
                }
                let name = b.CurrentName().map(|s| s.to_string().to_lowercase()).unwrap_or_default();
                if name.contains("cerrar") || name.contains("close") {
                    close = Some(b);
                }
            }
            let Some(b) = close else { return false };
            b.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId).is_ok_and(|p| p.Invoke().is_ok())
        }
    }

    /// Dirección de la pestaña seleccionada, si la barra de direcciones no se está editando.
    pub fn address(&self, h: isize) -> Option<String> {
        self.locate(h)?;
        let el = self.found.borrow().get(&h)?.address.clone()?;
        unsafe {
            if el.CurrentHasKeyboardFocus().is_ok_and(|f| f.as_bool()) {
                return None;
            }
            let value = el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId).ok()?;
            let s: String = value.CurrentValue().ok()?.to_string();
            looks_like_url(&s).then_some(s)
        }
    }
}

/// Algunos navegadores añaden al nombre de la pestaña su estado («- Reproduciendo audio», «- Uso de memoria…»).
fn clean_name(name: &str) -> String {
    let mut s = name.trim();
    // Chrome en español: «Uso de memoria de <título>: 16,8 MB»; en inglés: «<título> - Memory usage - 16.8 MB».
    if let Some(rest) = s.strip_prefix("Uso de memoria de ") {
        if let Some(i) = rest.rfind(": ") {
            s = &rest[..i];
        }
    }
    if let Some(i) = s.find(" - Memory usage - ") {
        s = &s[..i];
    }
    for suffix in [
        " - Reproduciendo audio",
        " - Audio playing",
        " - Silenciado",
        " - Audio muted",
        " - Fallo de red",
        " - Network error",
        " - Usando la cámara",
        " - Usando el micrófono",
        " - Grabando",
        " - Pestaña inactiva",
        " - Inactive tab",
    ] {
        if let Some(t) = s.strip_suffix(suffix) {
            s = t;
        }
    }
    s.trim().to_string()
}

fn looks_like_url(s: &str) -> bool {
    let s = s.trim();
    !s.is_empty() && !s.contains(' ') && (s.contains("://") || s.contains('.') || s.starts_with("localhost"))
}

// ---------- Seguimiento de las pestañas guardadas ----------

/// Estado de una pestaña guardada en un espacio.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabState {
    Selected,
    Background,
    Closed,
}

/// Lo que se recuerda de una pestaña: su título y su posición la última vez que se vio.
#[derive(Clone, Debug)]
pub struct Tracked {
    pub title: String,
    pub pos: usize,
    pub state: TabState,
}

/// Empareja las pestañas guardadas de una ventana con las que tiene ahora. Primero por título (la más cercana a
/// su posición anterior); después, si el número de pestañas no ha cambiado, por posición (la página cambió de
/// título sin cerrarse). Lo que queda sin pareja está cerrado. Las cerradas también se emparejan por título: si
/// se reabre la pestaña, revive.
pub fn reconcile(tracked: &mut [&mut Tracked], now: &[TabInfo], previous_count: Option<usize>) {
    let mut taken = vec![false; now.len()];
    let mut matched = vec![None; tracked.len()];
    // Las abiertas eligen antes que las cerradas.
    let mut order: Vec<usize> = (0..tracked.len()).collect();
    order.sort_by_key(|i| tracked[*i].state == TabState::Closed);
    for &i in &order {
        let best = now
            .iter()
            .enumerate()
            .filter(|(j, t)| !taken[*j] && t.name == tracked[i].title)
            .min_by_key(|(j, _)| j.abs_diff(tracked[i].pos))
            .map(|(j, _)| j);
        if let Some(j) = best {
            taken[j] = true;
            matched[i] = Some(j);
        }
    }
    // Título con añadidos del navegador que no se han sabido quitar: basta con que uno contenga al otro.
    for &i in &order {
        if matched[i].is_some() || tracked[i].title.is_empty() {
            continue;
        }
        let t = &tracked[i].title;
        let best = now
            .iter()
            .enumerate()
            .filter(|(j, n)| !taken[*j] && !n.name.is_empty() && (n.name.contains(t.as_str()) || t.contains(n.name.as_str())))
            .min_by_key(|(j, _)| j.abs_diff(tracked[i].pos))
            .map(|(j, _)| j);
        if let Some(j) = best {
            taken[j] = true;
            matched[i] = Some(j);
        }
    }
    if previous_count == Some(now.len()) {
        for &i in &order {
            let t = &tracked[i];
            if matched[i].is_none() && t.state != TabState::Closed && t.pos < now.len() && !taken[t.pos] {
                taken[t.pos] = true;
                matched[i] = Some(t.pos);
            }
        }
    }
    for (i, t) in tracked.iter_mut().enumerate() {
        match matched[i] {
            Some(j) => {
                t.title = now[j].name.clone();
                t.pos = j;
                t.state = if now[j].selected { TabState::Selected } else { TabState::Background };
            }
            None => t.state = TabState::Closed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(name: &str, selected: bool) -> TabInfo {
        TabInfo { name: name.into(), selected, bounds: None }
    }

    fn tracked(title: &str, pos: usize) -> Tracked {
        Tracked { title: title.into(), pos, state: TabState::Background }
    }

    #[test]
    fn cerrar_una_pestana_la_marca_cerrada_aunque_las_demas_se_desplacen() {
        let mut a = tracked("Correo", 1);
        let mut b = tracked("Docs", 2);
        reconcile(&mut [&mut a, &mut b], &[tab("Inicio", true), tab("Docs", false)], Some(3));
        assert_eq!(a.state, TabState::Closed);
        assert_eq!((b.state, b.pos), (TabState::Background, 1));
    }

    #[test]
    fn cambiar_de_titulo_sin_cerrar_sigue_por_posicion() {
        let mut a = tracked("(3) Correo", 1);
        reconcile(&mut [&mut a], &[tab("Inicio", false), tab("(4) Correo", true)], Some(2));
        assert_eq!((a.state, a.title.as_str()), (TabState::Selected, "(4) Correo"));
    }

    #[test]
    fn reabrir_la_pestana_la_revive() {
        let mut a = Tracked { title: "Docs".into(), pos: 1, state: TabState::Closed };
        reconcile(&mut [&mut a], &[tab("Inicio", false), tab("Docs", true)], Some(1));
        assert_eq!(a.state, TabState::Selected);
    }

    #[test]
    fn limpia_los_anadidos_de_chrome() {
        assert_eq!(clean_name("Uso de memoria de Prueba Uno: 16,8 MB"), "Prueba Uno");
        assert_eq!(clean_name("Inbox - Memory usage - 80 MB"), "Inbox");
        assert_eq!(clean_name("Música - Reproduciendo audio"), "Música");
    }

    #[test]
    fn titulos_repetidos_se_reparten_por_cercania() {
        let mut a = tracked("Nueva pestaña", 0);
        let mut b = tracked("Nueva pestaña", 2);
        reconcile(&mut [&mut a, &mut b], &[tab("Nueva pestaña", false), tab("X", false), tab("Nueva pestaña", true)], Some(3));
        assert_eq!((a.pos, b.pos), (0, 2));
    }

    /// Cierra en la ventana GV_HWND la pestaña llamada GV_CLOSE con su botón (prueba manual).
    #[test]
    #[ignore]
    fn cerrar_pestana_de_prueba() {
        let h: isize = std::env::var("GV_HWND").unwrap().parse().unwrap();
        let name = std::env::var("GV_CLOSE").unwrap();
        let tabs = Tabs::new().unwrap();
        tabs.locate(h).unwrap();
        let strip = tabs.found.borrow().get(&h).unwrap().strip.clone();
        let items = tabs.items_of(&strip).unwrap();
        let (el, _) = items.iter().find(|(_, t)| t.name == name).expect("no está");
        unsafe {
            let cond = tabs.uia.CreateTrueCondition().unwrap();
            let all = el.FindAll(TreeScope_Descendants, &cond).unwrap();
            for i in 0..all.Length().unwrap() {
                let c = all.GetElement(i).unwrap();
                if c.CurrentControlType().unwrap() == UIA_ButtonControlTypeId {
                    let inv: IUIAutomationInvokePattern = c.GetCurrentPatternAs(UIA_InvokePatternId).unwrap();
                    inv.Invoke().unwrap();
                    println!("cerrada");
                    return;
                }
            }
        }
        panic!("sin botón");
    }

    /// Vuelca los tipos y nombres de la interfaz de GV_HWND fuera de los documentos (diagnóstico).
    #[test]
    #[ignore]
    fn volcar_arbol() {
        let h: isize = std::env::var("GV_HWND").unwrap().parse().unwrap();
        let tabs = Tabs::new().unwrap();
        unsafe {
            let root = tabs.uia.ElementFromHandle(HWND(h as *mut _)).unwrap();
            let walker = tabs.uia.RawViewWalker().unwrap();
            let mut stack = vec![(root, 0u32)];
            let mut n = 0;
            while let Some((el, d)) = stack.pop() {
                n += 1;
                let ct = el.CurrentControlType().unwrap_or_default();
                let name = el.CurrentName().map(|b| b.to_string()).unwrap_or_default();
                if d <= 14 {
                    println!("{}{} {}", "  ".repeat(d as usize), ct.0, name.chars().take(40).collect::<String>());
                }
                if ct == UIA_DocumentControlTypeId || d > 14 || n > 400 {
                    continue;
                }
                let mut kids = Vec::new();
                let mut c = walker.GetFirstChildElement(&el).ok();
                while let Some(x) = c {
                    c = walker.GetNextSiblingElement(&x).ok();
                    kids.push((x, d + 1));
                }
                kids.reverse();
                stack.extend(kids);
            }
        }
    }

    /// Lee las pestañas de la ventana del entorno GV_HWND (prueba manual con un navegador de prueba).
    #[test]
    #[ignore]
    fn leer_pestanas_de_una_ventana() {
        let h: isize = std::env::var("GV_HWND").unwrap().parse().unwrap();
        let tabs = Tabs::new().unwrap();
        let t0 = std::time::Instant::now();
        let list = tabs.list(h);
        let t1 = t0.elapsed();
        let list2 = tabs.list(h);
        println!("primera {:?}, segunda {:?}", t1, t0.elapsed() - t1);
        println!("{list:?}");
        assert_eq!(list, list2);
        println!("direccion {:?}", tabs.address(h));
        if let Ok(i) = std::env::var("GV_SELECT") {
            println!("seleccionar {}", tabs.select(h, i.parse().unwrap()));
        }
    }
}
