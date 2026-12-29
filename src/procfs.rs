//! /proc parsing helpers: memory maps, loaded modules and target process discovery.

use std::collections::BTreeMap;
use std::fs;

#[derive(Debug, Clone)]
pub struct MapRegion {
    pub start: u64,
    pub end: u64,
    pub perms: String,
    pub offset: u64,
    pub path: String,
}

impl MapRegion {
    pub fn size(&self) -> u64 {
        self.end.saturating_sub(self.start)
    }
    pub fn readable(&self) -> bool {
        self.perms.as_bytes().first() == Some(&b'r')
    }
    pub fn writable(&self) -> bool {
        self.perms.as_bytes().get(1) == Some(&b'w')
    }
    pub fn executable(&self) -> bool {
        self.perms.as_bytes().get(2) == Some(&b'x')
    }
    pub fn contains(&self, addr: u64) -> bool {
        addr >= self.start && addr < self.end
    }
}

/// Parse the text of `/proc/<pid>/maps`.
pub fn parse_maps_text(text: &str) -> Vec<MapRegion> {
    let mut out = Vec::new();
    for line in text.lines() {
        // start-end perms offset dev inode [path with spaces]
        let parts: Vec<&str> = line.splitn(6, ' ').collect();
        if parts.len() < 5 {
            continue;
        }
        let range = parts[0];
        let perms = parts[1].to_string();
        let offset = u64::from_str_radix(parts[2], 16).unwrap_or(0);
        let path = parts
            .get(5)
            .map(|s| s.trim_start().to_string())
            .unwrap_or_default();
        let Some((s, e)) = range.split_once('-') else {
            continue;
        };
        let (Ok(start), Ok(end)) = (
            u64::from_str_radix(s, 16),
            u64::from_str_radix(e, 16),
        ) else {
            continue;
        };
        out.push(MapRegion {
            start,
            end,
            perms,
            offset,
            path,
        });
    }
    out
}

#[derive(Debug, Clone)]
pub struct Maps {
    pub pid: i32,
    pub regions: Vec<MapRegion>,
}

impl Maps {
    pub fn read(pid: i32) -> Result<Self, String> {
        let text = fs::read_to_string(format!("/proc/{pid}/maps"))
            .map_err(|e| format!("read /proc/{pid}/maps: {e}"))?;
        Ok(Self {
            pid,
            regions: parse_maps_text(&text),
        })
    }
    pub fn modules(&self) -> Vec<Module> {
        modules_from_regions(&self.regions)
    }
}

#[derive(Debug, Clone)]
pub struct Module {
    pub name: String,
    pub path: String,
    pub base: u64,
    pub end: u64,
    pub size: u64,
    pub executable: bool,
    pub writable: bool,
}

impl Module {
    pub fn is_main_executable(&self) -> bool {
        self.executable && !self.path.contains('/')
    }
}

/// Group mapped regions by backing file into a module table (like a minimal `dl_iterate_phdr`).
pub fn modules_from_regions(regions: &[MapRegion]) -> Vec<Module> {
    let mut groups: BTreeMap<String, (u64, u64, bool, bool)> = BTreeMap::new();
    for r in regions {
        if !r.path.starts_with('/') {
            continue;
        }
        let path = r
            .path
            .strip_suffix(" (deleted)")
            .unwrap_or(&r.path)
            .to_string();
        let e = groups
            .entry(path)
            .or_insert((r.start, r.end, false, false));
        e.0 = e.0.min(r.start);
        e.1 = e.1.max(r.end);
        e.2 |= r.executable();
        e.3 |= r.writable();
    }
    let mut v: Vec<Module> = groups
        .into_iter()
        .map(|(path, (base, end, executable, writable))| {
            let name = path.rsplit('/').next().unwrap_or(&path).to_string();
            Module {
                name,
                path,
                base,
                end,
                size: end - base,
                executable,
                writable,
            }
        })
        .collect();
    v.sort_by_key(|m| m.base);
    v
}

/// Find the running Combat Master process by scanning `/proc`.
pub fn discover_pid() -> Result<i32, String> {
    let mut found: Vec<(i32, String)> = Vec::new();
    let rd = fs::read_dir("/proc").map_err(|e| format!("read /proc: {e}"))?;
    for ent in rd.flatten() {
        let fname = ent.file_name();
        let fname = fname.to_string_lossy();
        let Ok(pid) = fname.parse::<i32>() else {
            continue;
        };
        let comm = fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
        let comm = comm.trim();
        let exe = fs::read_link(format!("/proc/{pid}/exe"))
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        if comm.starts_with("CombatMaster")
            || exe.ends_with("CombatMaster.x86_64")
            || exe.contains("/Combat Master/CombatMaster.x86_64")
        {
            found.push((pid, exe));
        }
    }
    match found.len() {
        0 => Err("Combat Master process not found in /proc (is the game running?)".into()),
        1 => Ok(found[0].0),
        _ => Err(format!(
            "multiple Combat Master processes found (pass --pid): {found:?}"
        )),
    }
}

/// For a given region list and path suffix, find the module base.
pub fn find_module<'a>(modules: &'a [Module], suffix: &str) -> Option<&'a Module> {
    modules.iter().find(|m| m.name == suffix || m.path.ends_with(suffix))
}
