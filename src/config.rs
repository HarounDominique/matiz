//! Configuración (editable por el usuario) y estado (asignaciones vivas) en %APPDATA%\gestor-ventanas.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

pub const SLOTS: usize = 9;

const PALETTE: [&str; SLOTS] = [
    "#3B82F6", "#F97316", "#22C55E", "#A855F7", "#EF4444", "#14B8A6", "#EAB308", "#EC4899", "#64748B",
];

#[derive(Serialize, Deserialize, Clone)]
pub struct Workspace {
    pub nombre: String,
    pub color: String,
    /// El usuario lo ha abierto (sale en el panel). Los cerrados guardan nombre y color para la próxima vez.
    #[serde(default)]
    pub activo: bool,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Config {
    pub espacios: Vec<Workspace>,
    /// Modificadores para cambiar de espacio (+1..9) y abrir el selector (+Espacio).
    pub atajo_cambiar: String,
    /// Modificadores para mover la ventana activa a un espacio (+1..9) o sacarla (+0).
    pub atajo_mover: String,
    /// Al cambiar de espacio, minimizar también las ventanas sin espacio.
    pub minimizar_sin_asignar: bool,
    /// Pintar la barra de título con el color del espacio (solo apps con barra estándar).
    pub colorear_barra_titulo: bool,
    /// Posición inicial del indicador (luego se arrastra): abajo-derecha (por defecto), abajo-centro, abajo-izquierda,
    /// arriba-centro, arriba-izquierda, arriba-derecha u oculto.
    pub indicador: String,
    /// Milisegundos con el cursor quieto sobre la píldora para abrir el panel; 0 = solo con clic.
    pub abrir_al_pasar_ms: u32,
    /// Al cambiar de espacio, sus ventanas se reparten por los monitores en mosaico.
    pub organizar_al_cambiar: bool,
    /// Al abrir un espacio, sus pestañas que comparten ventana pasan a ventanas propias mientras se está en él.
    pub separar_pestanas: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            espacios: (0..SLOTS)
                .map(|i| Workspace { nombre: format!("Espacio {}", i + 1), color: PALETTE[i].into(), activo: i == 0 })
                .collect(),
            atajo_cambiar: "Alt+Shift".into(),
            atajo_mover: "Win+Alt+Shift".into(),
            minimizar_sin_asignar: false,
            colorear_barra_titulo: false,
            indicador: "abajo-derecha".into(),
            abrir_al_pasar_ms: 500,
            organizar_al_cambiar: true,
            separar_pestanas: true,
        }
    }
}

impl Config {
    fn normalize(mut self) -> Self {
        self.espacios.truncate(SLOTS);
        while self.espacios.len() < SLOTS {
            let i = self.espacios.len();
            self.espacios.push(Workspace { nombre: format!("Espacio {}", i + 1), color: PALETTE[i].into(), activo: false });
        }
        for (i, w) in self.espacios.iter_mut().enumerate() {
            if parse_color(&w.color).is_none() {
                w.color = PALETTE[i].into();
            }
            if w.nombre.trim().is_empty() {
                w.nombre = format!("Espacio {}", i + 1);
            }
        }
        if !self.espacios.iter().any(|w| w.activo) {
            self.espacios[0].activo = true;
        }
        self
    }

    /// Espacios abiertos, en orden de número.
    pub fn active(&self) -> Vec<usize> {
        (0..SLOTS).filter(|i| self.espacios[*i].activo).collect()
    }

    pub fn colorref(&self, i: usize) -> u32 {
        parse_color(&self.espacios[i].color).unwrap_or(0x808080)
    }
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Saved {
    pub actual: usize,
    pub ventanas: Vec<SavedWindow>,
    pub indicador_pos: Option<[i32; 2]>,
}

#[derive(Serialize, Deserialize)]
pub struct SavedWindow {
    pub hwnd: isize,
    pub pid: u32,
    pub espacio: usize,
    /// Título propio que el usuario le ha puesto en el panel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    /// Si es una pestaña de navegador (y no la ventana entera): cómo reconocerla y reabrirla.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pestana: Option<SavedTab>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SavedTab {
    pub titulo: String,
    pub posicion: usize,
    #[serde(default)]
    pub cerrada: bool,
    /// Dirección de la página, para poder reabrirla si se cierra.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Icono de la pestaña recortado del navegador («tamaño:base64» de los píxeles).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icono: Option<String>,
}

/// Perfil de pruebas (variable GV_PERFIL): otra carpeta de datos y otra instancia, sin bandeja ni atajos.
pub fn profile() -> Option<String> {
    std::env::var("GV_PERFIL").ok().filter(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
}

pub fn dir() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let d = match profile() {
        Some(p) => base.join(format!("gestor-ventanas-{p}")),
        None => base.join("gestor-ventanas"),
    };
    let _ = fs::create_dir_all(&d);
    d
}

pub fn config_path() -> PathBuf {
    dir().join("config.json")
}

fn state_path() -> PathBuf {
    dir().join("estado.json")
}

/// Devuelve la configuración y, si el fichero no se pudo leer, el error (sin sobrescribirlo).
pub fn load_config() -> (Config, Option<String>) {
    let path = config_path();
    match fs::read_to_string(&path) {
        Ok(text) => match serde_json::from_str::<Config>(&text) {
            Ok(c) => (c.normalize(), None),
            Err(e) => (Config::default(), Some(format!("config.json no válido: {e}"))),
        },
        Err(_) => {
            let c = Config::default();
            save_config(&c);
            (c, None)
        }
    }
}

pub fn save_config(c: &Config) {
    write_atomic(&config_path(), &serde_json::to_string_pretty(c).unwrap_or_default());
}

pub fn load_state() -> Saved {
    fs::read_to_string(state_path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

pub fn save_state(s: &Saved) {
    write_atomic(&state_path(), &serde_json::to_string(s).unwrap_or_default());
}

fn write_atomic(path: &PathBuf, text: &str) {
    let tmp = path.with_extension("tmp");
    if fs::write(&tmp, text).is_ok() {
        let _ = fs::rename(&tmp, path);
    }
}

/// "#RRGGBB" → COLORREF (0x00BBGGRR).
pub fn parse_color(s: &str) -> Option<u32> {
    let h = s.trim().strip_prefix('#')?;
    if h.len() != 6 {
        return None;
    }
    let v = u32::from_str_radix(h, 16).ok()?;
    let (r, g, b) = ((v >> 16) & 0xFF, (v >> 8) & 0xFF, v & 0xFF);
    Some(r | (g << 8) | (b << 16))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_hex_a_colorref() {
        assert_eq!(parse_color("#3B82F6"), Some(0xF6823B));
        assert_eq!(parse_color(" #ffffff "), Some(0xFFFFFF));
        assert_eq!(parse_color("3B82F6"), None);
        assert_eq!(parse_color("#12345"), None);
        assert_eq!(parse_color("#GGGGGG"), None);
    }

    #[test]
    fn normalizar_completa_y_corrige() {
        let c: Config = serde_json::from_str(r##"{"espacios":[{"nombre":"  ","color":"rojo"},{"nombre":"PR 493","color":"#000000"}]}"##).unwrap();
        let c = c.normalize();
        assert_eq!(c.espacios.len(), SLOTS);
        assert_eq!(c.espacios[0].nombre, "Espacio 1");
        assert_eq!(c.espacios[0].color, PALETTE[0]);
        assert_eq!(c.espacios[1].nombre, "PR 493");
        assert_eq!(c.atajo_cambiar, "Alt+Shift");
        // Ninguno abierto en el fichero: se abre el primero.
        assert_eq!(c.active(), vec![0]);
    }

    #[test]
    fn por_defecto_solo_el_primero_abierto() {
        assert_eq!(Config::default().active(), vec![0]);
    }

    #[test]
    fn normalizar_recorta_sobrantes() {
        let mut c = Config::default();
        c.espacios.extend(c.espacios.clone());
        assert_eq!(c.normalize().espacios.len(), SLOTS);
    }
}
