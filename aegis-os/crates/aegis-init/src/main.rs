//! aegis-init — PID 1 for AEGIS-OS (Alpine minimal, bare metal).
//!
//! Zero external crates: the handful of libc calls an init needs
//! (mount/mknod/sethostname/waitpid/kill/sync/reboot/signal/setsid/ioctl)
//! are declared directly as FFI. This keeps the static-musl binary tiny and
//! the supply chain empty; the coordinator only has to add the
//! x86_64-unknown-linux-musl target and copy the binary to /sbin/init.
//!
//! Duties, in order:
//!   1. Guarantee /dev/console exists and fds 0/1/2 are open on it.
//!   2. Mount devtmpfs on /dev, proc on /proc, sysfs on /sys, devpts on
//!      /dev/pts, tmpfs on /run, /tmp, /dev/shm, cgroup2 if available.
//!   3. sethostname("aegis-os").
//!   4. Print a banner including uptime from /proc/uptime.
//!   5. Launch /bin/aegis-shell in its own session with /dev/console as
//!      controlling terminal (so kernel `console=ttyS0` gives a serial
//!      shell and `console=tty0` a VGA shell, with no code change).
//!   6. Reap every zombie (waitpid(-1)), relaunch the shell when it exits,
//!      and power off cleanly on SIGTERM/SIGPWR/SIGUSR2 (halt on SIGUSR1,
//!      reboot on SIGINT = Ctrl-Alt-Del) or on a shell crash-loop.
//!
//! Safety when run by hand on a dev machine (pid != 1): mounts, hostname
//! and poweroff are skipped, the shell runs once and its exit code is
//! propagated. `--check` prints the banner and exits. The shell path can
//! be overridden with AEGIS_INIT_SHELL *only* in this non-PID-1 mode.

mod asm_sys;
use std::ffi::CString;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::symlink;
use std::os::unix::io::AsRawFd;
use std::os::unix::process::CommandExt;
use std::process::{exit, Command, Stdio};
use std::sync::atomic::{AtomicI32, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// libc FFI (glibc and musl agree on these signatures on x86_64/aarch64)
// ---------------------------------------------------------------------------
type CInt = std::ffi::c_int;
type CUlong = std::ffi::c_ulong;

extern "C" {
    fn mount(
        source: *const u8,
        target: *const u8,
        fstype: *const u8,
        flags: CUlong,
        data: *const u8,
    ) -> CInt;
    fn mknod(path: *const u8, mode: u32, dev: u64) -> CInt;
    fn sethostname(name: *const u8, len: usize) -> CInt;
    fn getpid() -> CInt;
    fn waitpid(pid: CInt, status: *mut CInt, options: CInt) -> CInt;
    fn kill(pid: CInt, sig: CInt) -> CInt;
    fn sync();
    fn reboot(cmd: CInt) -> CInt;
    fn signal(signum: CInt, handler: usize) -> usize;
    fn setsid() -> CInt;
    fn ioctl(fd: CInt, request: CUlong, ...) -> CInt;
    fn dup2(oldfd: CInt, newfd: CInt) -> CInt;
    fn fcntl(fd: CInt, cmd: CInt, ...) -> CInt;
    fn umask(mask: u32) -> u32;
}

// Signals
const SIGHUP: CInt = 1;
const SIGINT: CInt = 2;
const SIGQUIT: CInt = 3;
const SIGKILL: CInt = 9;
const SIGUSR1: CInt = 10;
const SIGUSR2: CInt = 12;
const SIGTERM: CInt = 15;
const SIGCHLD: CInt = 17;
const SIGCONT: CInt = 18;
const SIGTSTP: CInt = 20;
const SIGTTIN: CInt = 21;
const SIGTTOU: CInt = 22;
const SIGPWR: CInt = 30;
const SIG_DFL: usize = 0;

// mount flags
const MS_NOSUID: CUlong = 2;
const MS_NODEV: CUlong = 4;
const MS_NOEXEC: CUlong = 8;
const MS_RELATIME: CUlong = 1 << 21;

// waitpid / fcntl / ioctl
const WNOHANG: CInt = 1;
const F_GETFD: CInt = 1;
const F_DUPFD_CLOEXEC: CInt = 1030;
const TIOCSCTTY: CUlong = 0x540E;

// reboot commands (linux/reboot.h)
const RB_AUTOBOOT: CInt = 0x0123_4567;
const RB_HALT_SYSTEM: CInt = 0xcdef_0123u32 as CInt;
const RB_POWER_OFF: CInt = 0x4321_fedc;

// errno values we special-case
const ENOENT: i32 = 2;
const EEXIST: i32 = 17;
const EBUSY: i32 = 16;

const HOSTNAME: &str = "aegis-os";
const DEFAULT_SHELL: &str = "/bin/aegis-shell";
const RESCUE_SHELL: &str = "/bin/sh";
/// Shell exits faster than this count towards the crash-loop limit.
const FAST_EXIT: Duration = Duration::from_secs(2);
const MAX_FAST_EXITS: u32 = 5;

// Pending shutdown action requested via signal (checked in the reap loop;
// signal() implies SA_RESTART on glibc/musl, so we poll waitpid(WNOHANG)
// instead of blocking in waitpid, which would never return EINTR).
const ACTION_NONE: i32 = 0;
const ACTION_POWEROFF: i32 = 1;
const ACTION_HALT: i32 = 2;
const ACTION_REBOOT: i32 = 3;
static PENDING_ACTION: AtomicI32 = AtomicI32::new(ACTION_NONE);

extern "C" fn on_signal(sig: CInt) {
    let action = match sig {
        SIGTERM | SIGPWR | SIGUSR2 => ACTION_POWEROFF,
        SIGUSR1 => ACTION_HALT,
        SIGINT => ACTION_REBOOT, // Ctrl-Alt-Del is delivered to PID 1 as SIGINT
        _ => ACTION_NONE,        // SIGCHLD/SIGHUP: reap loop handles it
    };
    if action != ACTION_NONE {
        PENDING_ACTION.store(action, Ordering::SeqCst);
    }
}

fn log(msg: &str) {
    // PID 1 logging = the console. Never panic on a dead console.
    // Log por Assembly: write(2) cruda, sin lock ni formato de std.
    asm_sys::asm_write_all(1, b"[aegis-init] ");
    asm_sys::asm_write_all(1, msg.as_bytes());
    asm_sys::asm_write_all(1, b"\n");
}

fn last_errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

fn cstr(s: &str) -> CString {
    // All our strings are literals without NUL bytes.
    CString::new(s).unwrap_or_else(|_| CString::new("").expect("empty cstring"))
}

/// Linux makedev(): encode major/minor into a dev_t.
fn makedev(major: u64, minor: u64) -> u64 {
    ((major & 0xfff) << 8)
        | (minor & 0xff)
        | ((minor & !0xff) << 12)
        | ((major & !0xfff) << 32)
}

/// Create a character device node if the path does not exist yet.
fn ensure_char_device(path: &str, major: u64, minor: u64, mode: u32) {
    if fs::metadata(path).is_ok() {
        return;
    }
    const S_IFCHR: u32 = 0o020_000;
    let c = cstr(path);
    let rc = unsafe { mknod(c.as_ptr() as *const u8, S_IFCHR | mode, makedev(major, minor)) };
    if rc != 0 {
        let e = last_errno();
        if e != EEXIST {
            log(&format!("mknod {path} (c {major}:{minor}) failed: errno {e}"));
        }
    }
}

/// Open /dev/console read/write, creating /dev and the node first if the
/// rootfs/initramfs did not provide them. Returns None if still impossible
/// (caller falls back to inherited stdio).
fn open_console() -> Option<File> {
    for attempt in 0..2 {
        if let Ok(f) = OpenOptions::new().read(true).write(true).open("/dev/console") {
            return Some(f);
        }
        if attempt == 0 {
            let _ = fs::create_dir_all("/dev");
            ensure_char_device("/dev/console", 5, 1, 0o600);
        }
    }
    None
}

/// PID 1 must never run with closed std fds: the first file any child opens
/// would silently become stdin/stdout. Point missing fds at the console.
fn ensure_stdio(console: &File) {
    let cfd = console.as_raw_fd();
    for fd in 0..3 {
        let rc = unsafe { fcntl(fd, F_GETFD) };
        if rc == -1 {
            unsafe { dup2(cfd, fd) };
        }
    }
}

fn do_mount(source: &str, target: &str, fstype: &str, flags: CUlong, data: Option<&str>) {
    let _ = fs::create_dir_all(target);
    let (s, t, f) = (cstr(source), cstr(target), cstr(fstype));
    let d = data.map(cstr);
    let data_ptr = d
        .as_ref()
        .map(|c| c.as_ptr() as *const u8)
        .unwrap_or(std::ptr::null());
    let rc = unsafe {
        mount(
            s.as_ptr() as *const u8,
            t.as_ptr() as *const u8,
            f.as_ptr() as *const u8,
            flags,
            data_ptr,
        )
    };
    if rc != 0 {
        let e = last_errno();
        if e == EBUSY {
            log(&format!("{target} already mounted, keeping it"));
        } else {
            // Boot must go on: a missing /run or cgroup2 must not brick
            // the machine before the shell starts.
            log(&format!(
                "mount {fstype} on {target} failed: errno {e} (continuing)"
            ));
        }
    }
}

fn mount_all() {
    let pseudo = MS_NOSUID | MS_NODEV | MS_NOEXEC | MS_RELATIME;
    // devtmpfs first: kernel populates console/null/tty/ptmx for us.
    do_mount("devtmpfs", "/dev", "devtmpfs", MS_NOSUID | MS_RELATIME, Some("mode=0755"));
    // In case devtmpfs is unavailable (CONFIG_DEVTMPFS off) or incomplete.
    ensure_char_device("/dev/console", 5, 1, 0o600);
    ensure_char_device("/dev/null", 1, 3, 0o666);
    ensure_char_device("/dev/zero", 1, 5, 0o666);
    ensure_char_device("/dev/full", 1, 7, 0o666);
    ensure_char_device("/dev/tty", 5, 0, 0o666);
    ensure_char_device("/dev/ptmx", 5, 2, 0o666);
    ensure_char_device("/dev/random", 1, 8, 0o666);
    ensure_char_device("/dev/urandom", 1, 9, 0o666);
    for (link, target) in [
        ("/dev/fd", "/proc/self/fd"),
        ("/dev/stdin", "/proc/self/fd/0"),
        ("/dev/stdout", "/proc/self/fd/1"),
        ("/dev/stderr", "/proc/self/fd/2"),
    ] {
        if fs::symlink_metadata(link).is_err() {
            let _ = symlink(target, link);
        }
    }

    do_mount("proc", "/proc", "proc", pseudo, None);
    do_mount("sysfs", "/sys", "sysfs", pseudo, None);
    let _ = fs::create_dir_all("/dev/pts");
    do_mount(
        "devpts",
        "/dev/pts",
        "devpts",
        MS_NOSUID | MS_NOEXEC | MS_RELATIME,
        Some("gid=5,mode=0620,ptmxmode=0666"),
    );
    let _ = fs::create_dir_all("/dev/shm");
    do_mount("tmpfs", "/dev/shm", "tmpfs", MS_NOSUID | MS_NODEV, Some("mode=1777"));
    do_mount("tmpfs", "/run", "tmpfs", MS_NOSUID | MS_NODEV | MS_RELATIME, Some("mode=0755"));
    do_mount("tmpfs", "/tmp", "tmpfs", MS_NOSUID | MS_NODEV, Some("mode=1777"));
    // Optional: unified cgroup hierarchy for later service management.
    let _ = fs::create_dir_all("/sys/fs/cgroup");
    do_mount("cgroup2", "/sys/fs/cgroup", "cgroup2", pseudo, None);
}

fn set_hostname() {
    let rc = unsafe { sethostname(HOSTNAME.as_ptr(), HOSTNAME.len()) };
    if rc != 0 {
        log(&format!("sethostname({HOSTNAME}) failed: errno {}", last_errno()));
        // Fallback through procfs (works once /proc is mounted).
        let _ = fs::write("/proc/sys/kernel/hostname", HOSTNAME);
    }
}

/// Seconds since boot from /proc/uptime ("123.45 678.90").
fn uptime_secs() -> Option<f64> {
    let text = fs::read_to_string("/proc/uptime").ok()?;
    parse_uptime(&text)
}

fn parse_uptime(text: &str) -> Option<f64> {
    text.split_whitespace().next()?.parse::<f64>().ok()
}

fn kernel_release() -> String {
    fs::read_to_string("/proc/sys/kernel/osrelease")
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "unknown".to_string())
}

fn banner(is_pid1: bool) {
    let uptime = uptime_secs()
        .map(|s| format!("{s:.2}s"))
        .unwrap_or_else(|| "unknown".to_string());
    let mode = if is_pid1 { "pid 1" } else { "dev mode, not pid 1" };
    println!();
    println!("    ___    ______________________   ____  _____");
    println!("   /   |  / ____/ ____/  _/ ___/  / __ \\/ ___/");
    println!("  / /| | / __/ / / __ / / \\__ \\  / / / /\\__ \\ ");
    println!(" / ___ |/ /___/ /_/ // / ___/ / / /_/ /___/ / ");
    println!("/_/  |_/_____/\\____/___//____/  \\____//____/  ");
    println!();
    println!("  AEGIS-OS  hostname={HOSTNAME}  kernel={}  uptime={uptime}  ({mode})", kernel_release());
    println!("  init=aegis-init (rust, static musl)  shell={DEFAULT_SHELL}");
    println!();
    let _ = std::io::stdout().flush();
}

// wait-status decoding (sys/wait.h macros, open-coded)
fn wifexited(status: CInt) -> bool {
    status & 0x7f == 0
}
fn wexitstatus(status: CInt) -> i32 {
    (status >> 8) & 0xff
}
fn wtermsig(status: CInt) -> i32 {
    status & 0x7f
}

/// Reap every exited child. Returns the shell's wait status if the shell
/// was among them. This is PID 1's core job: orphans reparent to us, and
/// un-reaped children pile up as zombies.
fn reap_all(shell_pid: CInt) -> Option<CInt> {
    let mut shell_status = None;
    loop {
        let mut status: CInt = 0;
        let pid = unsafe { waitpid(-1, &mut status, WNOHANG) };
        if pid > 0 {
            if pid == shell_pid {
                shell_status = Some(status);
            } else {
                log(&format!("reaped orphan pid {pid} (status {status})"));
            }
            continue;
        }
        // pid == 0: children exist, none exited. pid < 0: ECHILD/EINTR.
        break;
    }
    shell_status
}

/// Spawn the shell in a new session with /dev/console as controlling tty,
/// so job control (Ctrl-C/Ctrl-Z) targets the shell, not init.
fn spawn_shell(path: &str) -> std::io::Result<CInt> {
    let mut cmd = Command::new(path);
    cmd.env_clear()
        .env("PATH", "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin")
        .env("HOME", "/root")
        .env("USER", "root")
        .env("LOGNAME", "root")
        .env("SHELL", path)
        .env("HOSTNAME", HOSTNAME)
        .env("TERM", std::env::var("TERM").unwrap_or_else(|_| "xterm".to_string()))
        .env("PWD", "/root");
    if fs::metadata("/root").is_ok() {
        cmd.current_dir("/root");
    }

    // Console on 0/1/2. Keep a dup above fd 2 for the pre_exec hook.
    let console_fd: Option<CInt> = match open_console() {
        Some(console) => {
            let raw = console.as_raw_fd();
            let hi = unsafe { fcntl(raw, F_DUPFD_CLOEXEC, 3) };
            let keep = if hi >= 0 { hi } else { raw };
            if let (Ok(i), Ok(o), Ok(e)) =
                (console.try_clone(), console.try_clone(), console.try_clone())
            {
                cmd.stdin(Stdio::from(i))
                    .stdout(Stdio::from(o))
                    .stderr(Stdio::from(e));
            }
            Some(keep)
        }
        None => {
            log("cannot open /dev/console; shell inherits init stdio");
            None
        }
    };

    unsafe {
        cmd.pre_exec(move || {
            // New session + controlling terminal.
            if setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            if let Some(fd) = console_fd {
                dup2(fd, 0);
                dup2(fd, 1);
                dup2(fd, 2);
            }
            // TIOCSCTTY on stdin; failure is non-fatal (shell still runs,
            // just without job-control signals from the tty).
            ioctl(0, TIOCSCTTY, 0);
            // Ignored dispositions survive exec: reset everything init
            // touched so the shell sees a clean signal state.
            for sig in [
                SIGHUP, SIGINT, SIGQUIT, SIGUSR1, SIGUSR2, SIGTERM, SIGCHLD, SIGCONT, SIGTSTP,
                SIGTTIN, SIGTTOU, SIGPWR,
            ] {
                signal(sig, SIG_DFL);
            }
            Ok(())
        });
    }

    let child = cmd.spawn()?;
    let pid = child.id() as CInt;
    // We reap manually with waitpid(-1); dropping the handle does not
    // kill the child, it only gives up std's wait() bookkeeping.
    drop(child);
    Ok(pid)
}

fn describe_exit(status: CInt) -> String {
    if wifexited(status) {
        format!("exited with code {}", wexitstatus(status))
    } else if wtermsig(status) != 0 {
        format!("killed by signal {}", wtermsig(status))
    } else {
        format!("wait status {status}")
    }
}

/// Clean shutdown: TERM everything, grace period reaping, KILL, sync,
/// reboot syscall. Never returns (returning from PID 1 panics the kernel).
fn shutdown(action: i32, is_pid1: bool) -> ! {
    let (name, cmd) = match action {
        ACTION_HALT => ("halt", RB_HALT_SYSTEM),
        ACTION_REBOOT => ("reboot", RB_AUTOBOOT),
        _ => ("poweroff", RB_POWER_OFF),
    };
    if !is_pid1 {
        log(&format!("{name} requested but not pid 1; exiting instead"));
        exit(0);
    }
    log(&format!("{name}: syncing and terminating all processes"));
    unsafe {
        sync();
        kill(-1, SIGTERM); // everyone except init itself
    }
    for _ in 0..30 {
        reap_all(-1);
        sleep(Duration::from_millis(100));
    }
    unsafe {
        kill(-1, SIGKILL);
    }
    for _ in 0..10 {
        if reap_all(-1).is_none() {
            // keep reaping until ECHILD-ish; cheap either way
        }
        sleep(Duration::from_millis(100));
    }
    unsafe {
        sync();
        reboot(cmd);
    }
    // reboot() only returns on failure (e.g. no CAP_SYS_BOOT in a
    // container). Fall back to halt, then park forever: PID 1 must not exit.
    log(&format!("reboot({name}) failed: errno {}; trying halt", last_errno()));
    unsafe {
        reboot(RB_HALT_SYSTEM);
    }
    loop {
        sleep(Duration::from_secs(3600));
    }
}

fn install_signal_handlers() {
    let handler = on_signal as *const () as usize;
    for sig in [SIGTERM, SIGPWR, SIGUSR1, SIGUSR2, SIGINT, SIGCHLD, SIGHUP] {
        unsafe { signal(sig, handler) };
    }
    // SIGPIPE etc. keep defaults; init writes only to the console.
}

fn main() {
    let pid = unsafe { getpid() };
    let is_pid1 = pid == 1;
    let args: Vec<String> = std::env::args().collect();

    if !is_pid1 {
        // Dev-machine safety: never mount/poweroff, honour --check.
        if args.iter().any(|a| a == "--check" || a == "--version") {
            banner(false);
            println!("aegis-init {} (--check ok, uptime source /proc/uptime)", env!("CARGO_PKG_VERSION"));
            return;
        }
        if args.iter().any(|a| a == "--help" || a == "-h") {
            println!("usage: aegis-init [--check]   (as PID 1: no arguments)");
            println!("env:   AEGIS_INIT_SHELL=<path>  shell override, non-PID-1 only");
            return;
        }
    }

    unsafe { umask(0o022) };

    if is_pid1 {
        // Early console before any mount, so mount errors are visible
        // on the serial line.
        if let Some(console) = open_console() {
            ensure_stdio(&console);
        }
        mount_all();
        // devtmpfs may have replaced /dev under us: re-open and re-pin.
        if let Some(console) = open_console() {
            ensure_stdio(&console);
        }
        set_hostname();
    }

    install_signal_handlers();
    banner(is_pid1);

    // Shell selection: fixed path as PID 1; overridable only in dev mode.
    let shell_path = if is_pid1 {
        DEFAULT_SHELL.to_string()
    } else {
        std::env::var("AEGIS_INIT_SHELL").unwrap_or_else(|_| DEFAULT_SHELL.to_string())
    };

    let mut fast_exits: u32 = 0;
    loop {
        // Honour a shutdown signal that arrived between shells.
        let action = PENDING_ACTION.load(Ordering::SeqCst);
        if action != ACTION_NONE {
            shutdown(action, is_pid1);
        }

        let started = Instant::now();
        let shell_pid = match spawn_shell(&shell_path) {
            Ok(pid) => {
                log(&format!("launched {shell_path} as pid {pid} on /dev/console"));
                pid
            }
            Err(e) if e.raw_os_error() == Some(ENOENT) && shell_path == DEFAULT_SHELL => {
                // aegis-shell not installed yet (staging): rescue shell so
                // the box is still usable, loudly logged.
                log(&format!("{DEFAULT_SHELL} not found; falling back to rescue {RESCUE_SHELL}"));
                match spawn_shell(RESCUE_SHELL) {
                    Ok(pid) => pid,
                    Err(e2) => {
                        log(&format!("rescue shell also failed: {e2}"));
                        shutdown(ACTION_POWEROFF, is_pid1);
                    }
                }
            }
            Err(e) => {
                log(&format!("cannot launch {shell_path}: {e}"));
                if !is_pid1 {
                    exit(127);
                }
                fast_exits += 1;
                if fast_exits >= MAX_FAST_EXITS {
                    log("shell cannot start repeatedly; powering off cleanly");
                    shutdown(ACTION_POWEROFF, is_pid1);
                }
                sleep(Duration::from_millis(500));
                continue;
            }
        };

        // Supervise: reap zombies, watch for shutdown signals.
        let status = loop {
            if let Some(status) = reap_all(shell_pid) {
                break status;
            }
            let action = PENDING_ACTION.load(Ordering::SeqCst);
            if action != ACTION_NONE {
                // Ask the shell to exit first, then the global TERM in
                // shutdown() covers everything else.
                unsafe { kill(shell_pid, SIGTERM) };
                shutdown(action, is_pid1);
            }
            sleep(Duration::from_millis(100));
        };

        log(&format!("shell pid {shell_pid} {}", describe_exit(status)));

        if !is_pid1 {
            // Dev mode: single shot, propagate the shell's result.
            if wifexited(status) {
                exit(wexitstatus(status));
            }
            exit(128 + wtermsig(status));
        }

        // PID 1 policy: always relaunch (typing `exit` must not kill the
        // box), but a crash-looping shell means something is broken:
        // back off, and after MAX_FAST_EXITS fast exits power off cleanly
        // instead of spinning the console forever.
        if started.elapsed() < FAST_EXIT {
            fast_exits += 1;
        } else {
            fast_exits = 0;
        }
        if fast_exits >= MAX_FAST_EXITS {
            log(&format!(
                "shell exited {fast_exits} times in under {}s each; powering off cleanly",
                FAST_EXIT.as_secs()
            ));
            shutdown(ACTION_POWEROFF, is_pid1);
        }
        let backoff = Duration::from_millis(200 * u64::from(fast_exits.max(1)));
        log(&format!("relaunching shell in {}ms", backoff.as_millis()));
        sleep(backoff);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn makedev_console() {
        // /dev/console is c 5:1, /dev/null is c 1:3
        assert_eq!(makedev(5, 1), 0x501);
        assert_eq!(makedev(1, 3), 0x103);
        assert_eq!(makedev(5, 2), 0x502); // ptmx
    }

    #[test]
    fn uptime_parsing() {
        assert_eq!(parse_uptime("123.45 678.90\n"), Some(123.45));
        assert_eq!(parse_uptime("0.01 0.00"), Some(0.01));
        assert_eq!(parse_uptime(""), None);
        assert_eq!(parse_uptime("garbage"), None);
    }

    #[test]
    fn wait_status_decoding() {
        assert!(wifexited(0));
        assert_eq!(wexitstatus(0), 0);
        assert_eq!(wexitstatus(3 << 8), 3);
        assert!(!wifexited(9)); // killed by SIGKILL
        assert_eq!(wtermsig(9), 9);
        assert_eq!(describe_exit(0), "exited with code 0");
    }
}
