//! Leitura unificada e segura de Controle (Xbox / PlayStation via XInput) + Teclado Win32.
//!
//! Carrega `xinput1_4.dll` (ou `xinput9_1_0.dll`) dinamicamente em tempo de execucao
//! sem adicionar dependencia de linkagem, para detectar botoes reais como `Y` / `Triangulo`
//! (entrar de carona no carro do amigo, reanimar parceiro) e `X` / `Quadrado` (pegar bolsa no chao).

use std::ffi::{CStr, c_char, c_void};
use std::sync::OnceLock;

pub const XINPUT_GAMEPAD_DPAD_UP: u16 = 0x0001;
pub const XINPUT_GAMEPAD_DPAD_DOWN: u16 = 0x0002;
pub const XINPUT_GAMEPAD_DPAD_LEFT: u16 = 0x0004;
pub const XINPUT_GAMEPAD_DPAD_RIGHT: u16 = 0x0008;
pub const XINPUT_GAMEPAD_LEFT_SHOULDER: u16 = 0x0100;
pub const XINPUT_GAMEPAD_RIGHT_SHOULDER: u16 = 0x0200;
pub const XINPUT_GAMEPAD_A: u16 = 0x1000;
pub const XINPUT_GAMEPAD_B: u16 = 0x2000;
pub const XINPUT_GAMEPAD_X: u16 = 0x4000;
pub const XINPUT_GAMEPAD_Y: u16 = 0x8000;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct XInputGamepad {
    buttons: u16,
    left_trigger: u8,
    right_trigger: u8,
    thumb_lx: i16,
    thumb_ly: i16,
    thumb_rx: i16,
    thumb_ry: i16,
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

/// Mascara de botoes atualmente pressionados no controle 0 (ou primeiro controle conectado).
pub fn read_gamepad_buttons() -> u16 {
    let Some(get_state) = xinput_get_state() else {
        return 0;
    };
    for idx in 0..4u32 {
        let mut st = XInputState::default();
        // SAFETY: `XInputGetState` preenche nossa struct local.
        if unsafe { get_state(idx, &mut st) } == 0 {
            return st.gamepad.buttons;
        }
    }
    0
}

#[derive(Default)]
pub struct GamepadTracker {
    prev_buttons: u16,
    curr_buttons: u16,
}

impl GamepadTracker {
    pub fn poll(&mut self) {
        self.prev_buttons = self.curr_buttons;
        self.curr_buttons = read_gamepad_buttons();
    }

    #[inline]
    pub fn is_down(&self, mask: u16) -> bool {
        (self.curr_buttons & mask) == mask
    }

    #[inline]
    pub fn just_pressed(&self, mask: u16) -> bool {
        (self.curr_buttons & mask) == mask && (self.prev_buttons & mask) != mask
    }
}
