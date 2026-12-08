//! aegis-utils — AEGIS-OS core utilities as one multicall binary.
//!
//! Dispatch is BusyBox-style: by argv[0] basename when invoked through a
//! symlink (`/bin/ls -> aegis-utils`), otherwise by first argument
//! (`aegis-utils ls -la`). No dependencies: std only, plus raw Linux
//! syscalls (statfs, mount, umount, syslog, sethostname) declared as
//! `extern "C"` so the same source builds for musl and glibc.
//!
//! Applets: echo ls cat uname uptime ps mount umount df free hostname dmesg

use std::ffi::CString;
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const APPLETS: &[&str] = &[
    "echo", "ls", "cat", "uname", "uptime", "ps", "mount", "umount", "df", "free", "hostname",
    "dmesg",
];

fn main() -> ExitCode {
    // Rust ignores SIGPIPE; coreutils die quietly on `| head`. Restore
    // the default disposition so println! does not panic on EPIPE.
    extern "C" {
        fn signal(signum: i32, handler: usize) -> usize;
    }
    unsafe { signal(13, 0) }; // SIGPIPE, SIG_DFL
    let mut argv = std::env::args_os();
    let argv0 = argv.next().unwrap_or_default();
    let base = Path::new(&argv0)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    // Accept plain applet names and prefixed links (aegis-ls).
    let by_argv0 = base.strip_prefix("aegis-").unwrap_or(&base).to_string();
    let rest: Vec<String> = argv.map(|a| a.to_string_lossy().into_owned()).collect();

    let (applet, args): (String, Vec<String>) = if APPLETS.contains(&by_argv0.as_str()) {
        (by_argv0, rest)
    } else if let Some(first) = rest.first() {
        if APPLETS.contains(&first.as_str()) {
            (first.clone(), rest[1..].to_vec())
        } else if matches!(first.as_str(), "--list" | "--help" | "-h" | "help") {
            return usage(&base, false);
        } else if matches!(first.as_str(), "--version" | "-V") {
            println!("aegis-utils {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        } else {
            eprintln!("{}: unknown applet '{}'", base, first);
            let _ = usage(&base, true);
            return ExitCode::from(127);
        }
    } else {
        return usage(&base, false);
    };

    let code = match applet.as_str() {
        "echo" => applet_echo(&args),
        "ls" => applet_ls(&args),
        "cat" => applet_cat(&args),
        "uname" => applet_uname(&args),
        "uptime" => applet_uptime(&args),
        "ps" => applet_ps(&args),
        "mount" => applet_mount(&args),
        "umount" => applet_umount(&args),
        "df" => applet_df(&args),
        "free" => applet_free(&args),
        "hostname" => applet_hostname(&args),
        "dmesg" => applet_dmesg(&args),
        _ => unreachable!(),
    };
    ExitCode::from(code)
}

fn usage(prog: &str, to_stderr: bool) -> ExitCode {
    let msg = format!(
        "aegis-utils {} — AEGIS-OS multicall utilities\n\
         Usage: {prog} <applet> [args...]   (or invoke via an applet symlink)\n\
         Applets: {}\n",
        env!("CARGO_PKG_VERSION"),
        APPLETS.join(" ")
    );
    if to_stderr {
        eprint!("{msg}");
        ExitCode::from(1)
    } else {
        print!("{msg}");
        ExitCode::SUCCESS
    }
}

fn help_requested(args: &[String]) -> bool {
    args.iter().any(|a| a == "--help")
}

// ---------------------------------------------------------------- helpers

fn read_trim(path: &str) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

/// Kernel escapes spaces etc. in /proc/mounts as octal (\040).
fn unescape_mount(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 3 < b.len() {
            if let Ok(n) = u8::from_str_radix(&s[i + 1..i + 4], 8) {
                out.push(n);
                i += 4;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

struct Mount {
    source: String,
    target: String,
    fstype: String,
    options: String,
}

fn mounts() -> Vec<Mount> {
    let Ok(text) = fs::read_to_string("/proc/mounts") else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| {
            let mut f = line.split_whitespace();
            Some(Mount {
                source: unescape_mount(f.next()?),
                target: unescape_mount(f.next()?),
                fstype: f.next()?.to_string(),
                options: f.next().unwrap_or("").to_string(),
            })
        })
        .collect()
}

/// Human-readable size, 1024-based, one decimal below 10.
fn human(bytes: u64) -> String {
    const UNITS: &[&str] = &["B", "K", "M", "G", "T", "P", "E"];
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{bytes}{}", UNITS[u])
    } else if v < 10.0 {
        format!("{v:.1}{}", UNITS[u])
    } else {
        format!("{v:.0}{}", UNITS[u])
    }
}

/// Days since epoch -> (year, month, day), Howard Hinnant's algorithm.
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn format_mtime(secs: i64) -> String {
    const MON: &[&str] = &[
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    let (y, m, d) = civil(days);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    // ls convention: time for recent files, year for old/future ones.
    // (UTC; the rootfs has no tzdata dependency for this.)
    if (0..=15_552_000).contains(&(now - secs)) {
        format!(
            "{} {:2} {:02}:{:02}",
            MON[(m - 1) as usize],
            d,
            tod / 3600,
            (tod % 3600) / 60
        )
    } else {
        format!("{} {:2}  {}", MON[(m - 1) as usize], d, y)
    }
}

fn lookup_name(path: &str, id: u32) -> String {
    if let Ok(text) = fs::read_to_string(path) {
        for line in text.lines() {
            let f: Vec<&str> = line.split(':').collect();
            if f.len() > 2 && f[2].parse::<u32>() == Ok(id) {
                return f[0].to_string();
            }
        }
    }
    id.to_string()
}

// Raw syscalls via libc's syscall() — present in both musl and glibc.
extern "C" {
    fn syscall(num: i64, ...) -> i64;
}

#[cfg(target_arch = "x86_64")]
mod nr {
    pub const STATFS: i64 = 137;
    pub const MOUNT: i64 = 165;
    pub const UMOUNT2: i64 = 166;
    pub const SYSLOG: i64 = 103;
    pub const SETHOSTNAME: i64 = 170;
}
#[cfg(any(target_arch = "aarch64", target_arch = "riscv64"))]
mod nr {
    pub const STATFS: i64 = 43;
    pub const MOUNT: i64 = 40;
    pub const UMOUNT2: i64 = 39;
    pub const SYSLOG: i64 = 116;
    pub const SETHOSTNAME: i64 = 161;
}
#[cfg(not(any(
    target_arch = "x86_64",
    target_arch = "aarch64",
    target_arch = "riscv64"
)))]
mod nr {
    pub const STATFS: i64 = -1;
    pub const MOUNT: i64 = -1;
    pub const UMOUNT2: i64 = -1;
    pub const SYSLOG: i64 = -1;
    pub const SETHOSTNAME: i64 = -1;
}

fn last_errno() -> io::Error {
    io::Error::last_os_error()
}

// ------------------------------------------------------------------- echo

fn applet_echo(args: &[String]) -> u8 {
    let mut newline = true;
    let mut escapes = false;
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a.len() > 1 && a.starts_with('-') && a[1..].chars().all(|c| matches!(c, 'n' | 'e' | 'E'))
        {
            for c in a[1..].chars() {
                match c {
                    'n' => newline = false,
                    'e' => escapes = true,
                    _ => escapes = false,
                }
            }
            i += 1;
        } else {
            break;
        }
    }
    let mut out = args[i..].join(" ");
    if escapes {
        let mut s = String::with_capacity(out.len());
        let mut chars = out.chars();
        while let Some(c) = chars.next() {
            if c != '\\' {
                s.push(c);
                continue;
            }
            match chars.next() {
                Some('n') => s.push('\n'),
                Some('t') => s.push('\t'),
                Some('r') => s.push('\r'),
                Some('0') => s.push('\0'),
                Some('\\') => s.push('\\'),
                Some('c') => {
                    print!("{s}");
                    let _ = io::stdout().flush();
                    return 0;
                }
                Some(other) => {
                    s.push('\\');
                    s.push(other);
                }
                None => s.push('\\'),
            }
        }
        out = s;
    }
    if newline {
        println!("{out}");
    } else {
        print!("{out}");
        let _ = io::stdout().flush();
    }
    0
}

// --------------------------------------------------------------------- ls

fn perm_string(md: &fs::Metadata) -> String {
    let ft = md.file_type();
    let kind = if ft.is_dir() {
        'd'
    } else if ft.is_symlink() {
        'l'
    } else if ft.is_block_device() {
        'b'
    } else if ft.is_char_device() {
        'c'
    } else if ft.is_fifo() {
        'p'
    } else if ft.is_socket() {
        's'
    } else {
        '-'
    };
    let mode = md.permissions().mode();
    let mut s = String::with_capacity(10);
    s.push(kind);
    for (bit, ch) in [
        (0o400, 'r'),
        (0o200, 'w'),
        (0o100, 'x'),
        (0o040, 'r'),
        (0o020, 'w'),
        (0o010, 'x'),
        (0o004, 'r'),
        (0o002, 'w'),
        (0o001, 'x'),
    ] {
        s.push(if mode & bit != 0 { ch } else { '-' });
    }
    // setuid/setgid/sticky
    let b = unsafe { s.as_bytes_mut() };
    if mode & 0o4000 != 0 {
        b[3] = if b[3] == b'x' { b's' } else { b'S' };
    }
    if mode & 0o2000 != 0 {
        b[6] = if b[6] == b'x' { b's' } else { b'S' };
    }
    if mode & 0o1000 != 0 {
        b[9] = if b[9] == b'x' { b't' } else { b'T' };
    }
    s
}

fn ls_long(path: &Path, name: &str, human_sizes: bool) -> String {
    match fs::symlink_metadata(path) {
        Ok(md) => {
            let size = if human_sizes {
                human(md.len())
            } else {
                md.len().to_string()
            };
            let mut line = format!(
                "{} {:>3} {:<8} {:<8} {:>8} {} {}",
                perm_string(&md),
                md.nlink(),
                lookup_name("/etc/passwd", md.uid()),
                lookup_name("/etc/group", md.gid()),
                size,
                format_mtime(md.mtime()),
                name
            );
            if md.file_type().is_symlink() {
                if let Ok(target) = fs::read_link(path) {
                    line.push_str(&format!(" -> {}", target.display()));
                }
            }
            line
        }
        Err(e) => format!("ls: cannot stat '{}': {e}", path.display()),
    }
}

fn applet_ls(args: &[String]) -> u8 {
    if help_requested(args) {
        println!("Usage: ls [-a] [-l] [-h] [-d] [path...]");
        return 0;
    }
    let (mut all, mut long, mut human_sizes, mut dir_self) = (false, false, false, false);
    let mut paths: Vec<String> = Vec::new();
    let mut no_more_flags = false;
    for a in args {
        if !no_more_flags && a == "--" {
            no_more_flags = true;
        } else if !no_more_flags && a.len() > 1 && a.starts_with('-') {
            for c in a[1..].chars() {
                match c {
                    'a' | 'A' => all = true,
                    'l' => long = true,
                    'h' => human_sizes = true,
                    'd' => dir_self = true,
                    '1' | 'F' | 'p' => {}
                    other => {
                        eprintln!("ls: invalid option -- '{other}'");
                        return 1;
                    }
                }
            }
        } else {
            paths.push(a.clone());
        }
    }
    if paths.is_empty() {
        paths.push(".".into());
    }
    let multi = paths.len() > 1;
    let mut status = 0u8;
    for (idx, p) in paths.iter().enumerate() {
        let path = Path::new(p);
        let md = match fs::symlink_metadata(path) {
            Ok(md) => md,
            Err(e) => {
                eprintln!("ls: cannot access '{p}': {e}");
                status = 1;
                continue;
            }
        };
        if multi && idx > 0 {
            println!();
        }
        if !md.is_dir() || dir_self {
            if long {
                println!("{}", ls_long(path, p, human_sizes));
            } else {
                println!("{p}");
            }
            continue;
        }
        if multi {
            println!("{p}:");
        }
        let mut names: Vec<String> = Vec::new();
        match fs::read_dir(path) {
            Ok(rd) => {
                for entry in rd.flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if !all && name.starts_with('.') {
                        continue;
                    }
                    names.push(name);
                }
            }
            Err(e) => {
                eprintln!("ls: cannot open directory '{p}': {e}");
                status = 1;
                continue;
            }
        }
        names.sort();
        if long {
            for name in &names {
                println!("{}", ls_long(&path.join(name), name, human_sizes));
            }
        } else {
            // One per line: deterministic in pipes and on the console;
            // column layout is BusyBox's job in the fallback rootfs.
            for name in &names {
                println!("{name}");
            }
        }
    }
    status
}

// -------------------------------------------------------------------- cat

fn applet_cat(args: &[String]) -> u8 {
    if help_requested(args) {
        println!("Usage: cat [-n] [file...]   ('-' or no file: stdin)");
        return 0;
    }
    let mut number = false;
    let mut files: Vec<&String> = Vec::new();
    for a in args {
        if a == "-n" {
            number = true;
        } else {
            files.push(a);
        }
    }
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    let mut status = 0u8;
    let mut lineno: u64 = 0;
    let mut copy = |reader: &mut dyn Read, out: &mut dyn Write| -> io::Result<()> {
        if number {
            let mut buf = Vec::new();
            reader.read_to_end(&mut buf)?;
            for line in buf.split_inclusive(|&b| b == b'\n') {
                lineno += 1;
                write!(out, "{lineno:>6}\t")?;
                out.write_all(line)?;
            }
            Ok(())
        } else {
            io::copy(reader, out).map(|_| ())
        }
    };
    if files.is_empty() {
        if copy(&mut io::stdin().lock(), &mut out).is_err() {
            status = 1;
        }
    }
    for f in files {
        if f == "-" {
            if copy(&mut io::stdin().lock(), &mut out).is_err() {
                status = 1;
            }
            continue;
        }
        match fs::File::open(f) {
            Ok(mut file) => {
                if copy(&mut file, &mut out).is_err() {
                    eprintln!("cat: {f}: write error");
                    status = 1;
                }
            }
            Err(e) => {
                eprintln!("cat: {f}: {e}");
                status = 1;
            }
        }
    }
    let _ = out.flush();
    status
}

// ------------------------------------------------------------------ uname

fn applet_uname(args: &[String]) -> u8 {
    if help_requested(args) {
        println!("Usage: uname [-a] [-s] [-n] [-r] [-v] [-m] [-p] [-i] [-o]");
        return 0;
    }
    let sysname = read_trim("/proc/sys/kernel/ostype").unwrap_or_else(|| "Linux".into());
    let nodename = read_trim("/proc/sys/kernel/hostname").unwrap_or_default();
    let release = read_trim("/proc/sys/kernel/osrelease").unwrap_or_default();
    let version = read_trim("/proc/sys/kernel/version").unwrap_or_default();
    let machine = match std::env::consts::ARCH {
        "x86_64" => "x86_64",
        "aarch64" => "aarch64",
        "riscv64" => "riscv64",
        "arm" => "armv7l",
        other => other,
    };
    let fields: [(&str, char); 7] = [
        (sysname.as_str(), 's'),
        (nodename.as_str(), 'n'),
        (release.as_str(), 'r'),
        (version.as_str(), 'v'),
        (machine, 'm'),
        (machine, 'p'),
        (machine, 'i'),
    ];
    let mut wanted: Vec<char> = Vec::new();
    for a in args {
        if a == "-a" || a == "--all" {
            wanted = vec!['s', 'n', 'r', 'v', 'm'];
        } else if a.starts_with('-') && a.len() > 1 {
            for c in a[1..].chars() {
                if "snrvmpio".contains(c) {
                    wanted.push(c);
                } else {
                    eprintln!("uname: invalid option -- '{c}'");
                    return 1;
                }
            }
        } else {
            eprintln!("uname: extra operand '{a}'");
            return 1;
        }
    }
    if wanted.is_empty() {
        wanted.push('s');
    }
    let parts: Vec<&str> = wanted
        .iter()
        .map(|c| {
            if *c == 'o' {
                "GNU/Linux"
            } else {
                fields
                    .iter()
                    .find(|(_, k)| k == c)
                    .map(|(v, _)| *v)
                    .unwrap_or("")
            }
        })
        .collect();
    println!("{}", parts.join(" "));
    0
}

// ----------------------------------------------------------------- uptime

fn uptime_secs() -> f64 {
    read_trim("/proc/uptime")
        .and_then(|s| s.split_whitespace().next().map(str::to_string))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0.0)
}

fn applet_uptime(_args: &[String]) -> u8 {
    let secs = uptime_secs() as u64;
    let (days, rem) = (secs / 86_400, secs % 86_400);
    let (hh, mm) = (rem / 3600, (rem % 3600) / 60);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs();
    let tod = now % 86_400;
    let load = read_trim("/proc/loadavg").unwrap_or_default();
    let mut f = load.split_whitespace();
    let (l1, l5, l15) = (
        f.next().unwrap_or("0.00"),
        f.next().unwrap_or("0.00"),
        f.next().unwrap_or("0.00"),
    );
    let up = if days > 0 {
        format!(
            "up {days} day{}, {hh:2}:{mm:02}",
            if days == 1 { "" } else { "s" }
        )
    } else if hh > 0 {
        format!("up {hh:2}:{mm:02}")
    } else {
        format!("up {mm} min")
    };
    println!(
        " {:02}:{:02}:{:02} {up},  load average: {l1}, {l5}, {l15}",
        tod / 3600,
        (tod % 3600) / 60,
        tod % 60
    );
    0
}

// --------------------------------------------------------------------- ps

struct Proc {
    pid: u32,
    ppid: u32,
    state: String,
    tty_nr: i64,
    utime: u64,
    stime: u64,
    starttime: u64,
    vsize: u64,
    rss_pages: i64,
    uid: u32,
    cmd: String,
}

fn read_proc(pid: u32) -> Option<Proc> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // comm is parenthesised and may contain spaces/parens: split at last ')'.
    let close = stat.rfind(')')?;
    let comm = stat[stat.find('(')? + 1..close].to_string();
    let f: Vec<&str> = stat[close + 2..].split_whitespace().collect();
    // f[0] is field 3 (state); field N is f[N-3].
    let get = |field: usize| f.get(field - 3).copied().unwrap_or("0");
    let cmdline = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    let cmd = if cmdline.is_empty() {
        format!("[{comm}]")
    } else {
        String::from_utf8_lossy(&cmdline)
            .trim_end_matches('\0')
            .replace('\0', " ")
    };
    let uid = fs::metadata(format!("/proc/{pid}"))
        .map(|m| m.uid())
        .unwrap_or(0);
    Some(Proc {
        pid,
        ppid: get(4).parse().unwrap_or(0),
        state: get(3).to_string(),
        tty_nr: get(7).parse().unwrap_or(0),
        utime: get(14).parse().unwrap_or(0),
        stime: get(15).parse().unwrap_or(0),
        starttime: get(22).parse().unwrap_or(0),
        vsize: get(23).parse().unwrap_or(0),
        rss_pages: get(24).parse().unwrap_or(0),
        uid,
        cmd,
    })
}

fn applet_ps(args: &[String]) -> u8 {
    if help_requested(args) {
        println!("Usage: ps [aux]   (default: PID PPID STAT TIME COMMAND)");
        return 0;
    }
    let aux = args.iter().any(|a| {
        a.trim_start_matches('-').contains('a')
            || a.trim_start_matches('-').contains('x')
            || a.trim_start_matches('-').contains('u')
    });
    let mut procs: Vec<Proc> = Vec::new();
    if let Ok(rd) = fs::read_dir("/proc") {
        for e in rd.flatten() {
            if let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() {
                if let Some(p) = read_proc(pid) {
                    procs.push(p);
                }
            }
        }
    }
    procs.sort_by_key(|p| p.pid);
    const HZ: u64 = 100; // USER_HZ on Linux x86_64/aarch64/riscv64
    let fmt_time = |ticks: u64| {
        let s = ticks / HZ;
        format!("{:02}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
    };
    if !aux {
        println!(
            "{:>6} {:>6} {:<4} {:>8} COMMAND",
            "PID", "PPID", "STAT", "TIME"
        );
        for p in &procs {
            println!(
                "{:>6} {:>6} {:<4} {:>8} {}",
                p.pid,
                p.ppid,
                p.state,
                fmt_time(p.utime + p.stime),
                p.cmd
            );
        }
        return 0;
    }
    let mem_total_kb = meminfo_kb("MemTotal").unwrap_or(1);
    let up = uptime_secs();
    println!(
        "{:<8} {:>6} {:>4} {:>4} {:>7} {:>6} {:<8} {:<4} {:>8} COMMAND",
        "USER", "PID", "%CPU", "%MEM", "VSZ", "RSS", "TTY", "STAT", "TIME"
    );
    for p in &procs {
        let cpu_secs = (p.utime + p.stime) as f64 / HZ as f64;
        let elapsed = (up - p.starttime as f64 / HZ as f64).max(0.01);
        let rss_kb = (p.rss_pages.max(0) as u64) * 4; // 4 KiB pages
        let tty = if p.tty_nr == 0 {
            "?".to_string()
        } else {
            format!("tty{}", p.tty_nr & 0xff)
        };
        println!(
            "{:<8} {:>6} {:>4.1} {:>4.1} {:>7} {:>6} {:<8} {:<4} {:>8} {}",
            lookup_name("/etc/passwd", p.uid),
            p.pid,
            cpu_secs / elapsed * 100.0,
            rss_kb as f64 / mem_total_kb as f64 * 100.0,
            p.vsize / 1024,
            rss_kb,
            tty,
            p.state,
            fmt_time(p.utime + p.stime),
            p.cmd
        );
    }
    0
}

fn meminfo_kb(key: &str) -> Option<u64> {
    let text = fs::read_to_string("/proc/meminfo").ok()?;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix(key).and_then(|r| r.strip_prefix(':')) {
            return rest.split_whitespace().next()?.parse().ok();
        }
    }
    None
}

// ------------------------------------------------------------- mount/umount

const MS_RDONLY: u64 = 1;
const MS_NOSUID: u64 = 2;
const MS_NODEV: u64 = 4;
const MS_NOEXEC: u64 = 8;
const MS_REMOUNT: u64 = 32;
const MS_BIND: u64 = 4096;
const MS_REC: u64 = 16384;
const MS_PRIVATE: u64 = 1 << 18;
const MS_SHARED: u64 = 1 << 20;
const MS_SLAVE: u64 = 1 << 19;

fn applet_mount(args: &[String]) -> u8 {
    if help_requested(args) {
        println!("Usage: mount [-t type] [-o opts] [source] target");
        println!("       mount            (list mounted filesystems)");
        return 0;
    }
    let mut fstype: Option<String> = None;
    let mut opts: Vec<String> = Vec::new();
    let mut operands: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-t" => {
                i += 1;
                fstype = args.get(i).cloned();
            }
            "-o" => {
                i += 1;
                if let Some(o) = args.get(i) {
                    opts.extend(o.split(',').map(str::to_string));
                }
            }
            a if a.starts_with("-t") && a.len() > 2 => fstype = Some(a[2..].into()),
            a if a.starts_with("-o") && a.len() > 2 => {
                opts.extend(a[2..].split(',').map(str::to_string))
            }
            // Flags we accept and ignore (fstab lookup is BusyBox's job).
            "-a" | "-n" | "-v" | "-r" | "-w" => {
                if args[i] == "-r" {
                    opts.push("ro".into());
                }
            }
            a => operands.push(a.to_string()),
        }
        i += 1;
    }
    if operands.is_empty() {
        for m in mounts() {
            println!(
                "{} on {} type {} ({})",
                m.source, m.target, m.fstype, m.options
            );
        }
        return 0;
    }
    if nr::MOUNT < 0 {
        eprintln!("mount: unsupported architecture");
        return 1;
    }
    let (source, target) = match operands.len() {
        1 => ("none".to_string(), operands[0].clone()),
        _ => (operands[0].clone(), operands[1].clone()),
    };
    let mut flags: u64 = 0;
    let mut data_opts: Vec<&str> = Vec::new();
    for o in &opts {
        match o.as_str() {
            "ro" => flags |= MS_RDONLY,
            "rw" => flags &= !MS_RDONLY,
            "nosuid" => flags |= MS_NOSUID,
            "nodev" => flags |= MS_NODEV,
            "noexec" => flags |= MS_NOEXEC,
            "remount" => flags |= MS_REMOUNT,
            "bind" => flags |= MS_BIND,
            "rbind" => flags |= MS_BIND | MS_REC,
            "private" => flags |= MS_PRIVATE,
            "rprivate" => flags |= MS_PRIVATE | MS_REC,
            "shared" => flags |= MS_SHARED,
            "rshared" => flags |= MS_SHARED | MS_REC,
            "slave" => flags |= MS_SLAVE,
            "rslave" => flags |= MS_SLAVE | MS_REC,
            // defaults/noauto/user etc. are fstab vocabulary, not kernel data.
            "defaults" | "noauto" | "user" | "users" | "auto" | "suid" | "dev" | "exec"
            | "sync" | "async" | "atime" | "noatime" | "relatime" => {
                if o == "noatime" {
                    flags |= 1 << 10; // MS_NOATIME
                }
            }
            other => data_opts.push(other),
        }
    }
    let c_source = CString::new(source.as_str()).unwrap();
    let c_target = CString::new(target.as_str()).unwrap();
    let c_type = fstype.as_deref().map(|t| CString::new(t).unwrap());
    let data = data_opts.join(",");
    let c_data = if data.is_empty() {
        None
    } else {
        Some(CString::new(data).unwrap())
    };
    let rc = unsafe {
        syscall(
            nr::MOUNT,
            c_source.as_ptr(),
            c_target.as_ptr(),
            c_type.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
            flags,
            c_data.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
        )
    };
    if rc != 0 {
        eprintln!("mount: {source} on {target}: {}", last_errno());
        return 1;
    }
    0
}

fn applet_umount(args: &[String]) -> u8 {
    if help_requested(args) || args.is_empty() {
        println!("Usage: umount [-l] [-f] target...");
        return if args.is_empty() { 1 } else { 0 };
    }
    let mut flags: i64 = 0; // MNT_FORCE=1, MNT_DETACH=2
    let mut targets: Vec<&String> = Vec::new();
    for a in args {
        match a.as_str() {
            "-f" | "--force" => flags |= 1,
            "-l" | "--lazy" => flags |= 2,
            _ => targets.push(a),
        }
    }
    if nr::UMOUNT2 < 0 {
        eprintln!("umount: unsupported architecture");
        return 1;
    }
    let mut status = 0u8;
    for t in targets {
        let c = CString::new(t.as_str()).unwrap();
        let rc = unsafe { syscall(nr::UMOUNT2, c.as_ptr(), flags) };
        if rc != 0 {
            eprintln!("umount: {t}: {}", last_errno());
            status = 1;
        }
    }
    status
}

// --------------------------------------------------------------------- df

/// Kernel struct statfs (64-bit layout, stable across x86_64/aarch64/riscv64).
#[repr(C)]
#[derive(Default)]
struct Statfs {
    f_type: i64,
    f_bsize: i64,
    f_blocks: u64,
    f_bfree: u64,
    f_bavail: u64,
    f_files: u64,
    f_ffree: u64,
    f_fsid: [i32; 2],
    f_namelen: i64,
    f_frsize: i64,
    f_flags: i64,
    f_spare: [i64; 4],
}

fn statfs(path: &str) -> Option<Statfs> {
    if nr::STATFS < 0 {
        return None;
    }
    let c = CString::new(path).ok()?;
    let mut st = Statfs::default();
    let rc = unsafe { syscall(nr::STATFS, c.as_ptr(), &mut st as *mut Statfs) };
    if rc == 0 {
        Some(st)
    } else {
        None
    }
}

fn applet_df(args: &[String]) -> u8 {
    if help_requested(args) {
        println!("Usage: df [-h] [-k] [path...]");
        return 0;
    }
    let mut human_sizes = false;
    let mut paths: Vec<String> = Vec::new();
    for a in args {
        match a.as_str() {
            "-h" | "--human-readable" => human_sizes = true,
            "-k" | "-P" | "--portability" => human_sizes = false,
            "-a" | "--all" => {}
            _ if a.starts_with('-') => {
                eprintln!("df: invalid option '{a}'");
                return 1;
            }
            _ => paths.push(a.clone()),
        }
    }
    // (filesystem label, path to stat)
    let rows: Vec<(String, String)> = if !paths.is_empty() {
        let all = mounts();
        paths
            .iter()
            .map(|p| {
                // Longest mountpoint prefix wins, like real df.
                let canon = fs::canonicalize(p)
                    .map(|c| c.to_string_lossy().into_owned())
                    .unwrap_or_else(|_| p.clone());
                let label = all
                    .iter()
                    .filter(|m| {
                        canon == m.target
                            || canon.starts_with(&format!("{}/", m.target.trim_end_matches('/')))
                            || m.target == "/"
                    })
                    .max_by_key(|m| m.target.len())
                    .map(|m| m.source.clone())
                    .unwrap_or_else(|| p.clone());
                (label, p.clone())
            })
            .collect()
    } else {
        const PSEUDO: &[&str] = &[
            "proc",
            "sysfs",
            "devpts",
            "cgroup",
            "cgroup2",
            "mqueue",
            "debugfs",
            "tracefs",
            "securityfs",
            "pstore",
            "bpf",
            "configfs",
            "fusectl",
            "hugetlbfs",
            "autofs",
            "binfmt_misc",
            "rpc_pipefs",
            "nsfs",
            "ramfs",
        ];
        let mut seen: Vec<String> = Vec::new();
        mounts()
            .into_iter()
            .filter(|m| !PSEUDO.contains(&m.fstype.as_str()))
            .filter(|m| {
                if seen.contains(&m.target) {
                    false
                } else {
                    seen.push(m.target.clone());
                    true
                }
            })
            .map(|m| (m.source, m.target))
            .collect()
    };
    if human_sizes {
        println!(
            "{:<20} {:>6} {:>6} {:>6} {:>5} Mounted on",
            "Filesystem", "Size", "Used", "Avail", "Use%"
        );
    } else {
        println!(
            "{:<20} {:>10} {:>10} {:>10} {:>5} Mounted on",
            "Filesystem", "1K-blocks", "Used", "Available", "Use%"
        );
    }
    let mut status = 0u8;
    for (label, path) in &rows {
        let Some(st) = statfs(path) else {
            eprintln!("df: {path}: {}", last_errno());
            status = 1;
            continue;
        };
        let bsize = if st.f_frsize > 0 {
            st.f_frsize as u64
        } else {
            st.f_bsize as u64
        };
        let total = st.f_blocks * bsize;
        let avail = st.f_bavail * bsize;
        let used = total.saturating_sub(st.f_bfree * bsize);
        let pct = if used + avail > 0 {
            (used * 100).div_ceil(used + avail)
        } else {
            0
        };
        if human_sizes {
            println!(
                "{:<20} {:>6} {:>6} {:>6} {:>4}% {}",
                label,
                human(total),
                human(used),
                human(avail),
                pct,
                path
            );
        } else {
            println!(
                "{:<20} {:>10} {:>10} {:>10} {:>4}% {}",
                label,
                total / 1024,
                used / 1024,
                avail / 1024,
                pct,
                path
            );
        }
    }
    status
}

// ------------------------------------------------------------------- free

fn applet_free(args: &[String]) -> u8 {
    if help_requested(args) {
        println!("Usage: free [-h] [-b|-k|-m|-g]");
        return 0;
    }
    // divisor from KiB, and whether to humanise
    let (mut div, mut human_sizes) = (1u64, false);
    for a in args {
        match a.as_str() {
            "-h" | "--human" => human_sizes = true,
            "-b" | "--bytes" => div = 0, // special: bytes
            "-k" | "--kilo" => div = 1,
            "-m" | "--mega" => div = 1024,
            "-g" | "--giga" => div = 1024 * 1024,
            _ => {
                eprintln!("free: invalid option '{a}'");
                return 1;
            }
        }
    }
    let g = |k: &str| meminfo_kb(k).unwrap_or(0);
    let (total, free, avail) = (g("MemTotal"), g("MemFree"), g("MemAvailable"));
    let shared = g("Shmem");
    let buff_cache = g("Buffers") + g("Cached") + g("SReclaimable");
    let used = total.saturating_sub(free + buff_cache);
    let (swap_total, swap_free) = (g("SwapTotal"), g("SwapFree"));
    let fmt = |kb: u64| -> String {
        if human_sizes {
            human(kb * 1024)
        } else if div == 0 {
            (kb * 1024).to_string()
        } else {
            (kb / div).to_string()
        }
    };
    println!(
        "{:<8} {:>11} {:>11} {:>11} {:>11} {:>11} {:>11}",
        "", "total", "used", "free", "shared", "buff/cache", "available"
    );
    println!(
        "{:<8} {:>11} {:>11} {:>11} {:>11} {:>11} {:>11}",
        "Mem:",
        fmt(total),
        fmt(used),
        fmt(free),
        fmt(shared),
        fmt(buff_cache),
        fmt(avail)
    );
    println!(
        "{:<8} {:>11} {:>11} {:>11}",
        "Swap:",
        fmt(swap_total),
        fmt(swap_total.saturating_sub(swap_free)),
        fmt(swap_free)
    );
    0
}

// --------------------------------------------------------------- hostname

fn applet_hostname(args: &[String]) -> u8 {
    if help_requested(args) {
        println!("Usage: hostname [-s] [new-name]   (setting needs root)");
        return 0;
    }
    let mut short = false;
    let mut name: Option<&String> = None;
    for a in args {
        match a.as_str() {
            "-s" | "--short" => short = true,
            "-f" | "--fqdn" | "-i" | "--ip-address" => {}
            _ if a.starts_with('-') => {
                eprintln!("hostname: invalid option '{a}'");
                return 1;
            }
            _ => name = Some(a),
        }
    }
    if let Some(new) = name {
        if nr::SETHOSTNAME < 0 {
            eprintln!("hostname: unsupported architecture");
            return 1;
        }
        let rc = unsafe { syscall(nr::SETHOSTNAME, new.as_ptr(), new.len()) };
        if rc != 0 {
            eprintln!("hostname: cannot set hostname: {}", last_errno());
            return 1;
        }
        // Persist for the next boot the Alpine way, best-effort.
        let _ = fs::write("/etc/hostname", format!("{new}\n"));
        return 0;
    }
    let host = read_trim("/proc/sys/kernel/hostname").unwrap_or_default();
    if short {
        println!("{}", host.split('.').next().unwrap_or(&host));
    } else {
        println!("{host}");
    }
    0
}

// ------------------------------------------------------------------ dmesg

fn applet_dmesg(args: &[String]) -> u8 {
    if help_requested(args) {
        println!("Usage: dmesg [-C]   (-C: clear ring buffer, needs root)");
        return 0;
    }
    if nr::SYSLOG < 0 {
        eprintln!("dmesg: unsupported architecture");
        return 1;
    }
    const SYSLOG_ACTION_READ_ALL: i64 = 3;
    const SYSLOG_ACTION_CLEAR: i64 = 5;
    const SYSLOG_ACTION_SIZE_BUFFER: i64 = 10;
    if args.iter().any(|a| a == "-C" || a == "--clear") {
        let rc = unsafe { syscall(nr::SYSLOG, SYSLOG_ACTION_CLEAR, 0i64, 0i64) };
        if rc != 0 {
            eprintln!("dmesg: clear: {}", last_errno());
            return 1;
        }
        return 0;
    }
    for a in args {
        if a.starts_with('-') && a != "-r" && a != "--raw" {
            eprintln!("dmesg: invalid option '{a}' (supported: -C, -r)");
            return 1;
        }
    }
    let size = unsafe { syscall(nr::SYSLOG, SYSLOG_ACTION_SIZE_BUFFER, 0i64, 0i64) };
    let cap = if size > 0 { size as usize } else { 1 << 18 };
    let mut buf = vec![0u8; cap];
    let n = unsafe {
        syscall(
            nr::SYSLOG,
            SYSLOG_ACTION_READ_ALL,
            buf.as_mut_ptr(),
            buf.len() as i64,
        )
    };
    if n < 0 {
        let e = last_errno();
        // kernel.dmesg_restrict=1 + non-root lands here; /var/log/dmesg is
        // where Alpine's dmesg service snapshots the boot log.
        if let Ok(text) = fs::read_to_string("/var/log/dmesg") {
            print!("{text}");
            return 0;
        }
        eprintln!("dmesg: read kernel buffer: {e}");
        return 1;
    }
    buf.truncate(n as usize);
    // Ring buffer lines look like "<6>[  123.456] message"; strip the
    // priority prefix unless -r was given.
    let raw = args.iter().any(|a| a == "-r" || a == "--raw");
    let text = String::from_utf8_lossy(&buf);
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    for line in text.lines() {
        if !raw && line.starts_with('<') {
            if let Some(end) = line.find('>') {
                let _ = writeln!(out, "{}", &line[end + 1..]);
                continue;
            }
        }
        let _ = writeln!(out, "{line}");
    }
    let _ = out.flush();
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_epoch_and_known_dates() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(20_000), (2024, 10, 4));
        assert_eq!(civil(-1), (1969, 12, 31));
    }

    #[test]
    fn human_sizes() {
        assert_eq!(human(0), "0B");
        assert_eq!(human(512), "512B");
        assert_eq!(human(1536), "1.5K");
        assert_eq!(human(10 * 1024 * 1024), "10M");
    }

    #[test]
    fn mount_unescape() {
        assert_eq!(unescape_mount("/mnt/my\\040disk"), "/mnt/my disk");
        assert_eq!(unescape_mount("/plain"), "/plain");
    }
}
