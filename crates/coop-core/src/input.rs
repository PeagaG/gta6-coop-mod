//! Leitura unificada e segura de Controle (Xbox / PlayStation via XInput) + Teclado Win32.
//!
//! Carrega `xinput1_4.dll` (ou `xinput9_1_0.dll`) dinamicamente em tempo de execucao
//! sem adicionar dependencia de linkagem, com suporte completo a:
//! - Botoes digitais (`D-Pad`, `A/B/X/Y`, `LB/RB`, `Back/Start`)
//! - Analogico esquerdo (`thumb_lx`, `thumb_ly`) com deadzone e auto-repeat suave para menus
//! - Carona natural (`Y`/`Triangulo`), Coleta (`X`/`Quadrado`), Menu (`LB+RB` ou `RB+D-Pad Baixo`),
//!   e Ocultar Overlay (`LB+Back` ou tecla `Home`).

use std::ffi::{CStr, c_char, c_void};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

pub const XINPUT_GAMEPAD_DPAD_UP: u16 = 0x0001;
pub const XINPUT_GAMEPAD_DPAD_DOWN: u16 = 0x0002;
pub const XINPUT_GAMEPAD_DPAD_LEFT: u16 = 0x0004;
pub const XINPUT_GAMEPAD_DPAD_RIGHT: u16 = 0x0008;
pub const XINPUT_GAMEPAD_BACK: u16 = 0x0020;
pub const XINPUT_GAMEPAD_LEFT_SHOULDER: u16 = 0x0100;
pub const XINPUT_GAMEPAD_RIGHT_SHOULDER: u16 = 0x0200;
pub const XINPUT_GAMEPAD_A: u16 = 0x1000;
pub const XINPUT_GAMEPAD_B: u16 = 0x2000;
pub const XINPUT_GAMEPAD_X: u16 = 0x4000;
pub const XINPUT_GAMEPAD_Y: u16 = 0x8000;

const STICK_DEADZONE: i16 = 16_000;
const REPEAT_INITIAL: Duration = Duration::from_millis(320);
const REPEAT_STEP: Duration = Duration::from_millis(115);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct XInputGamepad {
    pub buttons: u16,
    pub left_trigger: u8,
    pub right_trigger: u8,
    pub thumb_lx: i16,
    pub thumb_ly: i16,
    pub thumb_rx: i16,
    pub thumb_ry: i16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct XInputState {
    packet_number: u32,
    gamepad: XInputGamepad,
}

type XInputGetStateFn = unsafe extern "system" fn(u32, *mut XInputState) -> u32;

unsafe extern "system" {
    fn LoadLibraryA(name: *const c_char) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
}

static XINPUT_FN: OnceLock<Option<XInputGetStateFn>> = OnceLock::new();

fn xinput_get_state() -> Option<XInputGetStateFn> {
    *XINPUT_FN.get_or_init(|| {
        const DLLS: [&CStr; 3] = [c"xinput1_4.dll", c"xinput9_1_0.dll", c"xinput1_3.dll"];
        for dll in DLLS {
            // SAFETY: carrega DLL padrao do sistema Windows para leitura read-only de gamepad.
            unsafe {
                let h = LoadLibraryA(dll.as_ptr());
                if h.is_null() {
                    continue;
                }
                let proc_ptr = GetProcAddress(h, c"XInputGetState".as_ptr());
                if !proc_ptr.is_null() {
                    return Some(std::mem::transmute::<*mut c_void, XInputGetStateFn>(proc_ptr));
                }
            }
        }
        None
    })
}

/// Le o estado completo (botoes + analogicos + gatilhos) do primeiro controle conectado.
pub fn read_gamepad_state() -> XInputGamepad {
    let Some(get_state) = xinput_get_state() else {
        return XInputGamepad::default();
    };
    for idx in 0..4u32 {
        let mut st = XInputState::default();
        // SAFETY: `XInputGetState` preenche nossa struct local.
        if unsafe { get_state(idx, &mut st) } == 0 {
            return st.gamepad;
        }
    }
    XInputGamepad::default()
}

#[derive(Default)]
struct RepeatAxis {
    held_since: Option<Instant>,
    last_fire: Option<Instant>,
}

impl RepeatAxis {
    fn step(&mut self, active: bool, now: Instant) -> bool {
        if !active {
            self.held_since = None;
            self.last_fire = None;
            return false;
        }
        match self.held_since {
            None => {
                self.held_since = Some(now);
                self.last_fire = Some(now);
                true
            }
            Some(since) => {
                if now.duration_since(since) >= REPEAT_INITIAL
                    && self
                        .last_fire
                        .is_none_or(|t| now.duration_since(t) >= REPEAT_STEP)
                {
                    self.last_fire = Some(now);
                    true
                } else {
                    false
                }
            }
        }
    }
}

#[derive(Default)]
pub struct GamepadTracker {
    prev: XInputGamepad,
    curr: XInputGamepad,
    rep_up: RepeatAxis,
    rep_dn: RepeatAxis,
    rep_lt: RepeatAxis,
    rep_rt: RepeatAxis,
}

impl GamepadTracker {
    pub fn poll(&mut self) {
        self.prev = self.curr;
        self.curr = read_gamepad_state();
    }

    #[inline]
    pub fn is_down(&self, mask: u16) -> bool {
        (self.curr.buttons & mask) == mask
    }

    #[inline]
    pub fn just_pressed(&self, mask: u16) -> bool {
        (self.curr.buttons & mask) == mask && (self.prev.buttons & mask) != mask
    }

    /// Navegacao para cima (D-Pad Cima ou Analogico Esquerdo para cima) com auto-repeat suave.
    pub fn nav_up(&mut self, now: Instant) -> bool {
        let active = self.is_down(XINPUT_GAMEPAD_DPAD_UP) || self.curr.thumb_ly > STICK_DEADZONE;
        self.rep_up.step(active, now)
    }

    /// Navegacao para baixo (D-Pad Baixo ou Analogico Esquerdo para baixo) com auto-repeat suave.
    pub fn nav_down(&mut self, now: Instant) -> bool {
        let active = self.is_down(XINPUT_GAMEPAD_DPAD_DOWN) || self.curr.thumb_ly < -STICK_DEADZONE;
        self.rep_dn.step(active, now)
    }

    /// Navegacao para esquerda (D-Pad Esq ou Analogico Esquerdo para esquerda) com auto-repeat suave.
    pub fn nav_left(&mut self, now: Instant) -> bool {
        let active = self.is_down(XINPUT_GAMEPAD_DPAD_LEFT) || self.curr.thumb_lx < -STICK_DEADZONE;
        self.rep_lt.step(active, now)
    }

    /// Navegacao para direita (D-Pad Dir ou Analogico Esquerdo para direita) com auto-repeat suave.
    pub fn nav_right(&mut self, now: Instant) -> bool {
        let active = self.is_down(XINPUT_GAMEPAD_DPAD_RIGHT) || self.curr.thumb_lx > STICK_DEADZONE;
        self.rep_rt.step(active, now)
    }

    /// Atalho de abrir/fechar o Menu Co-op pelo controle: `LB + RB` (`L1 + R1`) ou `RB + D-Pad Baixo`.
    pub fn menu_toggle_pressed(&self) -> bool {
        let lb_rb = self.just_pressed(XINPUT_GAMEPAD_LEFT_SHOULDER | XINPUT_GAMEPAD_RIGHT_SHOULDER);
        let rb_down = self.is_down(XINPUT_GAMEPAD_RIGHT_SHOULDER)
            && self.just_pressed(XINPUT_GAMEPAD_DPAD_DOWN);
        lb_rb || rb_down
    }

    /// Atalho de ocultar/exibir o overlay inteiro pelo controle: `LB + View/Back`.
    pub fn overlay_hide_pressed(&self) -> bool {
        self.is_down(XINPUT_GAMEPAD_LEFT_SHOULDER) && self.just_pressed(XINPUT_GAMEPAD_BACK)
    }
}
