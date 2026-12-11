//! Menu Visual In-Game (`F5`) + Pilula HUD permanente + Banners de Alerta
//! usando uma janela Win32 Layered transparente (`WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST`).
//!
//! Vantagens decisivas:
//! - ZERO hook em IDXGISwapChain / D3D12CommandQueue -> 100% compativel com Streamline DLSS FG,
//!   Reflex, FSR 3, OptiScaler, ReShade e Menyoo-DX12!
//! - Custo ~0.00 ms no pipeline de GPU do GTA VI.
//! - Navegacao limpa: F5 abre/fecha | Setas Cima/Baixo/Esq/Dir | Enter confirma | Backspace fecha.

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
const WS_EX_LAYERED: u32 = 0x0008_0000;
const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
const LWA_COLORKEY: u32 = 0x0000_0001;
const LWA_ALPHA: u32 = 0x0000_0002;
const SW_SHOWNOACTIVATE: i32 = 4;
const PM_REMOVE: u32 = 0x0001;
const TRANSPARENT_BK: i32 = 1;
const SRCCOPY: u32 = 0x00CC_0020;
const FW_BOLD: i32 = 700;
const FW_NORMAL: i32 = 400;
const CLEARTYPE_QUALITY: u32 = 5;
const SM_CXSCREEN: i32 = 0;
const SM_CYSCREEN: i32 = 1;

const VK_BACK: i32 = 0x08;
const VK_RETURN: i32 = 0x0D;
const VK_LEFT: i32 = 0x25;
const VK_UP: i32 = 0x26;
const VK_RIGHT: i32 = 0x27;
const VK_DOWN: i32 = 0x28;
const VK_F5: i32 = 0x74;

const COLOR_KEY: u32 = 0x0001_0001; // Quase preto (RGB 1,0,1) usado como chroma-key transparente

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
    fn SetLayeredWindowAttributes(hwnd: *mut c_void, cr_key: u32, alpha: u8, flags: u32) -> i32;
    fn PeekMessageW(msg: *mut Msg, hwnd: *mut c_void, min: u32, max: u32, rem: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn GetDC(hwnd: *mut c_void) -> *mut c_void;
    fn ReleaseDC(hwnd: *mut c_void, hdc: *mut c_void) -> i32;
    fn FillRect(hdc: *mut c_void, rect: *const Rect, hbr: *mut c_void) -> i32;
    fn GetSystemMetrics(idx: i32) -> i32;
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
}

#[derive(Debug, Clone)]
pub struct RoomEntryUi {
    pub label: String,
    pub room_key: u64,
    pub badge: String,
}

#[derive(Debug, Clone, Default)]
pub struct HudSnapshot {
    pub active: bool,
    pub show_hud: bool,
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
    pub sky_banner: Option<String>,
    pub pickup_prompt: Option<String>,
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
                value: "F11".into(),
                action: UiAction::AcceptSwapOrRevive,
            },
            MenuItem {
                label: "Entrar de Carona / Ir ate Amigo".into(),
                value: "F12".into(),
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
    let class_name = to_wide("GTA6CoopOverlayWndClassV1");
    let title = to_wide("GTA6CoopOverlay");

    // SAFETY: cria janela Win32 layered/click-through dedicada ao overlay nesta thread.
    let (hwnd, scr_w, scr_h) = unsafe {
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

        let w = GetSystemMetrics(SM_CXSCREEN).max(1280);
        let h = GetSystemMetrics(SM_CYSCREEN).max(720);
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TRANSPARENT | WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            0,
            0,
            w,
            h,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null_mut(),
        );
        if hwnd.is_null() {
            return;
        }
        SetLayeredWindowAttributes(hwnd, COLOR_KEY, 238, LWA_COLORKEY | LWA_ALPHA);
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        (hwnd, w, h)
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

    while !stop.load(Ordering::Relaxed) {
        // Bomba de mensagens Win32 nao-bloqueante
        let mut msg = Msg::default();
        // SAFETY: drena fila de mensagens da janela overlay.
        unsafe {
            while PeekMessageW(&mut msg, hwnd, 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        let snap = state.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let items = build_tab_items(tab_idx, &snap);
        if sel_idx >= items.len() && !items.is_empty() {
            sel_idx = items.len() - 1;
        }

        // Entradas de teclado do Menu
        if key_edge(VK_F5, &mut f5_prev) {
            menu_open = !menu_open;
        }
        if menu_open {
            if key_edge(VK_BACK, &mut bk_prev) {
                menu_open = false;
            }
            if key_edge(VK_LEFT, &mut lt_prev) {
                tab_idx = if tab_idx == 0 { TABS.len() - 1 } else { tab_idx - 1 };
                sel_idx = 0;
            }
            if key_edge(VK_RIGHT, &mut rt_prev) {
                tab_idx = (tab_idx + 1) % TABS.len();
                sel_idx = 0;
            }
            if key_edge(VK_UP, &mut up_prev) && !items.is_empty() {
                sel_idx = if sel_idx == 0 { items.len() - 1 } else { sel_idx - 1 };
            }
            if key_edge(VK_DOWN, &mut dn_prev) && !items.is_empty() {
                sel_idx = (sel_idx + 1) % items.len();
            }
            if key_edge(VK_RETURN, &mut ent_prev)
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

        // Render double-buffered
        // SAFETY: cria backbuffer GDI, desenha HUD/Menu e faz BitBlt atomico para evitar flicker.
        unsafe {
            let wdc = GetDC(hwnd);
            if !wdc.is_null() {
                let mdc = CreateCompatibleDC(wdc);
                let bmp = CreateCompatibleBitmap(wdc, scr_w, scr_h);
                let old_bmp = SelectObject(mdc, bmp);
                SetBkMode(mdc, TRANSPARENT_BK);

                // Limpa com cor chroma-key (100% transparente)
                fill(mdc, 0, 0, scr_w, scr_h, COLOR_KEY);

                let bg_dark = rgb(16, 18, 30);
                let bg_panel = rgb(24, 28, 44);
                let neon_pink = rgb(255, 46, 136);
                let neon_cyan = rgb(0, 229, 255);
                let neon_gold = rgb(255, 204, 51);
                let txt_white = rgb(242, 245, 255);
                let txt_muted = rgb(160, 172, 198);

                // 0. Banner Cinematografico da Transicao no Ceu (centralizado no topo)
                if let Some(sky_msg) = &snap.sky_banner {
                    let bw = 640;
                    let bx = (scr_w - bw) / 2;
                    let by0 = 36;
                    fill(mdc, bx, by0, bx + bw, by0 + 44, rgb(12, 16, 30));
                    fill(mdc, bx, by0, bx + bw, by0 + 3, neon_cyan);
                    fill(mdc, bx, by0 + 41, bx + bw, by0 + 44, neon_pink);
                    SelectObject(mdc, font_body);
                    draw_text(mdc, sky_msg, bx + 16, by0 + 11, bx + bw - 16, by0 + 38, neon_cyan, 1);
                }

                // 0b. Prompt de coleta [E] quando perto de bolsa/espolio/joia no chao
                if let Some(pick_msg) = &snap.pickup_prompt {
                    let pw = 520;
                    let px = (scr_w - pw) / 2;
                    let py = scr_h - 140;
                    fill(mdc, px, py, px + pw, py + 40, rgb(14, 24, 34));
                    fill(mdc, px, py, px + pw, py + 3, neon_gold);
                    fill(mdc, px, py + 37, px + pw, py + 40, neon_cyan);
                    SelectObject(mdc, font_body);
                    draw_text(mdc, pick_msg, px + 14, py + 9, px + pw - 14, py + 34, neon_gold, 1);
                }

                // 1. Pilula HUD no topo direito
                if snap.show_hud {
                    let pw = 450;
                    let px = scr_w - pw - 20;
                    let py = 16;
                    fill(mdc, px, py, px + pw, py + 56, bg_dark);
                    fill(mdc, px, py, px + pw, py + 3, neon_pink);
                    fill(mdc, px, py + 54, px + pw, py + 56, neon_cyan);

                    let role = if snap.is_host { "HOST" } else { "CLIENTE" };
                    let status = if snap.active { "ONLINE" } else { "PAUSADO" };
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
                    draw_text(mdc, &line1, px + 12, py + 8, px + pw - 10, py + 28, neon_cyan, 0);
                    draw_text(mdc, &line2, px + 12, py + 30, px + pw - 10, py + 50, txt_white, 0);

                    // Banners abaixo da pilula (Assalto / Troca / Revive / Toast)
                    let mut by = py + 64;
                    if let Some(banner) = &snap.heist_banner {
                        fill(mdc, px, by, px + pw, by + 30, rgb(42, 18, 36));
                        fill(mdc, px, by, px + 4, by + 30, neon_pink);
                        draw_text(mdc, banner, px + 12, by + 7, px + pw - 8, by + 28, neon_gold, 0);
                        by += 36;
                    }
                    if let Some(prompt) = &snap.swap_prompt {
                        fill(mdc, px, by, px + pw, by + 28, rgb(14, 38, 48));
                        fill(mdc, px, by, px + 4, by + 28, neon_cyan);
                        draw_text(mdc, prompt, px + 12, by + 6, px + pw - 8, by + 26, neon_cyan, 0);
                        by += 34;
                    }
                    if let Some(secs) = snap.downed_secs_left {
                        let msg = format!("CAIDO! Aguardando parceiro reanimar [F11] ({secs}s)");
                        fill(mdc, px, by, px + pw, by + 28, rgb(70, 14, 24));
                        fill(mdc, px, by, px + 4, by + 28, rgb(255, 60, 60));
                        draw_text(mdc, &msg, px + 12, by + 6, px + pw - 8, by + 26, txt_white, 0);
                        by += 34;
                    }
                    if let Some((toast_msg, at)) = &snap.toast
                        && at.elapsed() < Duration::from_secs(4)
                    {
                        fill(mdc, px, by, px + pw, by + 26, bg_panel);
                        fill(mdc, px, by, px + 4, by + 26, neon_gold);
                        draw_text(mdc, toast_msg, px + 12, by + 5, px + pw - 8, by + 24, txt_white, 0);
                    }
                }

                // 2. Menu Principal Completo (quando F5 esta aberto)
                if menu_open {
                    let mx = 28;
                    let my = 80;
                    let mw = 460;
                    let row_h = 34;
                    let mh = 112 + (items.len() as i32 * row_h) + 38;

                    // Fundo e bordas Vice City
                    fill(mdc, mx, my, mx + mw, my + mh, bg_dark);
                    fill(mdc, mx, my, mx + mw, my + 48, rgb(28, 16, 44));
                    fill(mdc, mx, my, mx + mw, my + 3, neon_pink);
                    fill(mdc, mx, my + 48, mx + mw, my + 50, neon_cyan);
                    fill(mdc, mx, my + mh - 2, mx + mw, my + mh, neon_pink);

                    SelectObject(mdc, font_title);
                    draw_text(
                        mdc,
                        "GTA VI CO-OP UNIVERSAL  v1.3.0",
                        mx + 14,
                        my + 12,
                        mx + mw - 14,
                        my + 42,
                        txt_white,
                        0,
                    );

                    // Barra de 5 Abas
                    let tab_w = mw / TABS.len() as i32;
                    SelectObject(mdc, font_small);
                    for (i, name) in TABS.iter().enumerate() {
                        let tx0 = mx + i as i32 * tab_w;
                        let ty0 = my + 52;
                        if i == tab_idx {
                            fill(mdc, tx0 + 2, ty0, tx0 + tab_w - 2, ty0 + 28, rgb(36, 42, 68));
                            fill(mdc, tx0 + 2, ty0 + 26, tx0 + tab_w - 2, ty0 + 28, neon_cyan);
                            draw_text(mdc, name, tx0 + 6, ty0 + 6, tx0 + tab_w - 4, ty0 + 25, neon_cyan, 0);
                        } else {
                            draw_text(mdc, name, tx0 + 6, ty0 + 6, tx0 + tab_w - 4, ty0 + 25, txt_muted, 0);
                        }
                    }

                    // Linhas da Aba Ativa
                    SelectObject(mdc, font_body);
                    let list_top = my + 90;
                    for (i, it) in items.iter().enumerate() {
                        let ry = list_top + i as i32 * row_h;
                        let selected = i == sel_idx;
                        if selected {
                            fill(mdc, mx + 8, ry, mx + mw - 8, ry + row_h - 4, rgb(38, 48, 76));
                            fill(mdc, mx + 8, ry, mx + 12, ry + row_h - 4, neon_pink);
                        }
                        let col_l = if selected { txt_white } else { txt_muted };
                        let col_v = if it.value == "ON" {
                            neon_cyan
                        } else if it.value == "OFF" {
                            rgb(255, 110, 120)
                        } else {
                            neon_gold
                        };
                        draw_text(mdc, &it.label, mx + 20, ry + 6, mx + mw - 120, ry + row_h - 6, col_l, 0);
                        draw_text(mdc, &it.value, mx + mw - 115, ry + 6, mx + mw - 14, ry + row_h - 6, col_v, 2);
                    }

                    // Rodape de navegacao
                    SelectObject(mdc, font_small);
                    fill(mdc, mx, my + mh - 32, mx + mw, my + mh - 2, bg_panel);
                    draw_text(
                        mdc,
                        "Setas: Navegar/Abas | Enter: Selecionar | F5/Backspace: Fechar",
                        mx + 14,
                        my + mh - 24,
                        mx + mw - 10,
                        my + mh - 6,
                        txt_muted,
                        0,
                    );
                }

                BitBlt(wdc, 0, 0, scr_w, scr_h, mdc, 0, 0, SRCCOPY);
                SelectObject(mdc, old_bmp);
                DeleteObject(bmp);
                DeleteDC(mdc);
                ReleaseDC(hwnd, wdc);
            }
        }

        std::thread::sleep(Duration::from_millis(33)); // ~30 FPS suaves
    }

    // SAFETY: limpa fontes e janela Win32 antes de encerrar a thread.
    unsafe {
        DeleteObject(font_title);
        DeleteObject(font_body);
        DeleteObject(font_small);
        DestroyWindow(hwnd);
    }
}
