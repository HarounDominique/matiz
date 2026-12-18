//! Separación temporal de pestañas: al abrir un espacio con varias pestañas de una misma ventana del navegador,
//! cada una pasa a su propia ventana para poder verlas todas a la vez en el mosaico; al salir del espacio vuelven
//! como pestañas a su ventana de origen.
//!
//! El navegador no deja mover una pestaña a otra ventana desde fuera: se abre su dirección en una ventana nueva y
//! se cierra la original (y al revés al volver). El estado de la página (formularios, posición) no viaja.

use crate::*;
use windows_sys::Win32::System::Threading::Sleep;

/// Una pestaña sacada a su propia ventana.
pub struct Split {
    pub tile: isize,
    /// Ventana de la que salió y a la que vuelve.
    pub home: isize,
    /// Ventana propia, cuando ya ha aparecido.
    pub temp: Option<isize>,
    pub space: usize,
    /// Posición que tenía en su ventana, para volver en el mismo orden.
    pub pos: usize,
}

/// Separaciones en curso y espera de sus ventanas.
#[derive(Default)]
pub struct Splits {
    pub list: Vec<Split>,
    /// Ventanas que ya existían al lanzar las nuevas (las nuevas son las demás).
    before: Vec<isize>,
    /// Hasta cuándo se esperan ventanas nuevas antes de repartir con lo que haya.
    deadline: u64,
}

impl Splits {
    pub fn waiting(&self) -> bool {
        self.list.iter().any(|s| s.temp.is_none())
    }
}

/// Título de una ventana de navegador sin el nombre del navegador del final.
pub fn page_title(h: isize) -> String {
    let title = unsafe { winutil::title(h as HWND) };
    title.rsplit_once(" - ").or_else(|| title.rsplit_once(" — ")).map_or(title.as_str(), |(n, _)| n).trim().to_string()
}

fn same_page(a: &str, b: &str) -> bool {
    !a.is_empty() && !b.is_empty() && (a == b || a.starts_with(b) || b.starts_with(a))
}

impl App {
    /// Saca a ventanas propias las pestañas del espacio `w` que comparten ventana (salvo una por ventana).
    pub fn split_space(&mut self, w: usize) {
        if !self.cfg.separar_pestanas || !self.cfg.organizar_al_cambiar || self.tabs.is_none() {
            return;
        }
        // Pestañas abiertas del espacio, agrupadas por su ventana.
        let mut groups: Vec<(isize, Vec<isize>)> = Vec::new();
        for k in self.windows_in(w) {
            if k > 0 || self.tab_state(k) == Some(TabState::Closed) {
                continue;
            }
            let Some(h) = self.tile_live_window(k) else { continue };
            match groups.iter_mut().find(|(x, _)| *x == h) {
                Some((_, ks)) => ks.push(k),
                None => groups.push((h, vec![k])),
            }
        }
        let mut launched = false;
        for (home, mut ks) in groups {
            if ks.len() < 2 {
                continue;
            }
            self.refresh_tabs(home);
            let Some(exe) = (unsafe { winutil::exe_path(pid_of(home as HWND)) }) else { continue };
            let firefox = exe.to_ascii_lowercase().ends_with("firefox.exe");
            let profile = if firefox { String::new() } else { unsafe { winutil::browser_profile_args(pid_of(home as HWND)) } };
            // Se queda en su ventana la seleccionada (o la primera); las demás, de la última a la primera para que
            // al cerrarlas no cambien las posiciones de las que faltan.
            let keep = ks.iter().position(|k| self.tab_state(*k) == Some(TabState::Selected)).unwrap_or(0);
            ks.remove(keep);
            ks.sort_by_key(|k| std::cmp::Reverse(self.tab_tiles.get(k).map_or(0, |t| t.t.pos)));
            if !launched {
                self.splits.before = unsafe { app_windows() };
                launched = true;
            }
            for k in ks {
                let Some(pos) = self.tab_tiles.get(&k).map(|t| t.t.pos) else { continue };
                let Some(url) = self.tab_url(home, k, pos) else { continue };
                let args = if firefox { format!("-new-window \"{url}\"") } else { format!("{profile}--new-window \"{url}\"") };
                unsafe {
                    // Con su ventana delante, la ventana nueva sale en el mismo perfil del navegador.
                    winutil::force_foreground(home as HWND);
                    ShellExecuteW(null_mut(), wide("open").as_ptr(), wide(&exe).as_ptr(), wide(&args).as_ptr(), null(), SW_SHOWNORMAL);
                }
                if self.tabs.as_ref().is_some_and(|t| t.close(home, pos)) {
                    if let Some(t) = self.tab_tiles.get_mut(&k) {
                        // Hasta que aparezca su ventana no es de ninguna (que no se marque como cerrada).
                        t.window = 0;
                    }
                    self.splits.list.push(Split { tile: k, home, temp: None, space: w, pos });
                }
            }
        }
        if launched && self.splits.waiting() {
            self.splits.deadline = unsafe { GetTickCount64() } + 6000;
            unsafe { SetTimer(self.main, TIMER_SPLIT, 200, None) };
        }
    }

    /// Dirección de una pestaña: la guardada, o seleccionándola y leyendo la barra de direcciones.
    fn tab_url(&mut self, home: isize, k: isize, pos: usize) -> Option<String> {
        let tabs = self.tabs.as_ref()?;
        let title = self.tab_tiles.get(&k)?.t.title.clone();
        tabs.select(home, pos);
        // Hasta que la ventana enseña esa pestaña, la barra de direcciones aún tiene la anterior.
        for _ in 0..20 {
            unsafe { Sleep(50) };
            if !same_page(&page_title(home), &title) {
                continue;
            }
            if let Some(url) = tabs.address(home).as_deref().and_then(safe_url) {
                if let Some(t) = self.tab_tiles.get_mut(&k) {
                    t.url = Some(url.clone());
                }
                return Some(url);
            }
        }
        self.tab_tiles.get(&k).and_then(|t| t.url.as_deref()).and_then(safe_url)
    }

    /// Mientras se esperan las ventanas nuevas: se emparejan por título y, al tenerlas todas, se reparte.
    pub fn on_split_tick(&mut self) {
        let now = unsafe { GetTickCount64() };
        let fresh: Vec<isize> = unsafe { app_windows() }
            .into_iter()
            .filter(|h| !self.splits.before.contains(h) && !self.splits.list.iter().any(|s| s.temp == Some(*h)))
            .filter(|h| tabs::is_browser_class(&unsafe { winutil::class_name(*h as HWND) }))
            .collect();
        let late = now > self.splits.deadline;
        for h in fresh {
            let page = page_title(h);
            let pid = unsafe { pid_of(h as HWND) };
            let pending = |s: &Split, tiles: &HashMap<isize, TabTile>| {
                s.temp.is_none() && IsWindowAlive(s.home) && unsafe { pid_of(s.home as HWND) } == pid && tiles.contains_key(&s.tile)
            };
            let by_title = self
                .splits
                .list
                .iter()
                .position(|s| pending(s, &self.tab_tiles) && same_page(&self.tab_tiles[&s.tile].t.title, &page));
            let i = by_title.or_else(|| if late { self.splits.list.iter().position(|s| pending(s, &self.tab_tiles)) } else { None });
            if let Some(i) = i {
                self.splits.list[i].temp = Some(h);
                let k = self.splits.list[i].tile;
                if let Some(t) = self.tab_tiles.get_mut(&k) {
                    t.window = h;
                    t.t.pos = 0;
                    t.t.state = TabState::Selected;
                }
                self.paint(k, self.splits.list[i].space);
            }
        }
        if !self.splits.waiting() || late {
            unsafe { KillTimer(self.main, TIMER_SPLIT) };
            // Las que no aparecieron se olvidan: su pestaña queda cerrada con su dirección, para reabrirla.
            self.splits.list.retain(|s| s.temp.is_some());
            if let Some(s) = self.splits.list.first() {
                if s.space == self.current {
                    self.tile_space(self.current);
                }
            }
            self.save();
        }
    }

    /// Devuelve a su ventana de origen las pestañas separadas de espacios que no son `keep`.
    pub fn unsplit(&mut self, keep: Option<usize>) {
        if self.splits.list.is_empty() {
            return;
        }
        unsafe { KillTimer(self.main, TIMER_SPLIT) };
        let (back, stay): (Vec<Split>, Vec<Split>) = std::mem::take(&mut self.splits.list).into_iter().partition(|s| Some(s.space) != keep);
        self.splits.list = stay;
        // Se reabren en el orden que tenían (cada una entra al final de la ventana).
        let mut back = back;
        back.sort_by_key(|s| (s.home, s.pos));
        for s in back {
            let Some(temp) = s.temp else { continue };
            if !IsWindowAlive(temp) || !IsWindowAlive(s.home) {
                continue;
            }
            // Si en su ventana propia se abrieron más pestañas, la ventana se queda como está.
            let count = self.tabs.as_ref().and_then(|t| t.list(temp)).map_or(1, |l| l.len());
            if count != 1 {
                continue;
            }
            let url = self.tabs.as_ref().and_then(|t| t.address(temp)).as_deref().and_then(safe_url);
            let url = url.or_else(|| self.tab_tiles.get(&s.tile).and_then(|t| t.url.as_deref()).and_then(safe_url));
            let Some(url) = url else { continue };
            let Some(exe) = (unsafe { winutil::exe_path(pid_of(s.home as HWND)) }) else { continue };
            let firefox = exe.to_ascii_lowercase().ends_with("firefox.exe");
            let profile = if firefox { String::new() } else { unsafe { winutil::browser_profile_args(pid_of(s.home as HWND)) } };
            let args = if firefox { format!("-new-tab \"{url}\"") } else { format!("{profile}\"{url}\"") };
            unsafe {
                // Con su ventana delante, el navegador abre la dirección como pestaña nueva de esa ventana.
                winutil::force_foreground(s.home as HWND);
                ShellExecuteW(null_mut(), wide("open").as_ptr(), wide(&exe).as_ptr(), wide(&args).as_ptr(), null(), SW_SHOWNORMAL);
                Sleep(150);
                PostMessageW(temp as HWND, WM_CLOSE, 0, 0);
            }
            if let Some(t) = self.tab_tiles.get_mut(&s.tile) {
                t.window = s.home;
                t.url = Some(url);
                t.t.state = TabState::Background;
            }
        }
    }
}

#[allow(non_snake_case)]
fn IsWindowAlive(h: isize) -> bool {
    h != 0 && unsafe { IsWindow(h as HWND) != 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn el_titulo_de_la_ventana_casa_con_la_pestana_aunque_lleve_anadidos() {
        assert!(same_page("Correo", "Correo"));
        assert!(same_page("Correo - Perfil 1", "Correo"));
        assert!(!same_page("Correo", "Calendario"));
        assert!(!same_page("", "Correo"));
    }
}
