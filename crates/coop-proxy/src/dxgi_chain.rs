//! Encaminhamento transparente de todos os exports de `dxgi.dll` com suporte a
//! chain-loading (`dxgi_chain.dll` -> `dxgi_orig.dll` -> `dxgi.dll.bak` -> `System32\dxgi.dll`).
//!
//! Lazy-init fora de `DllMain` (100% loader-lock safe) usando `naked_asm!` tail-jump
//! que preserva integralmente a ABI Win64 (registradores inteiros, XMM e pilha).

use std::arch::naked_asm;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::Once;
use std::sync::atomic::{AtomicUsize, Ordering};

unsafe extern "system" {
    fn LoadLibraryW(lp_lib_file_name: *const u16) -> *mut c_void;
    fn GetProcAddress(hmodule: *mut c_void, lp_proc_name: *const u8) -> *const c_void;
    fn GetSystemDirectoryW(lp_buffer: *mut u16, u_size: u32) -> u32;
    fn GetModuleFileNameW(hmodule: *mut c_void, lp_filename: *mut u16, n_size: u32) -> u32;
    fn GetModuleHandleExW(dw_flags: u32, lp_module_name: *const c_void, ph_module: *mut *mut c_void) -> i32;
}

const GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS: u32 = 0x0000_0004;
const GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT: u32 = 0x0000_0002;

static INIT_ONCE: Once = Once::new();
static REAL_DXGI: AtomicUsize = AtomicUsize::new(0);

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn own_module_dir() -> Option<(PathBuf, usize)> {
    let mut hmod: *mut c_void = std::ptr::null_mut();
    // SAFETY: consulta o proprio modulo a partir do endereco de uma funcao estatica.
    let ok = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            own_module_dir as *const c_void,
            &mut hmod,
        )
    };
    if ok == 0 || hmod.is_null() {
        return None;
    }
    let mut buf = [0u16; 1024];
    // SAFETY: buffer valido de 1024 UTF-16 code units.
    let len = unsafe { GetModuleFileNameW(hmod, buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if len == 0 || len >= buf.len() {
        return None;
    }
    let p = PathBuf::from(String::from_utf16_lossy(&buf[..len]));
    Some((p.parent()?.to_path_buf(), hmod as usize))
}

fn system_dxgi_path() -> PathBuf {
    let mut buf = [0u16; 512];
    // SAFETY: GetSystemDirectoryW escreve no buffer fornecido.
    let len = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    let sys = if len > 0 && len < buf.len() {
        String::from_utf16_lossy(&buf[..len])
    } else {
        r"C:\Windows\System32".to_string()
    };
    PathBuf::from(sys).join("dxgi.dll")
}

fn load_real_dxgi() -> usize {
    if let Some((dir, self_hmod)) = own_module_dir() {
        for cand in ["dxgi_chain.dll", "dxgi_orig.dll", "dxgi.dll.bak"] {
            let p = dir.join(cand);
            if p.is_file() {
                let w = to_wide(&p.to_string_lossy());
                // SAFETY: caminho UTF-16 nul-terminado.
                let h = unsafe { LoadLibraryW(w.as_ptr()) } as usize;
                if h != 0 && h != self_hmod {
                    return h;
                }
            }
        }
    }
    let sys = system_dxgi_path();
    let w = to_wide(&sys.to_string_lossy());
    // SAFETY: carrega a System32\dxgi.dll oficial do Windows.
    unsafe { LoadLibraryW(w.as_ptr()) as usize }
}

macro_rules! dxgi_exports {
    ($(($slot:ident, $name:ident, $cstr:literal)),+ $(,)?) => {
        $(
            static $slot: AtomicUsize = AtomicUsize::new(0);
        )+

        #[unsafe(no_mangle)]
        extern "C" fn coop_resolve_all_dxgi() {
            INIT_ONCE.call_once(|| {
                let h = load_real_dxgi();
                REAL_DXGI.store(h, Ordering::Release);
                if h == 0 {
                    return;
                }
                $(
                    // SAFETY: h e um HMODULE valido e $cstr termina em '\0'.
                    let p = unsafe { GetProcAddress(h as *mut c_void, concat!($cstr, "\0").as_ptr()) } as usize;
                    $slot.store(p, Ordering::Release);
                )+
            });
        }

        $(
            #[unsafe(no_mangle)]
            #[unsafe(naked)]
            pub unsafe extern "system" fn $name() {
                // Preserva rcx, rdx, r8, r9 e xmm0..xmm3 ao inicializar na 1a chamada;
                // nas chamadas seguintes faz apenas 1 load + jmp (overhead ~0 ns).
                naked_asm!(
                    "mov rax, qword ptr [rip + {slot}]",
                    "test rax, rax",
                    "jnz 2f",
                    "push rcx",
                    "push rdx",
                    "push r8",
                    "push r9",
                    "sub rsp, 0x68",
                    "movdqu xmmword ptr [rsp + 0x20], xmm0",
                    "movdqu xmmword ptr [rsp + 0x30], xmm1",
                    "movdqu xmmword ptr [rsp + 0x40], xmm2",
                    "movdqu xmmword ptr [rsp + 0x50], xmm3",
                    "call {init}",
                    "movdqu xmm0, xmmword ptr [rsp + 0x20]",
                    "movdqu xmm1, xmmword ptr [rsp + 0x30]",
                    "movdqu xmm2, xmmword ptr [rsp + 0x40]",
                    "movdqu xmm3, xmmword ptr [rsp + 0x50]",
                    "add rsp, 0x68",
                    "pop r9",
                    "pop r8",
                    "pop rdx",
                    "pop rcx",
                    "mov rax, qword ptr [rip + {slot}]",
                    "test rax, rax",
                    "jz 3f",
                    "2:",
                    "jmp rax",
                    "3:",
                    "mov eax, 0x80004001", // E_NOTIMPL
                    "ret",
                    slot = sym $slot,
                    init = sym coop_resolve_all_dxgi,
                );
            }
        )+
    };
}

dxgi_exports!(
    (FN_00, ApplyCompatResolutionQuitting, "ApplyCompatResolutionQuitting"),
    (FN_01, CompatString, "CompatString"),
    (FN_02, CompatValue, "CompatValue"),
    (FN_03, CreateDXGIFactory, "CreateDXGIFactory"),
    (FN_04, CreateDXGIFactory1, "CreateDXGIFactory1"),
    (FN_05, CreateDXGIFactory2, "CreateDXGIFactory2"),
    (FN_06, DXGID3D10CreateDevice, "DXGID3D10CreateDevice"),
    (FN_07, DXGID3D10CreateLayeredDevice, "DXGID3D10CreateLayeredDevice"),
    (FN_08, DXGID3D10GetLayeredDeviceSize, "DXGID3D10GetLayeredDeviceSize"),
    (FN_09, DXGID3D10RegisterLayers, "DXGID3D10RegisterLayers"),
    (FN_10, DXGIDeclareAdapterRemovalSupport, "DXGIDeclareAdapterRemovalSupport"),
    (FN_11, DXGIDumpJournal, "DXGIDumpJournal"),
    (FN_12, DXGIGetDebugInterface1, "DXGIGetDebugInterface1"),
    (FN_13, DXGIReportAdapterConfiguration, "DXGIReportAdapterConfiguration"),
    (FN_14, DXGIRevertToSxS, "DXGIRevertToSxS"),
    (FN_15, PIXBeginCapture, "PIXBeginCapture"),
    (FN_16, PIXEndCapture, "PIXEndCapture"),
    (FN_17, PIXGetCaptureState, "PIXGetCaptureState"),
    (FN_18, SetAppCompatStringPointer, "SetAppCompatStringPointer"),
    (FN_19, UpdateHMDEmulationStatus, "UpdateHMDEmulationStatus"),
);
