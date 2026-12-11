//! Leitura unificada e segura de Controle (Xbox / PlayStation via XInput) + Teclado Win32,
//! com bloqueio transparente de input do jogo via IAT do `larp.exe` enquanto o Menu `F5` esta aberto
//! (o personagem nao abre celular, nao pula, nao atira nem anda enquanto voce navega no menu!).

use std::ffi::{CStr, c_char, c_void};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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
const PAGE_READWRITE: u32 = 0x04;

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
type GetAsyncKeyStateFn = unsafe extern "system" fn(i32) -> i16;

unsafe extern "system" {
    fn LoadLibraryA(name: *const c_char) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
    fn GetModuleHandleW(name: *const u16) -> *mut c_void;
    fn VirtualProtect(addr: *mut c_void, size: usize, new_prot: u32, old_prot: *mut u32) -> i32;
}

static XINPUT_FN: OnceLock<Option<XInputGetStateFn>> = OnceLock::new();
static MENU_BLOCK_INPUT: AtomicBool = AtomicBool::new(false);

// Slots originais da IAT de `larp.exe` para restauracao limpa no `uninstall_hooks()` (Hot-Reload)
static IAT_XINPUT_SLOT: AtomicUsize = AtomicUsize::new(0);
static ORIG_XINPUT_FN: AtomicUsize = AtomicUsize::new(0);
static IAT_KEY_SLOT: AtomicUsize = AtomicUsize::new(0);
static ORIG_KEY_FN: AtomicUsize = AtomicUsize::new(0);

/// Liga ou desliga o bloqueio de controles do personagem (ativado enquanto o Menu `F5` esta aberto).
pub fn set_menu_blocking_input(block: bool) {
    MENU_BLOCK_INPUT.store(block, Ordering::Release);
}

fn xinput_get_state() -> Option<XInputGetStateFn> {
    let orig = ORIG_XINPUT_FN.load(Ordering::Acquire);
    if orig != 0 {
        // SAFETY: ponteiro real salvo da IAT de `larp.exe`.
        return Some(unsafe { std::mem::transmute::<usize, XInputGetStateFn>(orig) });
    }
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

unsafe extern "system" fn hooked_xinput_get_state(slot: u32, out: *mut XInputState) -> u32 {
    let orig = ORIG_XINPUT_FN.load(Ordering::Acquire);
    if orig == 0 || out.is_null() {
        return 1167; // ERROR_DEVICE_NOT_CONNECTED
    }
    // SAFETY: encaminha para a funcao real `XInputGetState`.
    let real: XInputGetStateFn = unsafe { std::mem::transmute(orig) };
    let res = unsafe { real(slot, out) };
    if res == 0 && MENU_BLOCK_INPUT.load(Ordering::Acquire) {
        // Mantem o controle "conectado", mas zera todos os botoes/analogicos pro jogo!
        // SAFETY: `out` e valido e preenchido pela chamada real acima.
        unsafe {
            (*out).gamepad = XInputGamepad::default();
        }
    }
    res
}

unsafe extern "system" fn hooked_get_async_key_state(vkey: i32) -> i16 {
    if MENU_BLOCK_INPUT.load(Ordering::Acquire) {
        let block_key = matches!(
            vkey,
            0x08 // Backspace
                | 0x0D // Enter
                | 0x20 // Space
                | 0x25..=0x28 // Setas
                | 0x41 | 0x44 | 0x45 | 0x46 | 0x53 | 0x57 // A, D, E, F, S, W
                | 0x74 // F5
        );
        if block_key {
            return 0;
        }
    }
    let orig = ORIG_KEY_FN.load(Ordering::Acquire);
    if orig == 0 {
        return 0;
    }
    // SAFETY: encaminha para `user32!GetAsyncKeyState` original.
    let real: GetAsyncKeyStateFn = unsafe { std::mem::transmute(orig) };
    unsafe { real(vkey) }
}

/// Instala hooks limpos na IAT do executavel principal (`larp.exe`) em `XInputGetState` e `GetAsyncKeyState`.
pub fn install_hooks() {
    // SAFETY: leitura read-only dos headers PE do proprio executavel principal carregado em memoria.
    unsafe {
        let base = GetModuleHandleW(std::ptr::null()) as usize;
        if base == 0 {
            return;
        }
        if *(base as *const u16) != 0x5A4D {
            return;
        }
        let e_lfanew = *((base + 0x3C) as *const u32) as usize;
        let nt = base + e_lfanew;
        if *(nt as *const u32) != 0x0000_4550 {
            return;
        }
        // Import Directory RVA (PE32+: OptionalHeader @ nt+0x18, DataDirectory[1] @ nt+0x90)
        let imp_rva = *((nt + 0x90) as *const u32) as usize;
        if imp_rva == 0 {
            return;
        }
        let mut desc = base + imp_rva;
        loop {
            let orig_first_thunk = *(desc as *const u32) as usize;
            let name_rva = *((desc + 12) as *const u32) as usize;
            let first_thunk = *((desc + 16) as *const u32) as usize;
            if name_rva == 0 || first_thunk == 0 {
                break;
            }
            let dll_name = CStr::from_ptr((base + name_rva) as *const c_char)
                .to_string_lossy()
                .to_ascii_lowercase();
            let is_xinput = dll_name.starts_with("xinput");
            let is_user32 = dll_name == "user32.dll";
            if is_xinput || is_user32 {
                let mut ilt = base + if orig_first_thunk != 0 { orig_first_thunk } else { first_thunk };
                let mut iat = base + first_thunk;
                loop {
                    let entry = *(ilt as *const u64);
                    if entry == 0 {
                        break;
                    }
                    // Ignora imports por ordinal (bit 63 = 1)
                    if (entry & (1u64 << 63)) == 0 {
                        let fn_name = CStr::from_ptr((base + entry as usize + 2) as *const c_char)
                            .to_string_lossy();
                        if is_xinput
                            && fn_name == "XInputGetState"
                            && IAT_XINPUT_SLOT.load(Ordering::Acquire) == 0
                        {
                            patch_iat_slot(
                                iat,
                                hooked_xinput_get_state as *const () as usize,
                                &IAT_XINPUT_SLOT,
                                &ORIG_XINPUT_FN,
                            );
                        } else if is_user32
                            && fn_name == "GetAsyncKeyState"
                            && IAT_KEY_SLOT.load(Ordering::Acquire) == 0
                        {
                            patch_iat_slot(
                                iat,
                                hooked_get_async_key_state as *const () as usize,
                                &IAT_KEY_SLOT,
                                &ORIG_KEY_FN,
                            );
                        }
                    }
                    ilt += 8;
                    iat += 8;
                }
            }
            desc += 20;
        }
    }
}

unsafe fn patch_iat_slot(
    slot_addr: usize,
    replacement: usize,
    saved_slot: &AtomicUsize,
    saved_orig: &AtomicUsize,
) {
    // SAFETY: altera temporariamente a protecao da entrada da IAT para gravar o ponteiro do hook.
    unsafe {
        let mut old_prot = 0u32;
        if VirtualProtect(
            slot_addr as *mut c_void,
            std::mem::size_of::<usize>(),
            PAGE_READWRITE,
            &mut old_prot,
        ) != 0
        {
            let orig = *(slot_addr as *const usize);
            saved_orig.store(orig, Ordering::Release);
            saved_slot.store(slot_addr, Ordering::Release);
            *(slot_addr as *mut usize) = replacement;
            let mut _dummy = 0u32;
            VirtualProtect(
                slot_addr as *mut c_void,
                std::mem::size_of::<usize>(),
                old_prot,
                &mut _dummy,
            );
        }
    }
}

/// Restaura os ponteiros originais da IAT de `larp.exe` antes de descarregar `coop_core.dll`.
pub fn uninstall_hooks() {
    MENU_BLOCK_INPUT.store(false, Ordering::Release);
    for (slot_atom, orig_atom) in [
        (&IAT_XINPUT_SLOT, &ORIG_XINPUT_FN),
        (&IAT_KEY_SLOT, &ORIG_KEY_FN),
    ] {
        let slot = slot_atom.swap(0, Ordering::AcqRel);
        let orig = orig_atom.load(Ordering::Acquire);
        if slot != 0 && orig != 0 {
            // SAFETY: restaura o ponteiro original da IAT salvo em `install_hooks`.
            unsafe {
                let mut old_prot = 0u32;
                if VirtualProtect(
                    slot as *mut c_void,
                    std::mem::size_of::<usize>(),
                    PAGE_READWRITE,
                    &mut old_prot,
                ) != 0
                {
                    *(slot as *mut usize) = orig;
                    let mut _dummy = 0u32;
                    VirtualProtect(
                        slot as *mut c_void,
                        std::mem::size_of::<usize>(),
                        old_prot,
                        &mut _dummy,
                    );
                }
            }
        }
    }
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
