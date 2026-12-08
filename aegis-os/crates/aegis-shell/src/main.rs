//! aegis-shell: shell principal de AEGIS-OS.
//!
//! Rust sin dependencias (solo `std`). Pensada para:
//! - consola serie (stdin/stdout son la tty, modo canonico del kernel:
//!   backspace y Ctrl-C los gestiona la line discipline),
//! - binario estatico musl en un Alpine minimo bare metal,
//! - funcionar tambien como PID 1 sin morir por EOF/`exit` accidental.
//!
//! BusyBox queda como respaldo: cualquier comando externo se busca en
//! `$PATH` (por defecto `/bin:/usr/bin`) y se ejecuta con fork/exec
//! via `std::process::Command`.
//!
//! Alcance v0.1 (honesto): builtins basicos, comillas simples/dobles,
//! `;`, expansion `$VAR`/`${VAR}`/`$?`/`~`, historial en memoria con
//! `!!`/`!n`, Ctrl-C basico. NO hay pipes, redirecciones, `&&`/`||`,
//! globbing, job control ni edicion de linea con flechas: los operadores
//! no soportados dan error explicito en vez de ejecutarse mal.

use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{self, Command};
use std::sync::atomic::{AtomicBool, Ordering};

mod asm_sys;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const PROMPT: &str = "aegis# ";
const DEFAULT_PATH: &str = "/bin:/usr/bin";

// ---------------------------------------------------------------------------
// Senales sin crates: signal(2)/sync(2)/isatty(3) de libc via extern "C".
// En musl estatico esto no anade ninguna dependencia dinamica.
// ---------------------------------------------------------------------------

const SIGINT: i32 = 2;
const SIGQUIT: i32 = 3;
const SIG_DFL: usize = 0;
const SIG_IGN: usize = 1;

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_sigint(_sig: i32) {
    // Solo un store atomico: seguro en contexto de signal handler.
    INTERRUPTED.store(true, Ordering::SeqCst);
}

extern "C" {
    fn signal(signum: i32, handler: usize) -> usize;
    fn sync();
    fn isatty(fd: i32) -> i32;
}

fn install_sigint_handler() {
    unsafe {
        signal(SIGINT, on_sigint as *const () as usize);
        signal(SIGQUIT, SIG_IGN);
    }
}

fn stdin_is_tty() -> bool {
    unsafe { isatty(0) == 1 }
}

// ---------------------------------------------------------------------------
// Estado
// ---------------------------------------------------------------------------

struct Shell {
    history: Vec<String>,
    last_status: i32,
    /// true si somos PID 1: salir mataria el kernel (panic), se protege.
    is_pid1: bool,
}

enum Flow {
    Continue,
    Exit(i32),
}

impl Shell {
    fn new() -> Self {
        if env::var_os("PATH").is_none() {
            env::set_var("PATH", DEFAULT_PATH);
        }
        if env::var_os("HOME").is_none() {
            env::set_var("HOME", "/root");
        }
        if env::var_os("SHELL").is_none() {
            env::set_var("SHELL", "/bin/aegis-shell");
        }
        if env::var_os("PWD").is_none() {
            if let Ok(cwd) = env::current_dir() {
                env::set_var("PWD", cwd);
            }
        }
        Shell {
            history: Vec::new(),
            last_status: 0,
            is_pid1: process::id() == 1,
        }
    }

    /// Ejecuta una linea completa (puede traer varios comandos con `;`).
    fn run_line(&mut self, line: &str) -> Flow {
        let line = line.trim();
        if line.is_empty() {
            return Flow::Continue;
        }
        // Expansion de historial minima: !! y !n como primer token.
        let expanded;
        let line = match self.expand_history(line) {
            Some(e) => {
                println!("{}", e);
                expanded = e;
                &expanded
            }
            None => line,
        };
        if self.history.last().map(|s| s.as_str()) != Some(line) {
            self.history.push(line.to_string());
        }

        let segments = match split_commands(line) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("aegis: {}", e);
                self.last_status = 2;
                return Flow::Continue;
            }
        };
        for seg in segments {
            let argv = match tokenize(&seg, self.last_status) {
                Ok(a) => a,
                Err(e) => {
                    eprintln!("aegis: {}", e);
                    self.last_status = 2;
                    continue;
                }
            };
            if argv.is_empty() {
                continue;
            }
            match self.run_argv(&argv) {
                Flow::Exit(code) => return Flow::Exit(code),
                Flow::Continue => {}
            }
            if INTERRUPTED.swap(false, Ordering::SeqCst) {
                // Ctrl-C durante un builtin/comando: no seguir con el resto
                // de la linea tras `;`.
                break;
            }
        }
        Flow::Continue
    }

    fn expand_history(&self, line: &str) -> Option<String> {
        let (first, rest) = match line.find(char::is_whitespace) {
            Some(i) => (&line[..i], &line[i..]),
            None => (line, ""),
        };
        let prev = if first == "!!" {
            self.history.last()?
        } else {
            let n: usize = first.strip_prefix('!')?.parse().ok()?;
            if n == 0 {
                return None;
            }
            self.history.get(n - 1)?
        };
        Some(format!("{}{}", prev, rest))
    }

    fn run_argv(&mut self, argv: &[String]) -> Flow {
        let cmd = argv[0].as_str();
        let args = &argv[1..];

        // Asignacion suelta: NOMBRE=valor
        if argv.len() == 1 {
            if let Some((k, v)) = split_assignment(cmd) {
                env::set_var(k, v);
                self.last_status = 0;
                return Flow::Continue;
            }
        }

        let status = match cmd {
            "help" => builtin_help(args),
            "echo" => builtin_echo(args),
            "pwd" => builtin_pwd(),
            "cd" => builtin_cd(args),
            "ls" => builtin_ls(args),
            "cat" => builtin_cat(args),
            "uname" => builtin_uname(args),
            "uptime" => builtin_uptime(),
            "clear" => builtin_clear(),
            "env" => builtin_env(),
            "export" => builtin_export(args),
            "true" => 0,
            "false" => 1,
            "history" => self.builtin_history(args),
            "poweroff" => builtin_power("poweroff"),
            "reboot" => builtin_power("reboot"),
            "exit" | "logout" => return self.builtin_exit(args),
            _ => self.run_external(argv),
        };
        self.last_status = status;
        Flow::Continue
    }

    fn builtin_exit(&mut self, args: &[String]) -> Flow {
        let force = args.iter().any(|a| a == "--force" || a == "-f");
        let code = args
            .iter()
            .find(|a| !a.starts_with('-'))
            .and_then(|a| a.parse::<i32>().ok())
            .unwrap_or(self.last_status);
        if self.is_pid1 && !force {
            eprintln!(
                "aegis: soy PID 1; salir causaria kernel panic. \
                 Usa 'poweroff', 'reboot' o 'exit --force' si es lo que quieres."
            );
            self.last_status = 1;
            return Flow::Continue;
        }
        Flow::Exit(code)
    }

    fn builtin_history(&mut self, args: &[String]) -> i32 {
        if args.iter().any(|a| a == "-c") {
            self.history.clear();
            return 0;
        }
        for (i, h) in self.history.iter().enumerate() {
            println!("{:4}  {}", i + 1, h);
        }
        0
    }

    /// fork/exec de un comando externo buscandolo en $PATH.
    fn run_external(&mut self, argv: &[String]) -> i32 {
        let prog = &argv[0];
        let resolved: PathBuf = if prog.contains('/') {
            PathBuf::from(prog)
        } else {
            match find_in_path(prog) {
                Some(p) => p,
                None => {
                    eprintln!("aegis: {}: comando no encontrado", prog);
                    return 127;
                }
            }
        };
        if !is_executable(&resolved) {
            eprintln!("aegis: {}: permiso denegado / no ejecutable", prog);
            return 126;
        }

        let mut command = Command::new(&resolved);
        command.args(&argv[1..]);
        // El hijo debe recibir Ctrl-C con la disposicion por defecto,
        // aunque el padre lo ignore mientras espera (patron clasico).
        unsafe {
            command.pre_exec(|| {
                signal(SIGINT, SIG_DFL);
                signal(SIGQUIT, SIG_DFL);
                Ok(())
            });
            signal(SIGINT, SIG_IGN);
        }
        let result = command.status();
        install_sigint_handler();

        match result {
            Ok(st) => {
                if let Some(sig) = st.signal() {
                    if sig == SIGINT {
                        println!("^C");
                        INTERRUPTED.store(true, Ordering::SeqCst);
                    } else {
                        eprintln!("aegis: {}: terminado por senal {}", prog, sig);
                    }
                    128 + sig
                } else {
                    st.code().unwrap_or(1)
                }
            }
            Err(e) => {
                eprintln!("aegis: {}: {}", prog, e);
                if e.kind() == io::ErrorKind::PermissionDenied {
                    126
                } else {
                    127
                }
            }
        }
    }
}

fn find_in_path(prog: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH").unwrap_or_else(|| OsString::from(DEFAULT_PATH));
    for dir in env::split_paths(&path_var) {
        let dir = if dir.as_os_str().is_empty() {
            PathBuf::from(".")
        } else {
            dir
        };
        let cand = dir.join(prog);
        if is_executable(&cand) {
            return Some(cand);
        }
    }
    None
}

fn is_executable(p: &Path) -> bool {
    match fs::metadata(p) {
        Ok(m) => m.is_file() && (m.permissions().mode() & 0o111) != 0,
        Err(_) => false,
    }
}

fn split_assignment(s: &str) -> Option<(&str, &str)> {
    let (k, v) = s.split_once('=')?;
    if is_valid_name(k) {
        Some((k, v))
    } else {
        None
    }
}

fn is_valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !s.chars().next().unwrap().is_ascii_digit()
}

// ---------------------------------------------------------------------------
// Parseo: separacion por ';' y tokenizacion con comillas
// ---------------------------------------------------------------------------

/// Divide por `;` no entrecomillados. Errores: comilla sin cerrar,
/// operadores aun no soportados (`|`, `>`, `<`, `&`) fuera de comillas.
fn split_commands(line: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = line.chars().peekable();
    let mut quote: Option<char> = None;
    while let Some(c) = chars.next() {
        match quote {
            Some(q) => {
                cur.push(c);
                if c == q {
                    quote = None;
                } else if c == '\\' && q == '"' {
                    if let Some(n) = chars.next() {
                        cur.push(n);
                    }
                }
            }
            None => match c {
                '\'' | '"' => {
                    quote = Some(c);
                    cur.push(c);
                }
                '\\' => {
                    cur.push(c);
                    if let Some(n) = chars.next() {
                        cur.push(n);
                    }
                }
                ';' => {
                    out.push(std::mem::take(&mut cur));
                }
                '|' | '>' | '<' | '&' => {
                    return Err(format!(
                        "operador '{}' todavia no soportado (sin pipes/redirecciones en v{})",
                        c, VERSION
                    ));
                }
                _ => cur.push(c),
            },
        }
    }
    if quote.is_some() {
        return Err("comilla sin cerrar".to_string());
    }
    out.push(cur);
    Ok(out)
}

/// Tokeniza un comando: espacios, '...' literal, "..." con expansion,
/// \ escape, $VAR/${VAR}/$? fuera de comillas simples, ~ inicial, # comentario.
fn tokenize(seg: &str, last_status: i32) -> Result<Vec<String>, String> {
    let mut argv: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut has_cur = false;
    let mut chars = seg.chars().peekable();

    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => {
                if has_cur {
                    argv.push(std::mem::take(&mut cur));
                    has_cur = false;
                }
            }
            '#' if !has_cur => break, // comentario hasta fin de segmento
            '\'' => {
                has_cur = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(ch) => cur.push(ch),
                        None => return Err("comilla simple sin cerrar".to_string()),
                    }
                }
            }
            '"' => {
                has_cur = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(n @ ('"' | '\\' | '$')) => cur.push(n),
                            Some(n) => {
                                cur.push('\\');
                                cur.push(n);
                            }
                            None => return Err("comilla doble sin cerrar".to_string()),
                        },
                        Some('$') => cur.push_str(&expand_dollar(&mut chars, last_status)),
                        Some(ch) => cur.push(ch),
                        None => return Err("comilla doble sin cerrar".to_string()),
                    }
                }
            }
            '\\' => {
                has_cur = true;
                match chars.next() {
                    Some(n) => cur.push(n),
                    None => cur.push('\\'),
                }
            }
            '$' => {
                has_cur = true;
                cur.push_str(&expand_dollar(&mut chars, last_status));
            }
            '~' if !has_cur
                && matches!(chars.peek(), None | Some('/') | Some(' ') | Some('\t')) =>
            {
                has_cur = true;
                cur.push_str(&env::var("HOME").unwrap_or_else(|_| "/root".into()));
            }
            _ => {
                has_cur = true;
                cur.push(c);
            }
        }
    }
    if has_cur {
        argv.push(cur);
    }
    Ok(argv)
}

fn expand_dollar(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, last_status: i32) -> String {
    match chars.peek() {
        Some('?') => {
            chars.next();
            last_status.to_string()
        }
        Some('{') => {
            chars.next();
            let mut name = String::new();
            for c in chars.by_ref() {
                if c == '}' {
                    break;
                }
                name.push(c);
            }
            if name == "?" {
                last_status.to_string()
            } else {
                env::var(&name).unwrap_or_default()
            }
        }
        Some(c) if c.is_ascii_alphabetic() || *c == '_' => {
            let mut name = String::new();
            while let Some(c) = chars.peek() {
                if c.is_ascii_alphanumeric() || *c == '_' {
                    name.push(*c);
                    chars.next();
                } else {
                    break;
                }
            }
            env::var(&name).unwrap_or_default()
        }
        _ => "$".to_string(),
    }
}

// ---------------------------------------------------------------------------
// Builtins
// ---------------------------------------------------------------------------

fn builtin_help(args: &[String]) -> i32 {
    if let Some(topic) = args.first() {
        let text = match topic.as_str() {
            "cd" => "cd [dir|-|~]      cambia de directorio (sin arg: $HOME)",
            "ls" => "ls [-a] [-l] [ruta...]  lista directorios (builtin, sin BusyBox)",
            "cat" => "cat [fichero...|-]  vuelca ficheros (sin arg: stdin)",
            "uname" => "uname [-a|-s|-n|-r|-v|-m]  datos de /proc/sys/kernel",
            "uptime" => "uptime            tiempo encendido y carga (/proc)",
            "export" => "export [NOMBRE=valor...]  sin arg lista el entorno exportado",
            "history" => "history [-c]      historial en memoria; !! y !n repiten",
            "poweroff" => "poweroff          sync + apagado (BusyBox -f o sysrq)",
            "reboot" => "reboot            sync + reinicio (BusyBox -f o sysrq)",
            "exit" => "exit [codigo]     sale (protegido si soy PID 1; --force)",
            _ => {
                eprintln!("aegis: help: no hay ayuda para '{}'", topic);
                return 1;
            }
        };
        println!("{}", text);
        return 0;
    }
    println!("aegis-shell {} - shell principal de AEGIS-OS", VERSION);
    println!("Builtins:");
    println!("  help [tema]   echo [-n] [-e]   pwd        cd [dir|-|~]");
    println!("  ls [-a] [-l]  cat [fich...]    uname [-a] uptime");
    println!("  clear         env              export     true / false");
    println!("  history [-c]  exit [codigo]    poweroff   reboot");
    println!(
        "Sintaxis: comillas '...' \"...\", ';' entre comandos, $VAR, ${{VAR}}, $?, ~, # comentario"
    );
    println!(
        "Externos: se buscan en $PATH (defecto {}) via fork/exec; BusyBox es el respaldo.",
        DEFAULT_PATH
    );
    println!("Aun no: pipes, redirecciones, &&/||, globbing, job control, flechas de historial.");
    0
}

fn builtin_echo(args: &[String]) -> i32 {
    let mut newline = true;
    let mut escapes = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-n" => newline = false,
            "-e" => escapes = true,
            "-ne" | "-en" => {
                newline = false;
                escapes = true;
            }
            _ => break,
        }
        i += 1;
    }
    let mut out = args[i..].join(" ");
    if escapes {
        out = out
            .replace("\\n", "\n")
            .replace("\\t", "\t")
            .replace("\\\\", "\\");
    }
    if newline {
        println!("{}", out);
    } else {
        print!("{}", out);
        let _ = io::stdout().flush();
    }
    0
}

fn builtin_pwd() -> i32 {
    match env::current_dir() {
        Ok(p) => {
            println!("{}", p.display());
            0
        }
        Err(e) => {
            eprintln!("aegis: pwd: {}", e);
            1
        }
    }
}

fn builtin_cd(args: &[String]) -> i32 {
    if args.len() > 1 {
        eprintln!("aegis: cd: demasiados argumentos");
        return 1;
    }
    let home = env::var("HOME").unwrap_or_else(|_| "/root".into());
    let (target, print_after) = match args.first().map(|s| s.as_str()) {
        None | Some("~") => (home, false),
        Some("-") => match env::var("OLDPWD") {
            Ok(p) => (p, true),
            Err(_) => {
                eprintln!("aegis: cd: OLDPWD no definido");
                return 1;
            }
        },
        Some(p) => (p.to_string(), false),
    };
    let old = env::current_dir().ok();
    match env::set_current_dir(&target) {
        Ok(()) => {
            if let Some(old) = old {
                env::set_var("OLDPWD", old);
            }
            if let Ok(cwd) = env::current_dir() {
                env::set_var("PWD", &cwd);
                if print_after {
                    println!("{}", cwd.display());
                }
            }
            0
        }
        Err(e) => {
            eprintln!("aegis: cd: {}: {}", target, e);
            1
        }
    }
}

fn builtin_ls(args: &[String]) -> i32 {
    let mut all = false;
    let mut long = false;
    let mut paths: Vec<&str> = Vec::new();
    for a in args {
        if a.starts_with('-') && a.len() > 1 && paths.is_empty() {
            for f in a[1..].chars() {
                match f {
                    'a' => all = true,
                    'l' => long = true,
                    '1' => {}
                    _ => {
                        eprintln!(
                            "aegis: ls: opcion no soportada '-{}' (usa el ls de BusyBox via ruta)",
                            f
                        );
                        return 1;
                    }
                }
            }
        } else {
            paths.push(a);
        }
    }
    if paths.is_empty() {
        paths.push(".");
    }
    let mut status = 0;
    for (idx, path) in paths.iter().enumerate() {
        if paths.len() > 1 {
            if idx > 0 {
                println!();
            }
            println!("{}:", path);
        }
        let md = match fs::metadata(path) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("aegis: ls: {}: {}", path, e);
                status = 1;
                continue;
            }
        };
        if !md.is_dir() {
            print_ls_entry(Path::new(path), path, long);
            continue;
        }
        let mut names: Vec<(String, PathBuf)> = Vec::new();
        match fs::read_dir(path) {
            Ok(rd) => {
                for entry in rd.flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if !all && name.starts_with('.') {
                        continue;
                    }
                    names.push((name, entry.path()));
                }
            }
            Err(e) => {
                eprintln!("aegis: ls: {}: {}", path, e);
                status = 1;
                continue;
            }
        }
        names.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, full) in &names {
            print_ls_entry(full, name, long);
        }
    }
    status
}

fn print_ls_entry(full: &Path, display: &str, long: bool) {
    // symlink_metadata para no seguir enlaces al clasificar.
    let md = fs::symlink_metadata(full).ok();
    let suffix = match &md {
        Some(m) if m.file_type().is_symlink() => "@",
        Some(m) if m.is_dir() => "/",
        Some(m) if (m.permissions().mode() & 0o111) != 0 => "*",
        _ => "",
    };
    if long {
        let (kind, size) = match &md {
            Some(m) if m.file_type().is_symlink() => ('l', m.len()),
            Some(m) if m.is_dir() => ('d', m.len()),
            Some(m) => ('-', m.len()),
            None => ('?', 0),
        };
        let link = if kind == 'l' {
            fs::read_link(full)
                .map(|t| format!(" -> {}", t.display()))
                .unwrap_or_default()
        } else {
            String::new()
        };
        println!("{} {:>10} {}{}{}", kind, size, display, suffix, link);
    } else {
        println!("{}{}", display, suffix);
    }
}

fn builtin_cat(args: &[String]) -> i32 {
    let stdout = io::stdout();
    let mut out = stdout.lock();
    if args.is_empty() {
        return copy_stdin(&mut out);
    }
    let mut status = 0;
    for path in args {
        if path == "-" {
            status |= copy_stdin(&mut out);
            continue;
        }
        match fs::File::open(path) {
            Ok(mut f) => {
                if io::copy(&mut f, &mut out).is_err() {
                    eprintln!("aegis: cat: {}: error de lectura", path);
                    status = 1;
                }
            }
            Err(e) => {
                eprintln!("aegis: cat: {}: {}", path, e);
                status = 1;
            }
        }
    }
    let _ = out.flush();
    status
}

fn copy_stdin(out: &mut impl Write) -> i32 {
    let stdin = io::stdin();
    let mut locked = stdin.lock();
    let mut buf = [0u8; 8192];
    loop {
        match locked.read(&mut buf) {
            Ok(0) => return 0,
            Ok(n) => {
                if out.write_all(&buf[..n]).is_err() {
                    return 1;
                }
                let _ = out.flush();
            }
            Err(_) => return 1,
        }
    }
}

fn read_proc_trim(path: &str) -> String {
    fs::read_to_string(path)
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "unknown".to_string())
}

fn builtin_uname(args: &[String]) -> i32 {
    let sysname = read_proc_trim("/proc/sys/kernel/ostype");
    let nodename = read_proc_trim("/proc/sys/kernel/hostname");
    let release = read_proc_trim("/proc/sys/kernel/osrelease");
    let version = read_proc_trim("/proc/sys/kernel/version");
    let machine = env::consts::ARCH; // arquitectura del binario (x86_64, aarch64...)
    let mut fields: Vec<&str> = Vec::new();
    if args.is_empty() {
        fields.push(&sysname);
    }
    for a in args {
        if !a.starts_with('-') {
            eprintln!("aegis: uname: argumento no soportado '{}'", a);
            return 1;
        }
        for f in a[1..].chars() {
            match f {
                'a' => fields.extend([&sysname, &nodename, &release, &version, machine]),
                's' => fields.push(&sysname),
                'n' => fields.push(&nodename),
                'r' => fields.push(&release),
                'v' => fields.push(&version),
                'm' | 'p' | 'i' => fields.push(machine),
                'o' => fields.push(&sysname),
                _ => {
                    eprintln!("aegis: uname: opcion no soportada '-{}'", f);
                    return 1;
                }
            }
        }
    }
    println!("{}", fields.join(" "));
    0
}

fn builtin_uptime() -> i32 {
    let raw = match fs::read_to_string("/proc/uptime") {
        Ok(s) => s,
        Err(e) => {
            eprintln!("aegis: uptime: /proc/uptime: {}", e);
            return 1;
        }
    };
    let secs: f64 = raw
        .split_whitespace()
        .next()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0.0);
    let total = secs as u64;
    let (d, h, m) = (total / 86400, (total % 86400) / 3600, (total % 3600) / 60);
    let mut up = String::new();
    if d > 0 {
        up.push_str(&format!("{}d ", d));
    }
    up.push_str(&format!("{}h {:02}m", h, m));
    let load = fs::read_to_string("/proc/loadavg")
        .map(|s| s.split_whitespace().take(3).collect::<Vec<_>>().join(" "))
        .unwrap_or_else(|_| "?".into());
    println!("up {}, load average: {}", up, load);
    0
}

fn builtin_clear() -> i32 {
    // ANSI/VT100: valido en consola serie y en la mayoria de terminales.
    print!("\x1b[2J\x1b[H");
    let _ = io::stdout().flush();
    0
}

fn sorted_env() -> Vec<(OsString, OsString)> {
    let mut vars: Vec<_> = env::vars_os().collect();
    vars.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    vars
}

fn builtin_env() -> i32 {
    for (k, v) in sorted_env() {
        println!("{}={}", k.to_string_lossy(), v.to_string_lossy());
    }
    0
}

fn builtin_export(args: &[String]) -> i32 {
    if args.is_empty() {
        for (k, v) in sorted_env() {
            println!(
                "export {}='{}'",
                k.to_string_lossy(),
                v.to_string_lossy().replace('\'', "'\\''")
            );
        }
        return 0;
    }
    let mut status = 0;
    for a in args {
        if let Some((k, v)) = split_assignment(a) {
            env::set_var(k, v);
        } else if is_valid_name(a) {
            // Ya esta en el entorno del proceso (o no existe): nada que hacer,
            // los hijos heredan env::vars automaticamente.
            if env::var_os(a).is_none() {
                env::set_var(a, "");
            }
        } else {
            eprintln!("aegis: export: '{}': no es un identificador valido", a);
            status = 1;
        }
    }
    status
}

/// poweroff/reboot: sync, luego BusyBox con -f (necesario si somos PID 1:
/// sin -f solo senalaria al init, que somos nosotros), y como ultimo
/// recurso magic sysrq. Si todo falla, error y la shell sigue viva.
fn builtin_power(action: &str) -> i32 {
    unsafe { sync() };
    let candidates = [
        format!("/sbin/{}", action),
        format!("/bin/{}", action),
        format!("/usr/bin/{}", action),
    ];
    for cand in &candidates {
        if is_executable(Path::new(cand)) {
            println!("aegis: {}...", action);
            let _ = io::stdout().flush();
            match Command::new(cand).arg("-f").status() {
                Ok(st) if st.success() => return 0, // el sistema ya se apaga
                Ok(st) => eprintln!("aegis: {} salio con {:?}", cand, st.code()),
                Err(e) => eprintln!("aegis: {}: {}", cand, e),
            }
            break;
        }
    }
    // Fallback: magic sysrq ('o' = poweroff, 'b' = reboot inmediato).
    let key = if action == "poweroff" { "o" } else { "b" };
    match fs::write("/proc/sysrq-trigger", key) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!(
                "aegis: {}: no se pudo ({}); sin BusyBox ejecutable ni sysrq. Sigo vivo.",
                action, e
            );
            1
        }
    }
}

// ---------------------------------------------------------------------------
// main: REPL sobre stdin (consola serie) o -c "comando"
// ---------------------------------------------------------------------------

fn print_usage() {
    println!("aegis-shell {} - shell principal de AEGIS-OS", VERSION);
    println!("Uso: aegis-shell [-c \"comando\"] [--help] [--version]");
    println!(
        "Sin argumentos: REPL con prompt '{}' leyendo de stdin.",
        PROMPT
    );
    println!("AEGIS_SHELL_NO_PROMPT=1 suprime el prompt (scripts/pipe).");
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    install_sigint_handler();
    let mut shell = Shell::new();

    match args.first().map(|s| s.as_str()) {
        Some("--help") | Some("-h") => {
            print_usage();
            return;
        }
        Some("--version") | Some("-V") => {
            println!("aegis-shell {}", VERSION);
            return;
        }
        Some("-c") => {
            let Some(cmd) = args.get(1) else {
                eprintln!("aegis: -c necesita un comando");
                process::exit(2);
            };
            match shell.run_line(cmd) {
                Flow::Exit(code) => process::exit(code),
                Flow::Continue => process::exit(shell.last_status),
            }
        }
        Some(other) => {
            eprintln!("aegis: argumento no soportado '{}'", other);
            print_usage();
            process::exit(2);
        }
        None => {}
    }

    let show_prompt = env::var_os("AEGIS_SHELL_NO_PROMPT").is_none();
    let stdin = io::stdin();
    let mut lines = stdin.lock().lines();
    loop {
        if show_prompt {
            // Prompt por Assembly: write(2) cruda, sin lock ni formato.
            asm_sys::asm_write_all(1, PROMPT.as_bytes());
        }
        match lines.next() {
            Some(Ok(line)) => {
                if INTERRUPTED.swap(false, Ordering::SeqCst) {
                    // Ctrl-C en el prompt: descarta la linea y repinta.
                    println!("^C");
                    shell.last_status = 130;
                    continue;
                }
                match shell.run_line(&line) {
                    Flow::Exit(code) => process::exit(code),
                    Flow::Continue => {}
                }
            }
            Some(Err(e)) => {
                if INTERRUPTED.swap(false, Ordering::SeqCst) {
                    println!("^C");
                    shell.last_status = 130;
                    continue;
                }
                eprintln!("aegis: error leyendo stdin: {}", e);
                if shell.is_pid1 {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                    continue;
                }
                process::exit(1);
            }
            None => {
                // EOF: en pipe/script es el final normal. Como PID 1 en
                // consola serie no podemos morir: esperar y reintentar
                // (la consola puede reabrirse). Nota: Lines sobre un fd
                // en EOF devuelve None repetidamente, de ahi el sleep.
                if shell.is_pid1 {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                    continue;
                }
                if stdin_is_tty() {
                    println!("exit");
                }
                process::exit(shell.last_status);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_por_punto_y_coma_respetando_comillas() {
        let v = split_commands("echo a; echo 'b;c'; echo \"d;e\"").unwrap();
        assert_eq!(v.len(), 3);
        assert_eq!(v[1].trim(), "echo 'b;c'");
    }

    #[test]
    fn operadores_no_soportados_dan_error() {
        assert!(split_commands("ls | grep x").is_err());
        assert!(split_commands("echo hola > /tmp/x").is_err());
        assert!(split_commands("echo 'a|b>c'").is_ok());
    }

    #[test]
    fn comillas_y_expansion() {
        env::set_var("AEGIS_TEST_VAR", "mundo");
        let v = tokenize(
            "echo 'a  b' \"hola $AEGIS_TEST_VAR\" ${AEGIS_TEST_VAR} $?",
            7,
        )
        .unwrap();
        assert_eq!(v, vec!["echo", "a  b", "hola mundo", "mundo", "7"]);
    }

    #[test]
    fn escape_y_comentario() {
        let v = tokenize(r"echo a\ b # resto ignorado", 0).unwrap();
        assert_eq!(v, vec!["echo", "a b"]);
    }

    #[test]
    fn comilla_sin_cerrar_es_error() {
        assert!(tokenize("echo 'abc", 0).is_err());
        assert!(split_commands("echo \"abc").is_err());
    }

    #[test]
    fn asignaciones_validas() {
        assert_eq!(split_assignment("FOO=bar"), Some(("FOO", "bar")));
        assert_eq!(split_assignment("1FOO=bar"), None);
        assert_eq!(split_assignment("sin-igual"), None);
    }
}
