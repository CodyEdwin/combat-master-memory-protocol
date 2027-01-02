//! LD_PRELOAD CHAMS helper for Combat Master (Unity 6000.3.29f1 IL2CPP, Linux x64).
//!
//! Module layout:
//! - `log`: append-only file logger
//! - `api`: validated IL2CPP API table access (build-specific slots + RVAs)
//! - `materials`: through-wall material factory (shader, colour, ZTest, queue)
//! - `chams`: player discovery, renderer→player mapping, per-part visibility, application
//! - `hook`: main-thread trampoline on a per-frame `Update`
//!
//! The library is opt-in: it only does anything once explicitly loaded into the
//! game process. Set `CMCHAMS_LOG` to override the default `/tmp/cmchams.log`.

#![cfg_attr(test, allow(dead_code, unused_imports))]

mod api;
mod chams;
mod cheats;
mod gravity;
mod hook;
mod lobby;
mod log;
mod materials;

use std::fs;
use std::time::Duration;

use api::Api;

const GA_INIT_RVA: usize = 0x35defd0;
const UP_API_TABLE_OFF: usize = api::UP_API_TABLE_OFF;

fn find_module_base(suffix: &str) -> Option<usize> {
    let maps = fs::read_to_string("/proc/self/maps").ok()?;
    for line in maps.lines() {
        let path = line.split_whitespace().last().unwrap_or("");
        if !path.ends_with(suffix) {
            continue;
        }
        let addr = line.split('-').next()?;
        return usize::from_str_radix(addr, 16).ok();
    }
    None
}

/// True once UnityPlayer has filled slot 0 of the API table with `il2cpp_init`.
fn table_ready(unity_base: usize, ga_base: usize) -> bool {
    unsafe { *((unity_base + UP_API_TABLE_OFF) as *const usize) == ga_base + GA_INIT_RVA }
}

fn bootstrap() {
    log::reset_log();
    log::log_line("start: waiting for IL2CPP API table");
    let mut ready = None;
    for _ in 0..1200 {
        if let (Some(unity), Some(ga)) = (
            find_module_base("UnityPlayer.so"),
            find_module_base("GameAssembly.so"),
        ) {
            if table_ready(unity, ga) {
                ready = Some((unity, ga));
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let Some((unity_base, ga_base)) = ready else {
        log::log_line("timed out waiting for IL2CPP API table");
        return;
    };
    log::log_line(&format!(
        "bases unity={unity_base:#x} gameassembly={ga_base:#x}"
    ));
    let api = match unsafe { Api::from_table(unity_base, ga_base) } {
        Ok(api) => {
            log::log_line("api table signature validated");
            api
        }
        Err(e) => {
            log::log_line(&e);
            return;
        }
    };
    let domain = unsafe { (api.domain_get)() };
    if domain.is_null() {
        log::log_line("il2cpp_domain_get returned null");
        return;
    }
    unsafe { api.attach_thread(domain) };
    let images = unsafe { api.images(domain) };
    log::log_line(&format!("domain={domain:p} images={}", images.len()));
    match unsafe { chams::Chams::resolve(api, &images) } {
        Ok(state) => {
            chams::install(state);
            unsafe {
                hook::install(&api, &images);
            }
        }
        Err(e) => log::log_line(&e),
    }
}

#[cfg(not(test))]
extern "C" fn on_load() {
    std::thread::spawn(bootstrap);
}

#[cfg(not(test))]
#[used]
#[link_section = ".init_array"]
static INIT: extern "C" fn() = on_load;
