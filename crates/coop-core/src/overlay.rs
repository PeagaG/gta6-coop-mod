//! Menu Visual In-Game (`F5`) + Pilula HUD permanente + Banners de Alerta
//! usando uma janela Win32 Layered transparente (`WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST`).
//!
//! Vantagens decisivas:
//! - ZERO hook em IDXGISwapChain / D3D12CommandQueue -> 100% compativel com Streamline DLSS FG,
//!   Reflex, FSR 3, OptiScaler, ReShade e Menyoo-DX12!
//! - Custo ~0.00 ms no pipeline de GPU do GTA VI.
//! - Navegacao limpa: F5 abre/fecha | Setas Cima/Baixo/Esq/Dir | Enter confirma | Backspace fecha.

use crate::input::{
    GamepadTracker, XINPUT_GAMEPAD_A, XINPUT_GAMEPAD_B, XINPUT_GAMEPAD_DPAD_DOWN,
    XINPUT_GAMEPAD_DPAD_LEFT, XINPUT_GAMEPAD_DPAD_RIGHT, XINPUT_GAMEPAD_DPAD_UP,
    XINPUT_GAMEPAD_LEFT_SHOULDER, XINPUT_GAMEPAD_RIGHT_SHOULDER,
};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const WS_POPUP: u32 = 0x8000_0000;
const WS_EX_TOPMOST: u32 = 0x0000_0008;
const WS_EX_TRANSPARENT: u32 = 0x0000_0020;
const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
const SW_HIDE: i32 = 0;
const SWP_NOACTIVATE: u32 = 0x0010;
const SWP_SHOWWINDOW: u32 = 0x0040;
const HWND_TOPMOST: *mut c_void = (-1isize) as *mut c_void;
const PM_REMOVE: u32 = 0x0001;
const TRANSPARENT_BK: i32 = 1;
const SRCCOPY: u32 = 0x00CC_0020;
const FW_BOLD: i32 = 700;
const FW_NORMAL: i32 = 400;
const CLEARTYPE_QUALITY: u32 = 5;

const VK_BACK: i32 = 0x08;
const VK_RETURN: i32 = 0x0D;
const VK_LEFT: i32 = 0x25;
const VK_UP: i32 = 0x26;
const VK_RIGHT: i32 = 0x27;
const VK_DOWN: i32 = 0x28;
const VK_F5: i32 = 0x74;

const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

#[repr(C)]
#[derive(Default)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
#[derive(Default)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
#[derive(Default)]
struct Msg {
    hwnd: *mut c_void,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    pt: Point,
}

#[repr(C)]
struct WndClassExW {
    cb_size: u32,
    style: u32,
    lpfn_wnd_proc: extern "system" fn(*mut c_void, u32, usize, isize) -> isize,
    cb_cls_extra: i32,
    cb_wnd_extra: i32,
    h_instance: *mut c_void,
    h_icon: *mut c_void,
    h_cursor: *mut c_void,
    hbr_background: *mut c_void,
    lpsz_menu_name: *const u16,
    lpsz_class_name: *const u16,
    h_icon_sm: *mut c_void,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn RegisterClassExW(wc: *const WndClassExW) -> u16;
    fn CreateWindowExW(
        ex_style: u32,
        class_name: *const u16,
        window_name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: *mut c_void,
        menu: *mut c_void,
        inst: *mut c_void,
        param: *mut c_void,
    ) -> *mut c_void;
    fn DefWindowProcW(hwnd: *mut c_void, msg: u32, wp: usize, lp: isize) -> isize;
    fn DestroyWindow(hwnd: *mut c_void) -> i32;
    fn ShowWindow(hwnd: *mut c_void, cmd: i32) -> i32;
    fn SetWindowPos(
        hwnd: *mut c_void,
        after: *mut c_void,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        flags: u32,
    ) -> i32;
    fn GetForegroundWindow() -> *mut c_void;
    fn GetWindowThreadProcessId(hwnd: *mut c_void, pid: *mut u32) -> u32;
    fn GetWindowRect(hwnd: *mut c_void, rect: *mut Rect) -> i32;
    fn PeekMessageW(msg: *mut Msg, hwnd: *mut c_void, min: u32, max: u32, rem: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn GetDC(hwnd: *mut c_void) -> *mut c_void;
    fn ReleaseDC(hwnd: *mut c_void, hdc: *mut c_void) -> i32;
    fn FillRect(hdc: *mut c_void, rect: *const Rect, hbr: *mut c_void) -> i32;
    fn GetAsyncKeyState(vkey: i32) -> i16;
    fn DrawTextW(hdc: *mut c_void, text: *const u16, count: i32, rect: *mut Rect, fmt: u32) -> i32;
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateCompatibleDC(hdc: *mut c_void) -> *mut c_void;
    fn CreateCompatibleBitmap(hdc: *mut c_void, w: i32, h: i32) -> *mut c_void;
    fn SelectObject(hdc: *mut c_void, obj: *mut c_void) -> *mut c_void;
    fn DeleteObject(obj: *mut c_void) -> i32;
    fn DeleteDC(hdc: *mut c_void) -> i32;
    fn BitBlt(
        dst: *mut c_void,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        src: *mut c_void,
        sx: i32,
        sy: i32,
        rop: u32,
    ) -> i32;
    fn CreateSolidBrush(color: u32) -> *mut c_void;
    fn SetBkMode(hdc: *mut c_void, mode: i32) -> i32;
    fn SetTextColor(hdc: *mut c_void, color: u32) -> u32;
    fn CreateFontW(
        height: i32,
        width: i32,
        esc: i32,
        ori: i32,
        weight: i32,
        italic: u32,
        underline: u32,
        strike: u32,
        charset: u32,
        out_prec: u32,
        clip_prec: u32,
        quality: u32,
        pitch: u32,
        face: *const u16,
    ) -> *mut c_void;
}

unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> *mut c_void;
    fn GetCurrentProcessId() -> u32;
}

#[derive(Debug, Clone)]
pub struct RoomEntryUi {
    pub label: String,
    pub room_key: u64,
    pub badge: String,
}

#[derive(Debug, Clone)]
pub struct NametagUi {
    pub x_norm: f32,
    pub y_norm: f32,
    pub text: String,
    pub downed: bool,
}

#[derive(Debug, Clone, Default)]
pub struct HudSnapshot {
    pub active: bool,
    pub show_hud: bool,
    pub show_nametags: bool,
    pub is_host: bool,
    pub online: u8,
    pub room_max: u8,
    pub room_code: String,
    pub player_name: String,
    pub protag_name: String,
    pub wanted: u8,
    pub anti_slowmo: bool,
    pub shared_slowmo: bool,
    pub sync_npcs: bool,
    pub suppress_pop: bool,
    pub revive_enabled: bool,
    pub has_duffel: bool,
    pub npc_count: usize,
    pub public_rooms: Vec<RoomEntryUi>,
    pub nametags: Vec<NametagUi>,
    pub sky_banner: Option<String>,
    pub action_prompt: Option<String>,
    pub downed_secs_left: Option<u64>,
    pub swap_prompt: Option<String>,
    pub heist_banner: Option<String>,
    pub toast: Option<(String, Instant)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiAction {
    CreateHostRoom,
    JoinConfiguredRoom,
    JoinPublicRoom(u64),
    RefreshRooms,
    LeaveRoomSolo,
    UploadHostSaveNow,
    ToggleHud,
    ToggleNametags,
    RequestSwapProtag,
    AcceptSwapOrRevive,
    BoardOrTpPartner,
    ToggleRevive,
    LocalSwitchProtag,
    ToggleAntiSlowMo,
    ToggleSharedSlowMo,
    ToggleSyncNpcs,
    ToggleSuppressPop,
    SetWanted(u8),
    StartHeist(u8),
    CancelHeist,
    Speak(u8),
    ToggleDuffelBag,
    DropCashBag,
    DropJewelryLoot,
}

struct MenuItem {
    label: String,
    value: String,
    action: UiAction,
}

const TABS: [&str; 4] = ["Salas", "Dupla", "Mundo", "Assaltos"];

fn build_tab_items(tab: usize, s: &HudSnapshot) -> Vec<MenuItem> {
    let on_off = |b: bool| if b { "ON".to_string() } else { "OFF".to_string() };
    match tab {
        0 => {
            let mut v = vec![
                MenuItem {
                    label: "Criar Sala (Ser Host + Publicar)".into(),
                    value: "[Criar]".into(),
                    action: UiAction::CreateHostRoom,
                },
                MenuItem {
                    label: format!("Entrar na Sala '{}' (Transicao Ceu)", s.room_code),
                    value: "[Entrar]".into(),
                    action: UiAction::JoinConfiguredRoom,
                },
                MenuItem {
                    label: "Atualizar Lista de Salas Online".into(),
                    value: format!("{} salas", s.public_rooms.len()),
                    action: UiAction::RefreshRooms,
                },
            ];
            for r in s.public_rooms.iter().take(4) {
                v.push(MenuItem {
                    label: format!("Entrar: {}", r.label),
                    value: r.badge.clone(),
                    action: UiAction::JoinPublicRoom(r.room_key),
                });
            }
            v.push(MenuItem {
                label: "Publicar Save do Host na VPS agora".into(),
                value: "[Enviar]".into(),
                action: UiAction::UploadHostSaveNow,
            });
            v.push(MenuItem {
                label: "Sair da Sala / Voltar ao Solo".into(),
                value: if s.active { "[Sair]".into() } else { "SOLO".into() },
                action: UiAction::LeaveRoomSolo,
            });
            v.push(MenuItem {
                label: "Mostrar Pilula HUD no topo".into(),
                value: on_off(s.show_hud),
                action: UiAction::ToggleHud,
            });
            v.push(MenuItem {
                label: "Mostrar Nametag 3D sobre o Amigo".into(),
                value: on_off(s.show_nametags),
                action: UiAction::ToggleNametags,
            });
            v
        }
        1 => vec![
            MenuItem {
                label: "Pedir Troca Jason <-> Lucia".into(),
                value: "Ctrl+F11".into(),
                action: UiAction::RequestSwapProtag,
            },
            MenuItem {
                label: "Aceitar Troca / Reanimar Parceiro".into(),
                value: "F11 / Y".into(),
                action: UiAction::AcceptSwapOrRevive,
            },
            MenuItem {
                label: "Entrar de Carona / Ir ate Amigo".into(),
                value: "Y/F/F12".into(),
                action: UiAction::BoardOrTpPartner,
            },
            MenuItem {
                label: "Sistema de Revive (sem Mission Failed)".into(),
                value: on_off(s.revive_enabled),
                action: UiAction::ToggleRevive,
            },
            MenuItem {
                label: "Trocar Meu Personagem Local".into(),
                value: s.protag_name.clone(),
                action: UiAction::LocalSwitchProtag,
            },
            MenuItem {
                label: "Xingar / Insultar (NPC responde!)".into(),
                value: "PgUp".into(),
                action: UiAction::Speak(coop_proto::speech_cat::INSULT),
            },
            MenuItem {
                label: "Provocar / Tirar Onda (Voz real)".into(),
                value: "[Falar]".into(),
                action: UiAction::Speak(coop_proto::speech_cat::TAUNT),
            },
            MenuItem {
                label: "Cumprimentar (NPC responde!)".into(),
                value: "PgDn".into(),
                action: UiAction::Speak(coop_proto::speech_cat::GREET),
            },
            MenuItem {
                label: "Comemorar em Dupla (Voz real)".into(),
                value: "[Falar]".into(),
                action: UiAction::Speak(coop_proto::speech_cat::CHEER),
            },
            MenuItem {
                label: "Bolsa de Assalto nas Costas (Duffel)".into(),
                value: on_off(s.has_duffel),
                action: UiAction::ToggleDuffelBag,
            },
            MenuItem {
                label: "Jogar Bolsa de Dinheiro no Chao ($5.000)".into(),
                value: "[Dropar]".into(),
                action: UiAction::DropCashBag,
            },
            MenuItem {
                label: "Jogar Espolio de Joias/Ouro no Chao ($2.500)".into(),
                value: "[Dropar]".into(),
                action: UiAction::DropJewelryLoot,
            },
        ],
        2 => vec![
            MenuItem {
                label: "Anti-Slow-Mo (Roda Armas/Foco 1.0x)".into(),
                value: on_off(s.anti_slowmo),
                action: UiAction::ToggleAntiSlowMo,
            },
            MenuItem {
                label: "Slow-Motion Compartilhado".into(),
                value: on_off(s.shared_slowmo),
                action: UiAction::ToggleSharedSlowMo,
            },
            MenuItem {
                label: "Sincronizar NPCs & Policia (24)".into(),
                value: on_off(s.sync_npcs),
                action: UiAction::ToggleSyncNpcs,
            },
            MenuItem {
                label: "Suprimir Populacao Local (Cliente)".into(),
                value: on_off(s.suppress_pop),
                action: UiAction::ToggleSuppressPop,
            },
            MenuItem {
                label: "Limpar Estrelas da Dupla".into(),
                value: "0*".into(),
                action: UiAction::SetWanted(0),
            },
            MenuItem {
                label: "Forcar Perseguicao Policial".into(),
                value: "3*".into(),
                action: UiAction::SetWanted(3),
            },
            MenuItem {
                label: "Forcar Perseguicao SWAT".into(),
                value: "4*".into(),
                action: UiAction::SetWanted(4),
            },
        ],
        _ => vec![
            MenuItem {
                label: "Assalto Relampago (4 Guardas + 3*)".into(),
                value: "[Iniciar]".into(),
                action: UiAction::StartHeist(1),
            },
            MenuItem {
                label: "Fuga Extrema SWAT (4* na Dupla)".into(),
                value: "[Iniciar]".into(),
                action: UiAction::StartHeist(2),
            },
            MenuItem {
                label: "Extracao da Dupla (500m + 3*)".into(),
                value: "[Iniciar]".into(),
                action: UiAction::StartHeist(3),
            },
            MenuItem {
                label: "Cancelar Assalto Ativo".into(),
                value: "[Parar]".into(),
                action: UiAction::CancelHeist,
            },
        ],
    }
}

pub struct OverlayUi {
    pub state: Arc<Mutex<HudSnapshot>>,
    pub rx: Receiver<UiAction>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl OverlayUi {
    pub fn start(initial: HudSnapshot) -> Self {
        let state = Arc::new(Mutex::new(initial));
        let state_bg = Arc::clone(&state);
        let (tx, rx) = mpsc::channel::<UiAction>();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);

        let handle = std::thread::Builder::new()
            .name("coop-overlay-ui".into())
            .spawn(move || overlay_thread(state_bg, tx, stop_bg))
            .ok();

        Self {
            state,
            rx,
            stop,
            handle,
        }
    }

    pub fn stop(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

extern "system" fn wnd_proc(hwnd: *mut c_void, msg: u32, wp: usize, lp: isize) -> isize {
    // SAFETY: procedimento padrao Win32 para janela overlay.
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn key_edge(vk: i32, prev: &mut bool) -> bool {
    // SAFETY: consulta estado de tecla Win32.
    let now = unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 };
    let e = now && !*prev;
    *prev = now;
    e
}

fn fill(hdc: *mut c_void, l: i32, t: i32, r: i32, b: i32, color: u32) {
    // SAFETY: cria pincel solido GDI, preenche retangulo e libera imediatamente.
    unsafe {
        let br = CreateSolidBrush(color);
        let rc = Rect {
            left: l,
            top: t,
            right: r,
            bottom: b,
        };
        FillRect(hdc, &rc, br);
        DeleteObject(br);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_text(hdc: *mut c_void, s: &str, l: i32, t: i32, r: i32, b: i32, color: u32, fmt: u32) {
    let w = to_wide(s);
    let mut rc = Rect {
        left: l,
        top: t,
        right: r,
        bottom: b,
    };
    // SAFETY: desenha texto UTF-16 no DC de memoria.
    unsafe {
        SetTextColor(hdc, color);
        DrawTextW(hdc, w.as_ptr(), (w.len().saturating_sub(1)) as i32, &mut rc, fmt);
    }
}

fn overlay_thread(state: Arc<Mutex<HudSnapshot>>, tx: Sender<UiAction>, stop: Arc<AtomicBool>) {
    let class_name = to_wide("GTA6CoopOverlayWndClassV2");
    let title = to_wide("GTA6CoopOverlay");

    // SAFETY: cria janela Win32 compacta (ZERO WS_EX_LAYERED / ZERO alpha sobre a tela do jogo!).
    // A janela assume apenas o tamanho exato do painel ativo (pilula HUD ou Menu F5) e fica
    // totalmente oculta (`SW_HIDE`) quando o jogo nao esta em foco (nunca aparece sobre o CMD!).
    let (hwnd, tag_hwnds, my_pid) = unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        let wc = WndClassExW {
            cb_size: std::mem::size_of::<WndClassExW>() as u32,
            style: 0,
            lpfn_wnd_proc: wnd_proc,
            cb_cls_extra: 0,
            cb_wnd_extra: 0,
            h_instance: hinst,
            h_icon: std::ptr::null_mut(),
            h_cursor: std::ptr::null_mut(),
            hbr_background: std::ptr::null_mut(),
            lpsz_menu_name: std::ptr::null(),
            lpsz_class_name: class_name.as_ptr(),
            h_icon_sm: std::ptr::null_mut(),
        };
        RegisterClassExW(&wc);

        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            20,
            20,
            450,
            56,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null_mut(),
        );
        if hwnd.is_null() {
            return;
        }
        ShowWindow(hwnd, SW_HIDE);
        let mut tag_hwnds = [std::ptr::null_mut(); 3];
        for slot in &mut tag_hwnds {
            let th = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class_name.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                0,
                0,
                160,
                24,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinst,
                std::ptr::null_mut(),
            );
            if !th.is_null() {
                ShowWindow(th, SW_HIDE);
            }
            *slot = th;
        }
        (hwnd, tag_hwnds, GetCurrentProcessId())
    };

    let face = to_wide("Segoe UI");
    // SAFETY: cria fontes GDI persistentes na thread de UI.
    let (font_title, font_body, font_small) = unsafe {
        (
            CreateFontW(-20, 0, 0, 0, FW_BOLD, 0, 0, 0, 1, 0, 0, CLEARTYPE_QUALITY, 0, face.as_ptr()),
            CreateFontW(-16, 0, 0, 0, FW_NORMAL, 0, 0, 0, 1, 0, 0, CLEARTYPE_QUALITY, 0, face.as_ptr()),
            CreateFontW(-13, 0, 0, 0, FW_BOLD, 0, 0, 0, 1, 0, 0, CLEARTYPE_QUALITY, 0, face.as_ptr()),
        )
    };

    let mut menu_open = false;
    let mut tab_idx = 0usize;
    let mut sel_idx = 0usize;
    let mut f5_prev = false;
    let mut up_prev = false;
    let mut dn_prev = false;
    let mut lt_prev = false;
    let mut rt_prev = false;
    let mut ent_prev = false;
    let mut bk_prev = false;
    let mut pad = GamepadTracker::default();
    let mut is_shown = false;
    let mut tag_shown = [false; 3];

    while !stop.load(Ordering::Relaxed) {
        let mut msg = Msg::default();
        // SAFETY: drena fila de mensagens da janela overlay e das plaquinhas 3D.
        unsafe {
            while PeekMessageW(&mut msg, hwnd, 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            for th in tag_hwnds {
                if !th.is_null() {
                    while PeekMessageW(&mut msg, th, 0, 0, PM_REMOVE) != 0 {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            }
        }

        // So exibe/processa quando o proprio jogo (`larp.exe`) estiver em foco!
        // SAFETY: consultas Win32 de foco e geometria da janela em primeiro plano.
        let game_rect = unsafe {
            let fg = GetForegroundWindow();
            if fg.is_null() {
                None
            } else {
                let mut fg_pid = 0u32;
                GetWindowThreadProcessId(fg, &mut fg_pid);
                if fg_pid == my_pid && fg != hwnd && !tag_hwnds.contains(&fg) {
                    let mut rc = Rect::default();
                    if GetWindowRect(fg, &mut rc) != 0 && rc.right > rc.left && rc.bottom > rc.top {
                        Some(rc)
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
        };

        let Some(grc) = game_rect else {
            if is_shown {
                // SAFETY: oculta imediatamente quando Alt+Tab / CMD esta na frente.
                unsafe { ShowWindow(hwnd, SW_HIDE) };
                is_shown = false;
            }
            for (i, &th) in tag_hwnds.iter().enumerate() {
                if tag_shown[i] && !th.is_null() {
                    // SAFETY: oculta plaquinha 3D fora do foco do jogo.
                    unsafe { ShowWindow(th, SW_HIDE) };
                    tag_shown[i] = false;
                }
            }
            std::thread::sleep(Duration::from_millis(40));
            continue;
        };

        let snap = state.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let items = build_tab_items(tab_idx, &snap);
        if sel_idx >= items.len() && !items.is_empty() {
            sel_idx = items.len() - 1;
        }

        // Entradas de teclado + Controle Xbox/PS (LB+RB abre/fecha, D-Pad navega, A confirma, B fecha)
        pad.poll();
        let pad_toggle = pad.is_down(XINPUT_GAMEPAD_LEFT_SHOULDER | XINPUT_GAMEPAD_RIGHT_SHOULDER)
            && pad.just_pressed(XINPUT_GAMEPAD_LEFT_SHOULDER | XINPUT_GAMEPAD_RIGHT_SHOULDER);
        if key_edge(VK_F5, &mut f5_prev) || pad_toggle {
            menu_open = !menu_open;
        }
        if menu_open {
            if key_edge(VK_BACK, &mut bk_prev) || pad.just_pressed(XINPUT_GAMEPAD_B) {
                menu_open = false;
            }
            if key_edge(VK_LEFT, &mut lt_prev) || pad.just_pressed(XINPUT_GAMEPAD_DPAD_LEFT) {
                tab_idx = if tab_idx == 0 { TABS.len() - 1 } else { tab_idx - 1 };
                sel_idx = 0;
            }
            if key_edge(VK_RIGHT, &mut rt_prev) || pad.just_pressed(XINPUT_GAMEPAD_DPAD_RIGHT) {
                tab_idx = (tab_idx + 1) % TABS.len();
                sel_idx = 0;
            }
            if (key_edge(VK_UP, &mut up_prev) || pad.just_pressed(XINPUT_GAMEPAD_DPAD_UP))
                && !items.is_empty()
            {
                sel_idx = if sel_idx == 0 { items.len() - 1 } else { sel_idx - 1 };
            }
            if (key_edge(VK_DOWN, &mut dn_prev) || pad.just_pressed(XINPUT_GAMEPAD_DPAD_DOWN))
                && !items.is_empty()
            {
                sel_idx = (sel_idx + 1) % items.len();
            }
            if (key_edge(VK_RETURN, &mut ent_prev) || pad.just_pressed(XINPUT_GAMEPAD_A))
                && let Some(it) = items.get(sel_idx)
            {
                let act = it.action;
                let _ = tx.send(act);
                if matches!(
                    act,
                    UiAction::CreateHostRoom
                        | UiAction::JoinConfiguredRoom
                        | UiAction::JoinPublicRoom(_)
                ) {
                    menu_open = false;
                }
            }
        }

        let gw = grc.right - grc.left;
        let gh = grc.bottom - grc.top;

        let toast_active = snap
            .toast
            .as_ref()
            .filter(|(_, at)| at.elapsed() < Duration::from_secs(4));

        enum DrawMode {
            None,
            Menu { x: i32, y: i32, w: i32, h: i32 },
            SkyBanner { x: i32, y: i32, w: i32, h: i32 },
            Pickup { x: i32, y: i32, w: i32, h: i32 },
            HudPill { x: i32, y: i32, w: i32, h: i32 },
        }

        let row_h = 34;
        let mode = if menu_open {
            let mw = 470;
            let mh = 112 + (items.len() as i32 * row_h) + 38;
            DrawMode::Menu {
                x: grc.left + 28,
                y: grc.top + 60,
                w: mw,
                h: mh,
            }
        } else if snap.sky_banner.is_some() {
            let bw = 640.min(gw - 40);
            DrawMode::SkyBanner {
                x: grc.left + (gw - bw) / 2,
                y: grc.top + 32,
                w: bw,
                h: 44,
            }
        } else if snap.action_prompt.is_some() {
            let pw = 540.min(gw - 40);
            DrawMode::Pickup {
                x: grc.left + (gw - pw) / 2,
                y: grc.top + gh - 140,
                w: pw,
                h: 42,
            }
        } else if snap.show_hud {
            let mut ph = 56;
            if snap.heist_banner.is_some() {
                ph += 34;
            }
            if snap.swap_prompt.is_some() {
                ph += 32;
            }
            if snap.downed_secs_left.is_some() {
                ph += 32;
            }
            if toast_active.is_some() {
                ph += 30;
            }
            let pw = 450;
            DrawMode::HudPill {
                x: grc.right - pw - 20,
                y: grc.top + 16,
                w: pw,
                h: ph,
            }
        } else {
            DrawMode::None
        };

        let (wx, wy, ww, wh) = match mode {
            DrawMode::None => {
                if is_shown {
                    // SAFETY: nada para desenhar.
                    unsafe { ShowWindow(hwnd, SW_HIDE) };
                    is_shown = false;
                }
                std::thread::sleep(Duration::from_millis(25));
                continue;
            }
            DrawMode::Menu { x, y, w, h }
            | DrawMode::SkyBanner { x, y, w, h }
            | DrawMode::Pickup { x, y, w, h }
            | DrawMode::HudPill { x, y, w, h } => (x, y, w, h),
        };

        // SAFETY: posiciona a janela compacta sempre no topo do jogo (sem roubar foco) e renderiza.
        unsafe {
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                wx,
                wy,
                ww,
                wh,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            is_shown = true;

            let wdc = GetDC(hwnd);
            if !wdc.is_null() {
                let mdc = CreateCompatibleDC(wdc);
                let bmp = CreateCompatibleBitmap(wdc, ww, wh);
                let old_bmp = SelectObject(mdc, bmp);
                SetBkMode(mdc, TRANSPARENT_BK);

                let bg_dark = rgb(16, 18, 30);
                let bg_panel = rgb(24, 28, 44);
                let neon_pink = rgb(255, 46, 136);
                let neon_cyan = rgb(0, 229, 255);
                let neon_gold = rgb(255, 204, 51);
                let txt_white = rgb(242, 245, 255);
                let txt_muted = rgb(160, 172, 198);

                match mode {
                    DrawMode::SkyBanner { .. } => {
                        if let Some(sky_msg) = &snap.sky_banner {
                            fill(mdc, 0, 0, ww, wh, rgb(12, 16, 30));
                            fill(mdc, 0, 0, ww, 3, neon_cyan);
                            fill(mdc, 0, wh - 3, ww, wh, neon_pink);
                            SelectObject(mdc, font_body);
                            draw_text(mdc, sky_msg, 12, 11, ww - 12, wh - 6, neon_cyan, 1);
                        }
                    }
                    DrawMode::Pickup { .. } => {
                        if let Some(act_msg) = &snap.action_prompt {
                            fill(mdc, 0, 0, ww, wh, rgb(14, 24, 34));
                            fill(mdc, 0, 0, ww, 3, neon_gold);
                            fill(mdc, 0, wh - 3, ww, wh, neon_cyan);
                            SelectObject(mdc, font_body);
                            draw_text(mdc, act_msg, 12, 10, ww - 12, wh - 6, neon_gold, 1);
                        }
                    }
                    DrawMode::HudPill { .. } => {
                        fill(mdc, 0, 0, ww, wh, bg_dark);
                        fill(mdc, 0, 0, ww, 3, neon_pink);
                        fill(mdc, 0, 54, ww, 56, neon_cyan);

                        let role = if snap.is_host { "HOST" } else { "CLIENTE" };
                        let status = if snap.active { "ONLINE" } else { "SOLO" };
                        let line1 = format!(
                            "GTA VI CO-OP  |  {} [{}/{}]  |  Sala: {}",
                            role,
                            snap.online.max(1),
                            snap.room_max.max(4),
                            snap.room_code
                        );
                        let line2 = format!(
                            "{} ({})  |  SlowMo: {}  |  NPCs: {}  |  [F5] Menu",
                            snap.protag_name,
                            status,
                            if snap.anti_slowmo { "OFF" } else { "ON" },
                            snap.npc_count
                        );
                        SelectObject(mdc, font_small);
                        draw_text(mdc, &line1, 12, 8, ww - 10, 28, neon_cyan, 0);
                        draw_text(mdc, &line2, 12, 30, ww - 10, 50, txt_white, 0);

                        let mut by = 58;
                        if let Some(banner) = &snap.heist_banner {
                            fill(mdc, 0, by, ww, by + 30, rgb(42, 18, 36));
                            fill(mdc, 0, by, 4, by + 30, neon_pink);
                            draw_text(mdc, banner, 12, by + 6, ww - 8, by + 28, neon_gold, 0);
                            by += 32;
                        }
                        if let Some(prompt) = &snap.swap_prompt {
                            fill(mdc, 0, by, ww, by + 28, rgb(14, 38, 48));
                            fill(mdc, 0, by, 4, by + 28, neon_cyan);
                            draw_text(mdc, prompt, 12, by + 5, ww - 8, by + 26, neon_cyan, 0);
                            by += 30;
                        }
                        if let Some(secs) = snap.downed_secs_left {
                            let msg = format!("CAIDO! Aguardando parceiro reanimar [F11] ({secs}s)");
                            fill(mdc, 0, by, ww, by + 28, rgb(70, 14, 24));
                            fill(mdc, 0, by, 4, by + 28, rgb(255, 60, 60));
                            draw_text(mdc, &msg, 12, by + 5, ww - 8, by + 26, txt_white, 0);
                            by += 30;
                        }
                        if let Some((toast_msg, _)) = toast_active {
                            fill(mdc, 0, by, ww, by + 26, bg_panel);
                            fill(mdc, 0, by, 4, by + 26, neon_gold);
                            draw_text(mdc, toast_msg, 12, by + 4, ww - 8, by + 24, txt_white, 0);
                        }
                    }
                    DrawMode::Menu { .. } => {
                        fill(mdc, 0, 0, ww, wh, bg_dark);
                        fill(mdc, 0, 0, ww, 48, rgb(28, 16, 44));
                        fill(mdc, 0, 0, ww, 3, neon_pink);
                        fill(mdc, 0, 48, ww, 50, neon_cyan);
                        fill(mdc, 0, wh - 2, ww, wh, neon_pink);

                        SelectObject(mdc, font_title);
                        draw_text(
                            mdc,
                            "GTA VI CO-OP UNIVERSAL  v1.4.0",
                            14,
                            12,
                            ww - 14,
                            42,
                            txt_white,
                            0,
                        );

                        let tab_w = ww / TABS.len() as i32;
                        SelectObject(mdc, font_small);
                        for (i, name) in TABS.iter().enumerate() {
                            let tx0 = i as i32 * tab_w;
                            let ty0 = 52;
                            if i == tab_idx {
                                fill(mdc, tx0 + 2, ty0, tx0 + tab_w - 2, ty0 + 28, rgb(36, 42, 68));
                                fill(mdc, tx0 + 2, ty0 + 26, tx0 + tab_w - 2, ty0 + 28, neon_cyan);
                                draw_text(mdc, name, tx0 + 6, ty0 + 6, tx0 + tab_w - 4, ty0 + 25, neon_cyan, 0);
                            } else {
                                draw_text(mdc, name, tx0 + 6, ty0 + 6, tx0 + tab_w - 4, ty0 + 25, txt_muted, 0);
                            }
                        }

                        SelectObject(mdc, font_body);
                        let list_top = 90;
                        for (i, it) in items.iter().enumerate() {
                            let ry = list_top + i as i32 * row_h;
                            let selected = i == sel_idx;
                            if selected {
                                fill(mdc, 8, ry, ww - 8, ry + row_h - 4, rgb(38, 48, 76));
                                fill(mdc, 8, ry, 12, ry + row_h - 4, neon_pink);
                            }
                            let col_l = if selected { txt_white } else { txt_muted };
                            let col_v = if it.value == "ON" {
                                neon_cyan
                            } else if it.value == "OFF" {
                                rgb(255, 110, 120)
                            } else {
                                neon_gold
                            };
                            draw_text(mdc, &it.label, 20, ry + 6, ww - 120, ry + row_h - 6, col_l, 0);
                            draw_text(mdc, &it.value, ww - 115, ry + 6, ww - 14, ry + row_h - 6, col_v, 2);
                        }

                        SelectObject(mdc, font_small);
                        fill(mdc, 0, wh - 32, ww, wh - 2, bg_panel);
                        draw_text(
                            mdc,
                            "Setas: Navegar/Abas | Enter: Selecionar | F5/Backspace: Fechar",
                            14,
                            wh - 24,
                            ww - 10,
                            wh - 6,
                            txt_muted,
                            0,
                        );
                    }
                    DrawMode::None => {}
                }

                BitBlt(wdc, 0, 0, ww, wh, mdc, 0, 0, SRCCOPY);
                SelectObject(mdc, old_bmp);
                DeleteObject(bmp);
                DeleteDC(mdc);
                ReleaseDC(hwnd, wdc);
            }
        }

        // Renderiza Nametags 3D compactos em cima da cabeca dos amigos (ocultos quando menu aberto ou sky ativo)
        let allow_tags = snap.show_nametags && !menu_open && snap.sky_banner.is_none();
        for (i, &th) in tag_hwnds.iter().enumerate() {
            if th.is_null() {
                continue;
            }
            if allow_tags && let Some(tag) = snap.nametags.get(i) {
                let tw = ((tag.text.chars().count() as i32) * 8 + 22).clamp(90, 260);
                let th_px = 24;
                let tx = grc.left + (tag.x_norm * gw as f32) as i32 - tw / 2;
                let ty = grc.top + (tag.y_norm * gh as f32) as i32 - th_px - 4;
                // SAFETY: mini-janela solida compacta exatamente sobre a cabeca do parceiro.
                unsafe {
                    SetWindowPos(
                        th,
                        HWND_TOPMOST,
                        tx,
                        ty,
                        tw,
                        th_px,
                        SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    );
                    tag_shown[i] = true;
                    let wdc = GetDC(th);
                    if !wdc.is_null() {
                        let mdc = CreateCompatibleDC(wdc);
                        let bmp = CreateCompatibleBitmap(wdc, tw, th_px);
                        let old_bmp = SelectObject(mdc, bmp);
                        SetBkMode(mdc, TRANSPARENT_BK);
                        let border = if tag.downed { rgb(255, 65, 65) } else { rgb(0, 229, 255) };
                        let bg = if tag.downed { rgb(62, 14, 22) } else { rgb(14, 18, 30) };
                        let txt = if tag.downed { rgb(255, 220, 80) } else { rgb(242, 248, 255) };
                        fill(mdc, 0, 0, tw, th_px, bg);
                        fill(mdc, 0, 0, tw, 2, border);
                        fill(mdc, 0, th_px - 2, tw, th_px, border);
                        SelectObject(mdc, font_small);
                        draw_text(mdc, &tag.text, 6, 4, tw - 6, th_px - 3, txt, 1);
                        BitBlt(wdc, 0, 0, tw, th_px, mdc, 0, 0, SRCCOPY);
                        SelectObject(mdc, old_bmp);
                        DeleteObject(bmp);
                        DeleteDC(mdc);
                        ReleaseDC(th, wdc);
                    }
                }
            } else if tag_shown[i] {
                // SAFETY: oculta plaquinha quando amigo saiu da tela ou menu esta aberto.
                unsafe { ShowWindow(th, SW_HIDE) };
                tag_shown[i] = false;
            }
        }

        std::thread::sleep(Duration::from_millis(20));
    }

    // SAFETY: limpa fontes e janelas Win32 antes de encerrar a thread.
    unsafe {
        DeleteObject(font_title);
        DeleteObject(font_body);
        DeleteObject(font_small);
        for th in tag_hwnds {
            if !th.is_null() {
                DestroyWindow(th);
            }
        }
        DestroyWindow(hwnd);
    }
}
