#![allow(clippy::print_literal)]
use cmread::il2cpp::{
    find_classes, read_all_fields, read_class_at, read_fields, scan_classes, ClassInfo, FieldInfo,
};
use cmread::mem::{DumpStore, LiveMem, Memory};
use cmread::procfs::discover_pid;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::process::ExitCode;

extern "C" {
    fn signal(sig: i32, handler: usize) -> usize;
}

fn restore_sigpipe() {
    const SIGPIPE: i32 = 13;
    const SIG_DFL: usize = 0;
    unsafe {
        signal(SIGPIPE, SIG_DFL);
    }
}

#[derive(Default)]
struct Opts {
    pid: Option<i32>,
    dir: Option<String>,
    image: Option<String>,
    name: Option<String>,
    filter: Option<String>,
    count: bool,
    verbose: bool,
    limit: Option<usize>,
    command: String,
    params: Vec<String>,
}

fn parse_args() -> Result<Opts, String> {
    let mut o = Opts::default();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        let next = |i: &mut usize| -> Result<String, String> {
            *i += 1;
            args.get(*i)
                .cloned()
                .ok_or_else(|| format!("missing value after {a}"))
        };
        match a.as_str() {
            "--pid" => o.pid = Some(next(&mut i)?.parse().map_err(|_| "bad --pid")?),
            "--dir" => o.dir = Some(next(&mut i)?),
            "--image" => o.image = Some(next(&mut i)?),
            "--name" => o.name = Some(next(&mut i)?),
            "--filter" => o.filter = Some(next(&mut i)?),
            "--count" => o.count = true,
            "--verbose" | "-v" => o.verbose = true,
            "--limit" => o.limit = Some(next(&mut i)?.parse().map_err(|_| "bad --limit")?),
            "--help" | "-h" => {
                o.command = "help".into();
                return Ok(o);
            }
            s if s.starts_with("--") => return Err(format!("unknown option {s}")),
            _ => {
                if o.command.is_empty() {
                    o.command = a.clone();
                } else {
                    o.params.push(a.clone());
                }
            }
        }
        i += 1;
    }
    if o.command.is_empty() {
        o.command = "help".into();
    }
    Ok(o)
}

fn print_help() {
    println!(
        "cmread - read-only external memory inspector for Combat Master (Unity 6.3 IL2CPP)\n\
         \n\
         USAGE:\n  cmread [--pid PID | --dir DUMPDIR] <command> [options]\n\
         \n\
         COMMANDS:\n\
           modules [--filter S]          Enumerate loaded modules (base/size/perms/path)\n\
           maps [--filter S]             List /proc/PID/maps regions\n\
           classes [--image S] [--name S] [--count] [--limit N]\n\
                                         Scan live/dumped memory for Il2CppClass objects\n\
           show-class <query>            Show class metadata and field list\n\
           fields <query>                List fields (offset/flags/type/name) of matching classes\n\
           players                       Walk PlayerRoot.AllPlayers -> team/health/position/view\n\
           statics [--image S] [--name S] List initialized static fields and current values\n\
           find-field <substr> [--image S] Search field names across initialized classes\n\
           object <addr>                 Decode a live managed object (klass + instance fields)\n\
           find-objects <class>          Find live instances whose klass pointer equals class\n\
           floats <addr> [count]         Read consecutive little-endian f32 values\n\
           str <addr> [addr...]          Read and print NUL-terminated strings\n\
           hexdump <addr> [len]          Hex+ASCII dump (debug helper)\n\
           capture <outdir>              Dump writable regions + maps to an offline dir\n\
         \n\
         GLOBAL:\n\
           --pid PID     target process (default: discover CombatMaster.x86_64 in /proc)\n\
           --dir DIR     read from an offline dump directory instead of a live process\n\
         \n\
         Live /proc/<pid>/mem reads need root when yama ptrace_scope=1."
    );
}

fn open_mem(o: &Opts) -> Result<Box<dyn Memory>, String> {
    if let Some(dir) = &o.dir {
        Ok(Box::new(DumpStore::open(Path::new(dir))?))
    } else {
        let pid = match o.pid {
            Some(p) => p,
            None => discover_pid()?,
        };
        Ok(Box::new(LiveMem::open(pid)?))
    }
}

fn source_label(o: &Opts) -> String {
    match (&o.dir, &o.pid) {
        (Some(d), _) => format!("dump:{d}"),
        (None, Some(p)) => format!("live pid={p}"),
        (None, None) => format!(
            "live pid={}",
            discover_pid()
                .map(|p| p.to_string())
                .unwrap_or_else(|_| "?".into())
        ),
    }
}

fn cmd_modules(o: &Opts) -> Result<(), String> {
    let mem = open_mem(o)?;
    let mods = cmread::procfs::modules_from_regions(mem.regions());
    println!("source: {}", source_label(o));
    if let Some(pid) = o.pid {
        println!("pid={pid}");
    } else if o.dir.is_none() {
        if let Ok(pid) = discover_pid() {
            println!("pid={pid}");
        }
    }
    println!(
        "{:<18} {:>10} {:>10} {:<5} {}",
        "BASE", "SIZE", "END", "PERMS", "MODULE"
    );
    let mut shown = 0usize;
    for m in &mods {
        if let Some(f) = &o.filter {
            let fl = f.to_lowercase();
            if !m.name.to_lowercase().contains(&fl) && !m.path.to_lowercase().contains(&fl) {
                continue;
            }
        }
        let perms = format!(
            "{}{}{}",
            if m.executable { 'x' } else { '-' },
            if m.writable { 'w' } else { '-' },
            '-'
        );
        println!(
            "0x{:016x} {:>10} 0x{:016x} {:<5} {}",
            m.base, m.size, m.end, perms, m.path
        );
        shown += 1;
    }
    println!("modules: {} shown / {} total", shown, mods.len());
    Ok(())
}

fn cmd_maps(o: &Opts) -> Result<(), String> {
    let mem = open_mem(o)?;
    println!("source: {}", source_label(o));
    let mut shown = 0usize;
    for r in mem.regions() {
        if let Some(f) = &o.filter {
            let fl = f.to_lowercase();
            if !r.path.to_lowercase().contains(&fl) {
                continue;
            }
        }
        println!(
            "0x{:016x}-0x{:016x} {:<5} {:>10} {}",
            r.start,
            r.end,
            r.perms,
            r.size(),
            r.path
        );
        shown += 1;
    }
    println!("regions: {} shown / {} total", shown, mem.regions().len());
    Ok(())
}

fn cmd_classes(o: &Opts) -> Result<(), String> {
    let mem = open_mem(o)?;
    let classes = scan_classes(mem.as_ref());
    let img = o.image.as_ref().map(|s| s.to_lowercase());
    let name = o.name.as_ref().map(|s| s.to_lowercase());
    let matched: Vec<_> = classes
        .iter()
        .filter(|c| {
            img.as_ref()
                .map(|s| c.image.to_lowercase().contains(s))
                .unwrap_or(true)
                && name
                    .as_ref()
                    .map(|s| c.full_name().to_lowercase().contains(s))
                    .unwrap_or(true)
        })
        .collect();
    println!("source: {}", source_label(o));
    println!("classes scanned: {}", classes.len());
    println!("classes matched: {}", matched.len());
    if o.count {
        return Ok(());
    }
    let limit = o.limit.unwrap_or(200);
    for c in matched
        .iter()
        .take(if limit == 0 { usize::MAX } else { limit })
    {
        println!(
            "0x{:016x}  {:<38} {:<34} fields={} methods={} sz=0x{:x}",
            c.addr,
            c.image,
            c.full_name(),
            c.field_count,
            c.method_count,
            c.instance_size
        );
    }
    Ok(())
}

fn print_fields(mem: &dyn Memory, c: &ClassInfo) -> Result<(), String> {
    let fields = read_fields(mem, c)?;
    if fields.is_empty() {
        println!(
            "  (no fields: ptr=0x{:x} count={})",
            c.fields, c.field_count
        );
        return Ok(());
    }
    println!(
        "  {:<10} {:<10} {:<8} {:<10} {}",
        "OFFSET", "TOKEN", "KIND", "ATTRS", "NAME"
    );
    for f in &fields {
        println!(
            "  0x{:04x}    0x{:06x}  {:<8} 0x{:04x}     {}{} @0x{:x}",
            f.offset,
            f.token & 0x00ff_ffff,
            f.type_kind_name(),
            f.type_attrs,
            f.name,
            if f.is_static() { "  [static]" } else { "" },
            f.type_ptr
        );
    }
    Ok(())
}

fn cmd_show_class(o: &Opts) -> Result<(), String> {
    let query = o
        .params
        .first()
        .ok_or_else(|| "usage: show-class <ns.Name|Name>".to_string())?;
    let mem = open_mem(o)?;
    let classes = scan_classes(mem.as_ref());
    let found = find_classes(&classes, query);
    if found.is_empty() {
        println!(
            "no class matched {query:?} ({} classes scanned)",
            classes.len()
        );
        return Ok(());
    }
    for c in found.iter().take(8) {
        println!("class {} (addr 0x{:x})", c.full_name(), c.addr);
        println!("  image:          {}", c.image);
        println!("  namespace:      {:?}", c.namespace);
        println!("  name:           {:?}", c.name);
        println!("  parent:         0x{:x}", c.parent);
        println!("  instance_size:  0x{:x}", c.instance_size);
        println!(
            "  flags:          0x{:08x}  token: 0x{:08x}",
            c.flags, c.token
        );
        println!(
            "  methods={} properties={} fields={}",
            c.method_count, c.property_count, c.field_count
        );
        println!("  fields_ptr:     0x{:x}", c.fields);
        println!("  static_fields:  0x{:x}", c.static_fields);
        print_fields(mem.as_ref(), c)?;
    }
    Ok(())
}

fn cmd_fields(o: &Opts) -> Result<(), String> {
    if o.params.is_empty() {
        return Err("usage: fields <ns.Name|Name> [more queries...]".into());
    }
    let mem = open_mem(o)?;
    let classes = scan_classes(mem.as_ref());
    for query in &o.params {
        let found = find_classes(&classes, query);
        if found.is_empty() {
            println!(
                "no class matched {query:?} ({} classes scanned)",
                classes.len()
            );
            continue;
        }
        for c in found.iter().take(4) {
            println!(
                "class {} (addr 0x{:x}, image {}) fields_ptr=0x{:x}",
                c.full_name(),
                c.addr,
                c.image,
                c.fields
            );
            print_fields(mem.as_ref(), c)?;
        }
    }
    Ok(())
}

fn format_value(mem: &dyn Memory, addr: u64, kind: u8) -> String {
    match kind {
        0x02 => {
            let mut b = [0u8; 1];
            mem.read_at(addr, &mut b)
                .map(|_| format!("{}", b[0] != 0))
                .unwrap_or("<err>".into())
        }
        0x04 | 0x06 => mem
            .read_i32(addr)
            .map(|v| format!("{v}"))
            .unwrap_or("<err>".into()),
        0x05 | 0x07 => mem
            .read_u32(addr)
            .map(|v| format!("{v}"))
            .unwrap_or("<err>".into()),
        0x08 => mem
            .read_i32(addr)
            .map(|v| format!("{v}"))
            .unwrap_or("<err>".into()),
        0x09 => mem
            .read_u32(addr)
            .map(|v| format!("{v}"))
            .unwrap_or("<err>".into()),
        0x0c => mem
            .read_f32(addr)
            .map(|v| format!("{v}"))
            .unwrap_or("<err>".into()),
        0x0a | 0x0b => mem
            .read_u64(addr)
            .map(|v| format!("0x{v:x}"))
            .unwrap_or("<err>".into()),
        0x0e | 0x12 | 0x14 | 0x15 | 0x1c | 0x1d => mem
            .read_u64(addr)
            .map(|v| format!("0x{v:x}"))
            .unwrap_or("<err>".into()),
        _ => {
            // Inline value type (Vector3, quaternion, struct): show raw bytes + f32 hint.
            let mut b = [0u8; 16];
            if mem.read_at(addr, &mut b).is_err() {
                return "<err>".into();
            }
            let hex: Vec<String> = b.iter().map(|x| format!("{x:02x}")).collect();
            let f: Vec<f32> = (0..4)
                .map(|k| f32::from_le_bytes(b[k * 4..k * 4 + 4].try_into().unwrap()))
                .collect();
            format!(
                "[{}] f32=({:.4},{:.4},{:.4},{:.4})",
                hex.join(" "),
                f[0],
                f[1],
                f[2],
                f[3]
            )
        }
    }
}

fn cmd_floats(o: &Opts) -> Result<(), String> {
    let a = o
        .params
        .first()
        .ok_or_else(|| "usage: floats <addr> [count]".to_string())?;
    let addr = parse_addr(a)?;
    let count: usize = o.params.get(1).and_then(|s| s.parse().ok()).unwrap_or(8);
    let mem = open_mem(o)?;
    for i in 0..count {
        let v = mem.read_f32(addr + (i * 4) as u64)?;
        println!("0x{:x}: {:.6}", addr + (i * 4) as u64, v);
    }
    Ok(())
}

fn cmd_statics(o: &Opts) -> Result<(), String> {
    let mem = open_mem(o)?;
    let classes = scan_classes(mem.as_ref());
    let img = o.image.as_ref().map(|s| s.to_lowercase());
    let name = o.name.as_ref().map(|s| s.to_lowercase());
    let mut shown = 0usize;
    for c in &classes {
        if c.fields == 0 || c.field_count == 0 {
            continue;
        }
        if let Some(s) = &img {
            if !c.image.to_lowercase().contains(s) {
                continue;
            }
        }
        let Ok(fields) = read_fields(mem.as_ref(), c) else {
            continue;
        };
        for f in fields {
            if !f.is_static() {
                continue;
            }
            if let Some(s) = &name {
                if !c.full_name().to_lowercase().contains(s) && !f.name.to_lowercase().contains(s) {
                    continue;
                }
            }
            let addr = c.static_fields.wrapping_add(f.offset as u64);
            let val = if c.static_fields == 0 {
                "<no static_fields>".to_string()
            } else {
                format_value(mem.as_ref(), addr, f.type_kind)
            };
            println!(
                "{:<55} {:<10} +0x{:x} {:<16} = {}",
                c.full_name(),
                f.type_kind_name(),
                f.offset,
                f.name,
                val
            );
            shown += 1;
            if shown >= 500 {
                println!("... (truncated at 500; refine --image/--name)");
                return Ok(());
            }
        }
    }
    println!("static fields shown: {shown}");
    Ok(())
}

fn print_object(mem: &dyn Memory, addr: u64) -> Result<(), String> {
    let klass = mem.read_u64(addr)?;
    let c = match cmread::il2cpp::read_class_at(mem, klass) {
        Ok(c) => c,
        Err(e) => {
            println!("object 0x{addr:x}: klass 0x{klass:x}: {e}");
            return Ok(());
        }
    };
    println!(
        "object 0x{addr:x}: class {} (klass 0x{:x}, image {})",
        c.full_name(),
        klass,
        c.image
    );
    let fields = read_all_fields(mem, &c)?;
    let mut rows: Vec<_> = fields.into_iter().filter(|f| !f.is_static()).collect();
    rows.sort_by_key(|f| f.offset);
    for f in rows {
        let faddr = addr + f.offset as u64;
        let val = format_value(mem, faddr, f.type_kind);
        println!(
            "  +0x{:04x} {:<12} {:<34} = {}",
            f.offset,
            f.type_kind_name(),
            f.name,
            val
        );
    }
    Ok(())
}

fn cmd_object(o: &Opts) -> Result<(), String> {
    if o.params.is_empty() {
        return Err("usage: object <addr> [addr...]".into());
    }
    let mem = open_mem(o)?;
    for a in &o.params {
        let addr = parse_addr(a)?;
        print_object(mem.as_ref(), addr)?;
    }
    Ok(())
}

fn find_objects_of_class(mem: &dyn Memory, klass: u64) -> Vec<u64> {
    let mut objs = Vec::new();
    const CHUNK: u64 = 8 * 1024 * 1024;
    for reg in mem.regions() {
        if !reg.readable() || !reg.writable() {
            continue;
        }
        let size = reg.size();
        if !(0x1000..=512 * 1024 * 1024).contains(&size) {
            continue;
        }
        let mut off = 0u64;
        while off < size {
            let want = CHUNK.min(size - off) as usize;
            let n8 = want & !7usize;
            if n8 == 0 {
                break;
            }
            if let Ok(buf) = mem.read_vec(reg.start + off, n8) {
                for i in (0..n8).step_by(8) {
                    let v = u64::from_le_bytes(buf[i..i + 8].try_into().unwrap());
                    if v == klass {
                        objs.push(reg.start + off + i as u64);
                    }
                }
            }
            off += CHUNK;
        }
    }
    objs
}

fn obj_fields(
    mem: &dyn Memory,
    addr: u64,
) -> Result<(ClassInfo, HashMap<String, FieldInfo>), String> {
    let klass = mem.read_u64(addr)?;
    let c = read_class_at(mem, klass)?;
    let fields = read_all_fields(mem, &c)?;
    let mut map = HashMap::new();
    for f in fields {
        if !f.is_static() {
            map.entry(f.name.clone()).or_insert(f);
        }
    }
    Ok((c, map))
}

fn read_vec3(mem: &dyn Memory, addr: u64) -> Option<[f32; 3]> {
    let b = mem.read_vec(addr, 12).ok()?;
    Some([
        f32::from_le_bytes(b[0..4].try_into().ok()?),
        f32::from_le_bytes(b[4..8].try_into().ok()?),
        f32::from_le_bytes(b[8..12].try_into().ok()?),
    ])
}

fn list_elements(mem: &dyn Memory, list: u64) -> Vec<u64> {
    if list == 0 {
        return Vec::new();
    }
    let items = mem.read_u64(list + 0x10).unwrap_or(0);
    let size = mem.read_u32(list + 0x18).unwrap_or(0) as usize;
    if items == 0 || size == 0 || size > 256 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(size);
    for i in 0..size {
        if let Ok(v) = mem.read_u64(items + 0x20 + (i as u64) * 8) {
            if v != 0 {
                out.push(v);
            }
        }
    }
    out
}

/// Locate the active team scoreboard and return (team0 NetPlayerData set, team1 set).
fn scoreboard_teams(
    mem: &dyn Memory,
    classes: &[ClassInfo],
    mode_name: &str,
) -> (HashSet<u64>, HashSet<u64>) {
    let all: [(&str, &str, &str); 6] = [
        ("KcScoreboard", "_bluePlayers", "_redPlayers"),
        ("TdmScoreboard", "_bluePlayers", "_redPlayers"),
        ("SNDScoreBoard", "_bluePlayers", "_redPlayers"),
        ("CTFScoreBoard", "_bluePlayers", "_redPlayers"),
        ("DOScoreBoard", "_playerTeamPlayers", "_enemyTeamPlayers"),
        ("DSScoreBoard", "_playerTeamPlayers", "_enemyTeamPlayers"),
    ];
    let wanted: Option<&str> = if mode_name.contains("KC") {
        Some("KcScoreboard")
    } else if mode_name.contains("TDM") {
        Some("TdmScoreboard")
    } else if mode_name.contains("SND") {
        Some("SNDScoreBoard")
    } else if mode_name.contains("CTF") {
        Some("CTFScoreBoard")
    } else if mode_name.contains("DO") {
        Some("DOScoreBoard")
    } else if mode_name.contains("DS") {
        Some("DSScoreBoard")
    } else {
        None
    };
    let candidates = all
        .iter()
        .filter(|(n, _, _)| wanted.map(|w| w == *n).unwrap_or(true));
    for (cls_name, f0, f1) in candidates {
        let Some(sb) = find_classes(classes, cls_name).into_iter().next() else {
            continue;
        };
        for addr in find_objects_of_class(mem, sb.addr) {
            let Ok((_, f)) = obj_fields(mem, addr) else {
                continue;
            };
            let (Some(bf), Some(rf)) = (f.get(*f0), f.get(*f1)) else {
                continue;
            };
            let bl = mem.read_u64(addr + bf.offset as u64).unwrap_or(0);
            let rl = mem.read_u64(addr + rf.offset as u64).unwrap_or(0);
            if bl < 0x10000 || rl < 0x10000 {
                continue;
            }
            let bs = list_elements(mem, bl);
            let rs = list_elements(mem, rl);
            if !bs.is_empty() && !rs.is_empty() && bs.len() <= 64 && rs.len() <= 64 {
                // validate elements look like managed object pointers (high canonical heap)
                let ok = bs.iter().chain(rs.iter()).all(|&p| p >= 0x1000_0000_0000);
                if ok {
                    return (bs.into_iter().collect(), rs.into_iter().collect());
                }
            }
        }
    }
    (HashSet::new(), HashSet::new())
}

/// Resolve the live game-mode system object and its class short name.
fn detect_game_mode(mem: &dyn Memory, classes: &[ClassInfo]) -> Option<(String, u64)> {
    let base = find_classes(classes, "BaseGameModeSystem")
        .into_iter()
        .next()?
        .clone();
    let fields = read_fields(mem, &base).ok()?;
    let off = fields
        .iter()
        .find(|f| f.name == "Ref" && f.is_static())
        .map(|f| f.offset as u64)?;
    if base.static_fields == 0 {
        return None;
    }
    let ptr = mem.read_u64(base.static_fields + off).ok()?;
    if ptr == 0 {
        return None;
    }
    let klass = mem.read_u64(ptr).ok()?;
    let c = read_class_at(mem, klass).ok()?;
    Some((c.name.clone(), ptr))
}

fn vec3_str(v: Option<[f32; 3]>) -> String {
    match v {
        Some(a) => format!("({:.3}, {:.3}, {:.3})", a[0], a[1], a[2]),
        None => "<none>".into(),
    }
}

fn cmd_players(o: &Opts) -> Result<(), String> {
    let mem = open_mem(o)?;
    let classes = scan_classes(mem.as_ref());
    let pr = find_classes(&classes, "CombatMaster.Battle.Gameplay.Player.PlayerRoot")
        .into_iter()
        .next()
        .or_else(|| find_classes(&classes, "PlayerRoot").into_iter().next())
        .ok_or("PlayerRoot class not found (is a match running?)")?
        .clone();
    let pr_fields = read_fields(mem.as_ref(), &pr)?;
    let static_off = |name: &str| {
        pr_fields
            .iter()
            .find(|f| f.name == name && f.is_static())
            .map(|f| f.offset as u64)
    };
    let off_my = static_off("MyPlayer").unwrap_or(0x8);
    let off_all = static_off("AllPlayers").unwrap_or(0x18);
    let sf = pr.static_fields;
    if sf == 0 {
        return Err("PlayerRoot.static_fields is null (not in a match?)".into());
    }
    let my_player = mem.read_u64(sf + off_my).unwrap_or(0);
    let all_list = mem.read_u64(sf + off_all).unwrap_or(0);
    let roots = list_elements(mem.as_ref(), all_list);
    let mode = detect_game_mode(mem.as_ref(), &classes);
    let mode_name = mode
        .as_ref()
        .map(|(n, _)| n.clone())
        .unwrap_or_else(|| "?".into());
    let is_ffa = mode_name.contains("DMGameModeSystem")
        || mode_name.contains("BRGameModeSystem")
        || mode_name.contains("TUTGameModeSystem")
        || mode_name.contains("WorkoutGameModeSystem");
    let (blue, red) = if is_ffa {
        (HashSet::new(), HashSet::new())
    } else {
        scoreboard_teams(mem.as_ref(), &classes, &mode_name)
    };
    println!(
        "source: {}  mode={} players={} my_player=0x{:x}  teammap blue={} red={}",
        source_label(o),
        mode_name,
        roots.len(),
        my_player,
        blue.len(),
        red.len()
    );
    println!(
        "{:<3} {:<14} {:<8} {:<6} {:<7} {:<5} {:<24} {:<10} {:<14} {:<24}",
        "#",
        "PlayerRoot",
        "Team",
        "HP",
        "Armor",
        "Owner",
        "Position(root)",
        "Yaw/Pitch",
        "CameraPos",
        "NetworkId"
    );
    for (i, &root) in roots.iter().enumerate() {
        let Ok((_, f)) = obj_fields(mem.as_ref(), root) else {
            continue;
        };
        let get_ptr = |name: &str| -> u64 {
            f.get(name)
                .and_then(|fi| mem.read_u64(root + fi.offset as u64).ok())
                .unwrap_or(0)
        };
        let get_bool = |name: &str| -> bool {
            f.get(name)
                .and_then(|fi| {
                    let mut b = [0u8; 1];
                    mem.read_at(root + fi.offset as u64, &mut b)
                        .ok()
                        .map(|_| b[0] != 0)
                })
                .unwrap_or(false)
        };
        let health_p = get_ptr("_playerHealth");
        let move_p = get_ptr("_playerMovement");
        let cam_p = get_ptr("_cameraController");
        let ai_p = get_ptr("_playerAI");
        let net = get_ptr("_cachedPlayerData");
        let pos_root = f
            .get("_lastMyPositionSpectatorHeard")
            .and_then(|fi| read_vec3(mem.as_ref(), root + fi.offset as u64));
        // network id: u32 connection, u32 entity
        let (conn, ent) = f
            .get("_cachedNetworkId")
            .map(|fi| {
                let a = root + fi.offset as u64;
                (
                    mem.read_u32(a).unwrap_or(0),
                    mem.read_u32(a + 4).unwrap_or(0),
                )
            })
            .unwrap_or((0, 0));
        // health
        let mut hp = 0i32;
        let mut armor = 0i32;
        if health_p != 0 {
            if let Ok((_, hf)) = obj_fields(mem.as_ref(), health_p) {
                hp = hf
                    .get("_lastKnowHealth")
                    .and_then(|x| mem.read_i32(health_p + x.offset as u64).ok())
                    .unwrap_or(0);
                armor = hf
                    .get("_lastKnowArmor")
                    .and_then(|x| mem.read_i32(health_p + x.offset as u64).ok())
                    .unwrap_or(0);
            }
        }
        // movement
        let mut move_pos = None;
        let mut tick_yaw = 0.0f32;
        let mut tick_pitch = 0.0f32;
        let mut vertical_rot = 0.0f32;
        let mut head_rot = None;
        let mut velocity = None;
        if move_p != 0 {
            if let Ok((_, mf)) = obj_fields(mem.as_ref(), move_p) {
                move_pos = mf
                    .get("_lastExecuteResultWorldPosition")
                    .and_then(|x| read_vec3(mem.as_ref(), move_p + x.offset as u64));
                tick_yaw = mf
                    .get("_tickLookYaw")
                    .and_then(|x| mem.read_f32(move_p + x.offset as u64).ok())
                    .unwrap_or(0.0);
                tick_pitch = mf
                    .get("_tickLookPitch")
                    .and_then(|x| mem.read_f32(move_p + x.offset as u64).ok())
                    .unwrap_or(0.0);
                vertical_rot = mf
                    .get("_verticalRotation")
                    .and_then(|x| mem.read_f32(move_p + x.offset as u64).ok())
                    .unwrap_or(0.0);
                head_rot = mf
                    .get("_headRotation")
                    .and_then(|x| read_vec3(mem.as_ref(), move_p + x.offset as u64));
                velocity = mf
                    .get("<Velocity>k__BackingField")
                    .and_then(|x| read_vec3(mem.as_ref(), move_p + x.offset as u64));
            }
        }
        // camera
        let mut cam_pos = None;
        let mut cam_rot = None;
        let mut cam_accum = None;
        if cam_p != 0 {
            if let Ok((_, cf)) = obj_fields(mem.as_ref(), cam_p) {
                cam_pos = cf
                    .get("_targetPos")
                    .and_then(|x| read_vec3(mem.as_ref(), cam_p + x.offset as u64));
                cam_rot = cf
                    .get("_previousWorldRotation")
                    .and_then(|x| read_vec3(mem.as_ref(), cam_p + x.offset as u64));
                cam_accum = cf
                    .get("_accumulativeWorldRotation")
                    .and_then(|x| read_vec3(mem.as_ref(), cam_p + x.offset as u64));
            }
        }
        let team = if blue.contains(&net) {
            "blue"
        } else if red.contains(&net) {
            "red"
        } else if is_ffa {
            "ffa"
        } else {
            "?"
        };
        // Raw AI team field (used as a hint for bot teams)
        let ai_team = if ai_p != 0 {
            obj_fields(mem.as_ref(), ai_p)
                .ok()
                .and_then(|(_, af)| {
                    af.get("_myTeam")
                        .and_then(|x| mem.read_u32(ai_p + x.offset as u64).ok())
                })
                .unwrap_or(0)
        } else {
            0
        };
        let (yaw, pitch) = match cam_rot {
            Some(r) => (r[1], r[0]),
            None => (tick_yaw, tick_pitch),
        };
        let owner = if root == my_player {
            "ME"
        } else if get_bool("IsOwner") {
            "yes"
        } else {
            "no"
        };
        println!(
            "{:<3} 0x{:<12x} {:<8} {:<6} {:<7} {:<5} {:<24} {:<10} {:<14} {:<24}",
            i,
            root,
            team,
            hp,
            armor,
            owner,
            vec3_str(pos_root),
            format!("{:.1}/{:.1}", yaw, pitch),
            vec3_str(cam_pos),
            format!("{}:{}", conn, ent),
        );
        if o.verbose || o.filter.is_some() {
            println!(
                "    move_pos={} vel={} head_rot={} vertical_rot={:.3} tick_yaw={:.3} tick_pitch={:.3} cam_root={} cam_accum={} real={} ai_team={} net=0x{:x}",
                vec3_str(move_pos),
                vec3_str(velocity),
                vec3_str(head_rot),
                vertical_rot,
                tick_yaw,
                tick_pitch,
                vec3_str(cam_rot),
                vec3_str(cam_accum),
                get_bool("<IsRealPlayer>k__BackingField"),
                ai_team,
                net
            );
        }
    }
    Ok(())
}

fn cmd_find_objects(o: &Opts) -> Result<(), String> {
    let query = o
        .params
        .first()
        .ok_or_else(|| "usage: find-objects <class> [--limit N]".to_string())?;
    let mem = open_mem(o)?;
    let classes = scan_classes(mem.as_ref());
    let found = find_classes(&classes, query);
    if found.is_empty() {
        println!(
            "no class matched {query:?} ({} classes scanned)",
            classes.len()
        );
        return Ok(());
    }
    let c = found[0];
    if found.len() > 1 {
        println!(
            "note: {} classes matched; using {}",
            found.len(),
            c.full_name()
        );
    }
    println!("class {} @0x{:x} image={}", c.full_name(), c.addr, c.image);
    let objs = find_objects_of_class(mem.as_ref(), c.addr);
    println!("objects found: {}", objs.len());
    let limit = o.limit.unwrap_or(10);
    for addr in objs
        .iter()
        .take(if limit == 0 { usize::MAX } else { limit })
    {
        print_object(mem.as_ref(), *addr)?;
    }
    Ok(())
}

fn cmd_find_field(o: &Opts) -> Result<(), String> {
    let pat = o
        .params
        .first()
        .ok_or_else(|| "usage: find-field <substr> [--image S]".to_string())?
        .to_lowercase();
    let mem = open_mem(o)?;
    let classes = scan_classes(mem.as_ref());
    let img = o.image.as_ref().map(|s| s.to_lowercase());
    let mut n = 0usize;
    for c in &classes {
        if c.fields == 0 || c.field_count == 0 {
            continue;
        }
        if let Some(s) = &img {
            if !c.image.to_lowercase().contains(s) {
                continue;
            }
        }
        let Ok(fields) = read_fields(mem.as_ref(), c) else {
            continue;
        };
        for f in fields {
            if f.name.to_lowercase().contains(&pat) {
                println!(
                    "{}  [{}{}] +0x{:x} {:<10} {}",
                    c.full_name(),
                    f.type_kind_name(),
                    if f.is_static() { ",static" } else { "" },
                    f.offset,
                    c.image,
                    f.name
                );
                n += 1;
            }
        }
    }
    println!("field name matches: {n}");
    Ok(())
}

fn cmd_str(o: &Opts) -> Result<(), String> {
    if o.params.is_empty() {
        return Err("usage: str <addr> [addr...]".into());
    }
    let mem = open_mem(o)?;
    for p in &o.params {
        let addr = parse_addr(p)?;
        match mem.read_cstr(addr, 256) {
            Ok(s) => println!("0x{addr:x}: {s:?}"),
            Err(e) => println!("0x{addr:x}: <{e}>"),
        }
    }
    Ok(())
}

fn cmd_hexdump(o: &Opts) -> Result<(), String> {
    let a = o
        .params
        .first()
        .ok_or_else(|| "usage: hexdump <addr> [len]".to_string())?;
    let addr = parse_addr(a)?;
    let len: usize = o
        .params
        .get(1)
        .map(|s| parse_addr(s).map(|v| v as usize))
        .transpose()?
        .unwrap_or(256);
    let mem = open_mem(o)?;
    let data = mem.read_vec(addr, len)?;
    for (i, chunk) in data.chunks(16).enumerate() {
        let a = addr + (i * 16) as u64;
        let hex: String = chunk
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<Vec<_>>()
            .join(" ");
        let ascii: String = chunk
            .iter()
            .map(|&b| {
                if (0x20..0x7f).contains(&b) {
                    b as char
                } else {
                    '.'
                }
            })
            .collect();
        println!("{a:012x}  {hex:<47}  {ascii}");
    }
    Ok(())
}

fn parse_addr(s: &str) -> Result<u64, String> {
    if let Some(h) = s.strip_prefix("0x") {
        u64::from_str_radix(h, 16).map_err(|_| format!("bad address {s:?}"))
    } else {
        s.parse::<u64>().map_err(|_| format!("bad address {s:?}"))
    }
}

/// Dump every readable+writable mapping of a live process to `<outdir>/<start>.bin`
/// plus `index.txt` and `maps.txt`.
fn cmd_capture(o: &Opts) -> Result<(), String> {
    let outdir = o
        .params
        .first()
        .ok_or_else(|| "usage: capture <outdir>".to_string())?;
    let pid = match o.pid {
        Some(p) => p,
        None => discover_pid()?,
    };
    let mem = LiveMem::open(pid)?;
    let text =
        std::fs::read_to_string(format!("/proc/{pid}/maps")).map_err(|e| format!("maps: {e}"))?;
    std::fs::create_dir_all(outdir).map_err(|e| format!("mkdir {outdir}: {e}"))?;
    std::fs::write(format!("{outdir}/maps.txt"), &text).map_err(|e| e.to_string())?;
    let mut index = String::new();
    let mut total = 0u64;
    for r in mem.regions() {
        if !r.readable() || !r.writable() {
            continue;
        }
        if !r.path.is_empty() && !r.path.starts_with("[heap]") && !r.path.contains("GameAssembly") {
            continue;
        }
        let sz = r.size();
        if !(0x1000..=260 * 1024 * 1024).contains(&sz) {
            continue;
        }
        let path = format!("{outdir}/{:x}.bin", r.start);
        let mut f = std::fs::File::create(&path).map_err(|e| format!("create {path}: {e}"))?;
        use std::io::Write;
        let mut off = 0u64;
        let mut wrote = 0u64;
        while off < sz {
            let n = (4 * 1024 * 1024u64).min(sz - off) as usize;
            match mem.read_vec(r.start + off, n) {
                Ok(data) => {
                    if f.write_all(&data).is_err() {
                        break;
                    }
                    wrote += data.len() as u64;
                    off += data.len() as u64;
                }
                Err(_) => break,
            }
        }
        total += wrote;
        index.push_str(&format!(
            "{:x} {:x} {:x} {}\n",
            r.start, r.end, wrote, r.path
        ));
    }
    std::fs::write(format!("{outdir}/index.txt"), index).map_err(|e| e.to_string())?;
    println!("captured {total} bytes from pid {pid} into {outdir}");
    Ok(())
}

fn main() -> ExitCode {
    restore_sigpipe();
    let opts = match parse_args() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let res = match opts.command.as_str() {
        "help" => {
            print_help();
            Ok(())
        }
        "modules" => cmd_modules(&opts),
        "maps" => cmd_maps(&opts),
        "classes" => cmd_classes(&opts),
        "show-class" => cmd_show_class(&opts),
        "fields" => cmd_fields(&opts),
        "players" => cmd_players(&opts),
        "statics" => cmd_statics(&opts),
        "find-field" => cmd_find_field(&opts),
        "object" | "obj" => cmd_object(&opts),
        "find-objects" => cmd_find_objects(&opts),
        "floats" => cmd_floats(&opts),
        "str" => cmd_str(&opts),
        "hexdump" => cmd_hexdump(&opts),
        "capture" => cmd_capture(&opts),
        other => Err(format!("unknown command {other:?} (try --help)")),
    };
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
