//! Read-only memory access abstractions: a live process via `/proc/<pid>/mem` and
//! an offline dump directory (as produced by `cmread capture`).

use crate::procfs::{parse_maps_text, MapRegion};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::{self, File};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

pub trait Memory {
    fn regions(&self) -> &[MapRegion];
    fn read_at(&self, addr: u64, buf: &mut [u8]) -> Result<(), String>;

    fn read_vec(&self, addr: u64, len: usize) -> Result<Vec<u8>, String> {
        let mut buf = vec![0u8; len];
        self.read_at(addr, &mut buf)?;
        Ok(buf)
    }
    fn read_u64(&self, addr: u64) -> Result<u64, String> {
        let mut b = [0u8; 8];
        self.read_at(addr, &mut b)?;
        Ok(u64::from_le_bytes(b))
    }
    fn read_u32(&self, addr: u64) -> Result<u32, String> {
        let mut b = [0u8; 4];
        self.read_at(addr, &mut b)?;
        Ok(u32::from_le_bytes(b))
    }
    fn read_u16(&self, addr: u64) -> Result<u16, String> {
        let mut b = [0u8; 2];
        self.read_at(addr, &mut b)?;
        Ok(u16::from_le_bytes(b))
    }
    fn read_i32(&self, addr: u64) -> Result<i32, String> {
        let mut b = [0u8; 4];
        self.read_at(addr, &mut b)?;
        Ok(i32::from_le_bytes(b))
    }
    fn read_f32(&self, addr: u64) -> Result<f32, String> {
        let mut b = [0u8; 4];
        self.read_at(addr, &mut b)?;
        Ok(f32::from_le_bytes(b))
    }

    /// Read a NUL-terminated printable ASCII string, clamped to the containing mapping.
    fn read_cstr(&self, addr: u64, max_len: usize) -> Result<String, String> {
        if addr == 0 {
            return Err("null string pointer".into());
        }
        let reg = self
            .regions()
            .iter()
            .find(|r| r.contains(addr))
            .ok_or_else(|| format!("0x{addr:x} is not mapped"))?;
        let avail = (reg.end - addr) as usize;
        let n = max_len.min(avail);
        if n == 0 {
            return Err("empty read range".into());
        }
        let mut buf = vec![0u8; n];
        self.read_at(addr, &mut buf)?;
        let z = buf
            .iter()
            .position(|&b| b == 0)
            .ok_or_else(|| "unterminated string".to_string())?;
        buf.truncate(z);
        if buf.iter().any(|&b| !(0x20..=0x7e).contains(&b)) {
            return Err("non-printable string".into());
        }
        String::from_utf8(buf).map_err(|_| "invalid utf8".into())
    }

    fn region_of(&self, addr: u64) -> Option<&MapRegion> {
        self.regions().iter().find(|r| r.contains(addr))
    }
}

/// Live process memory backed by `/proc/<pid>/mem` opened read-only.
pub struct LiveMem {
    pub pid: i32,
    maps: Vec<MapRegion>,
    file: File,
}

impl LiveMem {
    pub fn open(pid: i32) -> Result<Self, String> {
        let text = fs::read_to_string(format!("/proc/{pid}/maps"))
            .map_err(|e| format!("read /proc/{pid}/maps: {e}"))?;
        let maps = parse_maps_text(&text);
        let file = File::open(format!("/proc/{pid}/mem")).map_err(|e| {
            format!("open /proc/{pid}/mem: {e} (root may be required; check yama ptrace_scope)")
        })?;
        Ok(Self { pid, maps, file })
    }
}

impl Memory for LiveMem {
    fn regions(&self) -> &[MapRegion] {
        &self.maps
    }

    fn read_at(&self, addr: u64, buf: &mut [u8]) -> Result<(), String> {
        let mut done = 0usize;
        while done < buf.len() {
            let cur = addr + done as u64;
            match self.file.read_at(&mut buf[done..], cur) {
                Ok(0) => return Err(format!("short read at 0x{cur:x}")),
                Ok(n) => done += n,
                Err(e) => return Err(format!("read 0x{cur:x}: {e}")),
            }
        }
        Ok(())
    }
}

/// Offline memory reconstructed from a directory with `index.txt` and `<start>.bin` files.
pub struct DumpStore {
    regions: Vec<MapRegion>,
    paths: Vec<PathBuf>,
    files: RefCell<HashMap<usize, File>>,
}

impl DumpStore {
    pub fn open(dir: &Path) -> Result<Self, String> {
        let idx = fs::read_to_string(dir.join("index.txt"))
            .map_err(|e| format!("read {}/index.txt: {e}", dir.display()))?;
        let mut rows: Vec<(MapRegion, PathBuf)> = Vec::new();
        for line in idx.lines() {
            let p: Vec<&str> = line.split_whitespace().collect();
            if p.len() < 3 {
                continue;
            }
            let start = u64::from_str_radix(p[0], 16).map_err(|e| e.to_string())?;
            let end = u64::from_str_radix(p[1], 16).map_err(|e| e.to_string())?;
            let got = u64::from_str_radix(p[2], 16).map_err(|e| e.to_string())?;
            let path = p.get(3).copied().unwrap_or("").to_string();
            let file = dir.join(format!("{start:x}.bin"));
            let actual = fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
            let size = actual.min(got).min(end.saturating_sub(start));
            if size == 0 {
                continue;
            }
            rows.push((
                MapRegion {
                    start,
                    end: start + size,
                    perms: "rw-p".into(),
                    offset: 0,
                    path,
                },
                file,
            ));
        }
        rows.sort_by_key(|(r, _)| r.start);
        let regions = rows.iter().map(|(r, _)| r.clone()).collect();
        let paths = rows.into_iter().map(|(_, p)| p).collect();
        Ok(Self {
            regions,
            paths,
            files: RefCell::new(HashMap::new()),
        })
    }
}

impl Memory for DumpStore {
    fn regions(&self) -> &[MapRegion] {
        &self.regions
    }

    fn read_at(&self, addr: u64, buf: &mut [u8]) -> Result<(), String> {
        let idx = self
            .regions
            .iter()
            .position(|r| r.contains(addr))
            .ok_or_else(|| format!("0x{addr:x} not in dump"))?;
        let reg = &self.regions[idx];
        if addr + buf.len() as u64 > reg.end {
            return Err(format!("read crosses dump region end at 0x{addr:x}"));
        }
        if !self.files.borrow().contains_key(&idx) {
            let f = File::open(&self.paths[idx])
                .map_err(|e| format!("open {}: {e}", self.paths[idx].display()))?;
            self.files.borrow_mut().insert(idx, f);
        }
        let files = self.files.borrow();
        let f = files.get(&idx).unwrap();
        let mut done = 0usize;
        while done < buf.len() {
            let off = (addr - reg.start) + done as u64;
            match f.read_at(&mut buf[done..], off) {
                Ok(0) => return Err("short read in dump".into()),
                Ok(n) => done += n,
                Err(e) => return Err(format!("dump read 0x{addr:x}: {e}")),
            }
        }
        Ok(())
    }
}
