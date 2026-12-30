//! Main-thread trampoline: redirect `PlayerRoot.Update` to run CHAMS work on
//! Unity's main thread, then call through to the original Update method.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use crate::api::{Api, ImageInfo, MI_METHOD_PTR, MI_VIRTUAL_PTR};
use crate::log::{log_line, log_once};

static ORIG_UPDATE: AtomicUsize = AtomicUsize::new(0);
static HOOK_CALLS: AtomicU64 = AtomicU64::new(0);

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

/// Replace `PlayerRoot.Update`'s method-pointer slots in its `MethodInfo` with
/// our trampoline. Returns true if the hook was installed.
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
    true
}
