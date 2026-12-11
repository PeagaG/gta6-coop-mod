//! Proxy transparente `dxgi.dll` com chain-loading + detector de `game_base`
//! (`game_scarlett_master.exe` 1.0.2.1) + hook `E8` no `main_tick` + Hot-Reload
//! ao vivo de `coopStuff\coop_core.dll` (tecla F6).
//!
//! Projetado para ZERO conflito com Streamline (DLSS FG), Reflex, Menyoo-DX12,
//! OptiScaler e ReShade: encaminha os 20 exports de `dxgi.dll` via tail-jumps
//! x64 puros sem tocar nas vtables DXGI/SwapChain.

mod dxgi_chain;
mod game_hook;
mod loader;

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

const DLL_PROCESS_ATTACH: u32 = 1;
const DLL_PROCESS_DETACH: u32 = 0;

static STARTED: AtomicBool = AtomicBool::new(false);

unsafe extern "system" {
    fn DisableThreadLibraryCalls(hlibmodule: *mut c_void) -> i32;
}

/// Marker usado por instaladores para reconhecer nossa proxy DLL.
#[unsafe(no_mangle)]
pub static COOP_DXGI_PROXY_MARKER: [u8; 24] = *b"GTA6CoopDXGIProxyV1_000\0";

/// Ponto de entrada Win32 da DLL proxy.
///
/// # Safety
/// Chamado pelo loader do Windows com um `hinst` valido.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllMain(
    hinst: *mut c_void,
    reason: u32,
    _reserved: *mut c_void,
) -> i32 {
    match reason {
        DLL_PROCESS_ATTACH => {
            // SAFETY: hinst e o HMODULE valido entregue pelo loader do Windows.
            unsafe {
                DisableThreadLibraryCalls(hinst);
            }
            if !STARTED.swap(true, Ordering::SeqCst) {
                loader::spawn_loader_thread(hinst as usize);
            }
        }
        DLL_PROCESS_DETACH => {
            loader::shutdown();
        }
        _ => {}
    }
    1
}
