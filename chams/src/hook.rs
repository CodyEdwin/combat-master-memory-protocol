//! Main-thread hooks:
//! 1. `PlayerRoot.Update` trampoline runs CHAMS work on the Unity main thread.
//! 2. Inline hook on `PlayerArming.GetRandomSpreadDirection` redirects shot
//!    direction vectors to `/tmp/cm_silent_target.txt` (silent aim).

use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use crate::api::{Api, ImageInfo, MI_METHOD_PTR, MI_VIRTUAL_PTR};
use crate::log::{log_line, log_once};

static ORIG_UPDATE: AtomicUsize = AtomicUsize::new(0);
static HOOK_CALLS: AtomicU64 = AtomicU64::new(0);
static SILENT_HOOK_CALLS: AtomicU64 = AtomicU64::new(0);

extern "C" fn update_hook(this: *mut c_void) {
    if HOOK_CALLS.fetch_add(1, Ordering::Relaxed) == 0 {
        log_once(
            "hook-fired",
            "hook fired: PlayerRoot.Update trampoline entered",
        );
    }
    let orig = ORIG_UPDATE.load(Ordering::Acquire);
    if orig != 0 {
        // SAFETY: `orig` is the original PlayerRoot.Update method pointer.
        let f: extern "C" fn(*mut c_void) = unsafe { std::mem::transmute(orig) };
        f(this);
    }
    // CHAMS work runs after the original Update on the same (main) thread.
    crate::chams::on_frame();
}

const SILENT_TARGET_PATH: &str = "/tmp/cm_silent_target.txt";

/// Called after GetRandomSpreadDirection built its List<Vector3> of shot
/// directions (RAX = list pointer). Replace every direction with the silent
/// aim direction when `/tmp/cm_silent_target.txt` is fresh.
extern "C" fn silent_aim_hook(list: *mut c_void) -> *mut c_void {
    if !list.is_null() {
        let call = SILENT_HOOK_CALLS.fetch_add(1, Ordering::Relaxed);
        unsafe { apply_silent_aim(list, call) };
    }
    list
}

unsafe fn apply_silent_aim(list: *mut c_void, call: u64) {
    let Ok(meta) = std::fs::metadata(SILENT_TARGET_PATH) else {
        return;
    };
    if meta
        .modified()
        .ok()
        .and_then(|t| t.elapsed().ok())
        .map(|d| d.as_secs_f32() > 0.5)
        .unwrap_or(true)
    {
        return;
    }
    let Ok(text) = std::fs::read_to_string(SILENT_TARGET_PATH) else {
        return;
    };
    let vals: Vec<f32> = text
        .split_whitespace()
        .filter_map(|x| x.parse::<f32>().ok())
        .collect();
    if vals.len() < 3 || !vals[0].is_finite() || !vals[1].is_finite() || !vals[2].is_finite() {
        return;
    }
    let len = (vals[0] * vals[0] + vals[1] * vals[1] + vals[2] * vals[2]).sqrt();
    if len < 1e-4 {
        return;
    }
    let dir = [vals[0] / len, vals[1] / len, vals[2] / len];

    // List<Vector3>: items ptr at +0x10, size at +0x18; array len at +0x18,
    // element data at +0x20 (12 bytes each).
    let items = *((list as *const u8).add(0x10) as *const *mut u8);
    let size = *((list as *const u8).add(0x18) as *const i32);
    if items.is_null() || size <= 0 || size > 64 {
        return;
    }
    let array_len = *(items.add(0x18) as *const i32);
    let count = size.min(array_len.max(0)) as usize;
    if call < 5 {
        let mut orig = [0f32; 3];
        if count > 0 {
            std::ptr::copy_nonoverlapping(items.add(0x20), orig.as_mut_ptr() as *mut u8, 12);
        }
        log_line(&format!(
            "silent aim shot #{call}: count={count} orig0=({:.3},{:.3},{:.3}) -> ({:.3},{:.3},{:.3})",
            orig[0], orig[1], orig[2], dir[0], dir[1], dir[2]
        ));
    }
    let bytes: [u8; 12] = {
        let mut b = [0u8; 12];
        b[0..4].copy_from_slice(&dir[0].to_le_bytes());
        b[4..8].copy_from_slice(&dir[1].to_le_bytes());
        b[8..12].copy_from_slice(&dir[2].to_le_bytes());
        b
    };
    for i in 0..count {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), items.add(0x20 + i * 12), 12);
    }
}

#[cfg(target_arch = "x86_64")]
core::arch::global_asm!(
    ".global cmaim_silent_trampoline",
    ".type cmaim_silent_trampoline, @function",
    "cmaim_silent_trampoline:",
    "    add rsp, 0x118",
    "    pop rbx",
    "    pop r12",
    "    pop r13",
    "    pop r14",
    "    pop r15",
    "    pop rbp",
    "    mov rdi, rax",
    "    jmp {hook}",
    ".size cmaim_silent_trampoline, .-cmaim_silent_trampoline",
    hook = sym silent_aim_hook,
);

#[cfg(target_arch = "x86_64")]
extern "C" {
    fn mprotect(addr: *mut c_void, len: usize, prot: c_int) -> c_int;
    fn cmaim_silent_trampoline();
}

#[cfg(target_arch = "x86_64")]
unsafe fn install_silent_aim_hook() {
    const EPILOGUE_OFFSET: usize = 0x621;
    const EXPECTED: [u8; 14] = [
        0x48, 0x81, 0xc4, 0x18, 0x01, 0x00, 0x00, // add rsp, 0x118
        0x5b, // pop rbx
        0x41, 0x5c, // pop r12
        0x41, 0x5d, // pop r13
        0x41, 0x5e, // pop r14
    ];
    let method = crate::chams::silent_aim_method_ptr();
    if method.is_null() {
        log_line("silent aim hook: GetRandomSpreadDirection method pointer is null");
        return;
    }
    let mp = *(method.add(MI_METHOD_PTR) as *const usize);
    if mp == 0 {
        log_line("silent aim hook: method pointer is null");
        return;
    }
    let patch_addr = mp + EPILOGUE_OFFSET;
    let got = std::slice::from_raw_parts(patch_addr as *const u8, EXPECTED.len());
    if got != EXPECTED {
        log_line(&format!(
            "silent aim hook: unexpected epilogue bytes at {patch_addr:#x}: {:02x?}",
            got
        ));
        return;
    }
    let page = patch_addr & !0xfff;
    let end = (patch_addr + EXPECTED.len() + 0xfff) & !0xfff;
    if mprotect(page as *mut c_void, end - page, 7) != 0 {
        log_line("silent aim hook: mprotect RWX failed");
        return;
    }
    let tramp = cmaim_silent_trampoline as *const () as usize;
    let mut patch = [0u8; 14];
    patch[0] = 0x49; // mov r11, imm64
    patch[1] = 0xbb;
    patch[2..10].copy_from_slice(&(tramp as u64).to_le_bytes());
    patch[10] = 0x41; // jmp r11
    patch[11] = 0xff;
    patch[12] = 0xe3;
    patch[13] = 0x90;
    std::ptr::copy_nonoverlapping(patch.as_ptr(), patch_addr as *mut u8, patch.len());
    let _ = mprotect(page as *mut c_void, end - page, 5);
    log_line(&format!(
        "silent aim hook installed: method={mp:#x} patch={patch_addr:#x} tramp={tramp:#x}"
    ));
}

/// Replace `PlayerRoot.Update`'s method-pointer slots in its `MethodInfo` with
/// our trampoline, and inline-hook the shot spread direction method.
///
/// # Safety
/// Must only be called after `chams::install` resolved the Update method and
/// the IL2CPP API table has been validated.
pub unsafe fn install(_api: &Api, _images: &[ImageInfo]) -> bool {
    let method = crate::chams::update_method_ptr();
    if method.is_null() {
        log_line("hook: Update method pointer is null");
        return false;
    }
    let mp = *(method.add(MI_METHOD_PTR) as *const usize);
    let vmp = *(method.add(MI_VIRTUAL_PTR) as *const usize);
    if mp == 0 {
        log_line("hook: Update methodPointer is null");
        return false;
    }
    ORIG_UPDATE.store(mp, Ordering::Release);
    let hook = update_hook as *const () as usize;
    *(method.add(MI_METHOD_PTR) as *mut usize) = hook;
    *(method.add(MI_VIRTUAL_PTR) as *mut usize) = hook;
    log_line(&format!(
        "hook installed on Update MethodInfo={method:p} original={mp:#x} virtual={vmp:#x} hook={hook:#x}"
    ));
    #[cfg(target_arch = "x86_64")]
    unsafe {
        install_silent_aim_hook();
    }
    true
}
