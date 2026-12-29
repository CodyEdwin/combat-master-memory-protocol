use cmread::il2cpp::{find_classes, read_fields, scan_classes, ClassInfo};
use cmread::mem::{DumpStore, LiveMem, Memory};
use cmread::procfs::discover_pid;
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
           statics [--image S] [--name S] List initialized static fields and current values\n\
           object <addr>                 Decode a live managed object (klass + instance fields)\n\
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
            discover_pid().map(|p| p.to_string()).unwrap_or_else(|_| "?".into())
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
    for c in matched.iter().take(if limit == 0 { usize::MAX } else { limit }) {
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
        println!("  (no fields: ptr=0x{:x} count={})", c.fields, c.field_count);
        return Ok(());
    }
    println!(
        "  {:<10} {:<10} {:<8} {:<10} {}",
        "OFFSET", "TOKEN", "KIND", "ATTRS", "NAME"
    );
    for f in &fields {
        println!(
            "  0x{:04x}    0x{:06x}  {:<8} 0x{:04x}     {}{}",
            f.offset,
            f.token & 0x00ff_ffff,
            f.type_kind_name(),
            f.type_attrs,
            f.name,
            if f.is_static() { "  [static]" } else { "" }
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
    let query = o
        .params
        .first()
        .ok_or_else(|| "usage: fields <ns.Name|Name>".to_string())?;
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
        println!(
            "class {} (addr 0x{:x}, image {}) fields_ptr=0x{:x}",
            c.full_name(),
            c.addr,
            c.image,
            c.fields
        );
        print_fields(mem.as_ref(), c)?;
    }
    Ok(())
}

fn format_value(mem: &dyn Memory, addr: u64, kind: u8) -> String {
    match kind {
        0x02 => mem.read_u32(addr).map(|v| format!("{v}")).unwrap_or("<err>".into()),
        0x04 | 0x06 => mem.read_i32(addr).map(|v| format!("{v}")).unwrap_or("<err>".into()),
        0x05 | 0x07 => mem.read_u32(addr).map(|v| format!("{v}")).unwrap_or("<err>".into()),
        0x08 => mem.read_i32(addr).map(|v| format!("{v}")).unwrap_or("<err>".into()),
        0x09 => mem.read_u32(addr).map(|v| format!("{v}")).unwrap_or("<err>".into()),
        0x0a | 0x0b | 0x0c => {
            if kind == 0x0c {
                mem.read_f32(addr).map(|v| format!("{v}")).unwrap_or("<err>".into())
            } else {
                mem.read_u64(addr).map(|v| format!("0x{v:x}")).unwrap_or("<err>".into())
            }
        }
        0x0e | 0x12 | 0x14 | 0x15 | 0x1c | 0x1d => mem
            .read_u64(addr)
            .map(|v| format!("0x{v:x}"))
            .unwrap_or("<err>".into()),
        _ => mem.read_u64(addr).map(|v| format!("0x{v:x}")).unwrap_or("<err>".into()),
    }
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

fn cmd_object(o: &Opts) -> Result<(), String> {
    let a = o
        .params
        .first()
        .ok_or_else(|| "usage: object <addr>".to_string())?;
    let addr = parse_addr(a)?;
    let mem = open_mem(o)?;
    let klass = mem.read_u64(addr)?;
    let c = cmread::il2cpp::read_class_at(mem.as_ref(), klass)
        .map_err(|e| format!("object klass 0x{klass:x}: {e}"))?;
    println!(
        "object 0x{addr:x}: class {} (klass 0x{:x}, image {})",
        c.full_name(),
        klass,
        c.image
    );
    let fields = read_fields(mem.as_ref(), &c)?;
    for f in fields {
        if f.is_static() {
            continue;
        }
        let faddr = addr + f.offset as u64;
        let val = format_value(mem.as_ref(), faddr, f.type_kind);
        println!(
            "  +0x{:04x} {:<12} {:<28} = {}",
            f.offset,
            f.type_kind_name(),
            f.name,
            val
        );
    }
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
            .map(|&b| if (0x20..0x7f).contains(&b) { b as char } else { '.' })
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
    let text = std::fs::read_to_string(format!("/proc/{pid}/maps"))
        .map_err(|e| format!("maps: {e}"))?;
    std::fs::create_dir_all(outdir).map_err(|e| format!("mkdir {outdir}: {e}"))?;
    std::fs::write(format!("{outdir}/maps.txt"), &text).map_err(|e| e.to_string())?;
    let mut index = String::new();
    let mut total = 0u64;
    for r in mem.regions() {
        if !r.readable() || !r.writable() {
            continue;
        }
        if !r.path.is_empty() && !r.path.starts_with("[heap]") && !r.path.contains("GameAssembly")
        {
            continue;
        }
        let sz = r.size();
        if sz < 0x1000 || sz > 260 * 1024 * 1024 {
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
        "statics" => cmd_statics(&opts),
        "object" | "obj" => cmd_object(&opts),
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
