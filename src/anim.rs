//! Animaciones de aparición y cierre: fundido con un pequeño desplazamiento.
//!
//! Mientras dura, la ventana es «en capas» (WS_EX_LAYERED) para poder cambiar su opacidad; al terminar se le quita,
//! salvo que siempre lo fuera (el fondo de la vista general), para que vuelvan las esquinas y miniaturas de DWM.

use std::ptr::null_mut;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::{RedrawWindow, RDW_ALLCHILDREN, RDW_FRAME, RDW_INVALIDATE};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum End {
    /// Se queda visible y opaca (se le quita WS_EX_LAYERED).
    Show,
    /// Se queda visible con la opacidad final (ventanas que siempre son en capas).
    Stay,
    /// Se oculta.
    Hide,
}

pub struct Anim {
    pub hwnd: HWND,
    start: u64,
    delay: u64,
    dur: u64,
    from_alpha: u8,
    to_alpha: u8,
    /// Posición final y desplazamiento inicial (dx, dy).
    pos: (i32, i32),
    offset: (i32, i32),
    pub end: End,
    /// La ventana ya era en capas antes de empezar.
    was_layered: bool,
}

/// Desaceleración suave (entrada) y aceleración (salida).
fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

fn ease_in(t: f32) -> f32 {
    t * t * t
}

#[derive(Default)]
pub struct Animator {
    pub list: Vec<Anim>,
}

impl Animator {
    /// Empieza a animar `h` (sustituye cualquier animación suya en curso). `pos` es su posición final en pantalla;
    /// `offset`, cuánto se desplaza durante la animación (al aparecer, desde dónde viene; al irse, hacia dónde va).
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn start(&mut self, h: HWND, from_alpha: u8, to_alpha: u8, pos: (i32, i32), offset: (i32, i32), dur: u64, delay: u64, end: End) {
        let previous = self.list.iter().position(|a| a.hwnd == h).map(|i| self.list.remove(i));
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
        let was_layered = previous.as_ref().map_or(ex & WS_EX_LAYERED != 0, |p| p.was_layered);
        if ex & WS_EX_LAYERED == 0 {
            SetWindowLongPtrW(h, GWL_EXSTYLE, (ex | WS_EX_LAYERED) as isize);
        }
        SetLayeredWindowAttributes(h, 0, from_alpha, LWA_ALPHA);
        let appearing = to_alpha > from_alpha;
        let (x, y) = if appearing { (pos.0 + offset.0, pos.1 + offset.1) } else { pos };
        SetWindowPos(h, null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        self.list.push(Anim { hwnd: h, start: GetTickCount64(), delay, dur: dur.max(1), from_alpha, to_alpha, pos, offset, end, was_layered });
    }

    pub fn running(&self, h: HWND) -> bool {
        self.list.iter().any(|a| a.hwnd == h)
    }

    /// La ventana se está ocultando (ya no cuenta como abierta).
    pub fn hiding(&self, h: HWND) -> bool {
        self.list.iter().any(|a| a.hwnd == h && a.end == End::Hide)
    }

    /// Avanza todas las animaciones; devuelve las ventanas que han terminado (con cómo terminaron).
    pub unsafe fn tick(&mut self) -> Vec<(HWND, End)> {
        let now = GetTickCount64();
        let mut done = Vec::new();
        self.list.retain(|a| {
            if now < a.start + a.delay {
                return true;
            }
            let t = ((now - a.start - a.delay) as f32 / a.dur as f32).min(1.0);
            let appearing = a.to_alpha > a.from_alpha;
            let k = if appearing { ease_out(t) } else { ease_in(t) };
            let alpha = (a.from_alpha as f32 + (a.to_alpha as f32 - a.from_alpha as f32) * k).round() as u8;
            // Al aparecer, el desplazamiento va de `offset` a 0; al irse, de 0 a `offset`.
            let m = if appearing { 1.0 - k } else { k };
            let (x, y) = (a.pos.0 + (a.offset.0 as f32 * m).round() as i32, a.pos.1 + (a.offset.1 as f32 * m).round() as i32);
            SetLayeredWindowAttributes(a.hwnd, 0, alpha, LWA_ALPHA);
            SetWindowPos(a.hwnd, null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            if t < 1.0 {
                return true;
            }
            match a.end {
                End::Hide => {
                    ShowWindow(a.hwnd, SW_HIDE);
                    SetWindowPos(a.hwnd, null_mut(), a.pos.0, a.pos.1, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                    SetLayeredWindowAttributes(a.hwnd, 0, 255, LWA_ALPHA);
                }
                End::Show => {}
                End::Stay => {}
            }
            if !a.was_layered && a.end != End::Stay {
                let ex = GetWindowLongPtrW(a.hwnd, GWL_EXSTYLE) as u32;
                SetWindowLongPtrW(a.hwnd, GWL_EXSTYLE, (ex & !WS_EX_LAYERED) as isize);
                if a.end == End::Show {
                    RedrawWindow(a.hwnd, std::ptr::null(), null_mut(), RDW_INVALIDATE | RDW_FRAME | RDW_ALLCHILDREN);
                }
            }
            done.push((a.hwnd, a.end));
            false
        });
        done
    }

    /// Termina ya la animación de `h` (si se oculta, queda oculta).
    pub unsafe fn finish(&mut self, h: HWND) {
        for a in self.list.iter_mut().filter(|a| a.hwnd == h) {
            a.delay = 0;
            a.dur = 1;
            a.start = 0;
        }
        self.tick();
    }
}
