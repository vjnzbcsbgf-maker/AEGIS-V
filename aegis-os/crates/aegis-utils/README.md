# aegis-utils

Utilidades propias de AEGIS-OS en un solo binario *multicall* (estilo
BusyBox), Rust **sin dependencias** (solo `std` + syscalls Linux crudas
declaradas como `extern "C"`: `statfs`, `mount`, `umount`, `syslog`,
`sethostname`). BusyBox queda como respaldo para todo lo demás
(`sh`, `cp`, `mv`, `init`, …); ver `docs/research/15-rootfs.md`.

## Applets

| Applet | Alcance |
|---|---|
| `echo` | `-n`, `-e`/`-E` (`\n \t \r \0 \\ \c`) |
| `ls` | `-a -l -h -d`, varios paths, symlink target, setuid/sticky en permisos, dueño/grupo desde `/etc/passwd`·`/etc/group` (una columna: salida determinista en pipe/consola) |
| `cat` | binario-seguro, `-` = stdin, `-n` numera |
| `uname` | `-a -s -n -r -v -m -p -i -o` desde `/proc/sys/kernel/*` |
| `uptime` | `/proc/uptime` + load average de `/proc/loadavg` |
| `ps` | default `PID PPID STAT TIME COMMAND`; `ps aux` con %CPU/%MEM/VSZ/RSS/TTY desde `/proc/<pid>/stat` |
| `mount` | sin args lista `/proc/mounts`; con args monta vía syscall (`-t`, `-o ro,nosuid,nodev,noexec,remount,bind,rbind,private,shared,slave,…`) |
| `umount` | `-l` (lazy), `-f` (force), varios targets |
| `df` | `-h`/`-k`, paths o todos los mounts no-pseudo, `statfs` crudo |
| `free` | `-h -b -k -m -g`, Mem/Swap desde `/proc/meminfo` |
| `hostname` | imprime (`-s` corto); con argumento lo fija (root) y persiste en `/etc/hostname` |
| `dmesg` | ring buffer vía `syslog(2)`; `-r` crudo, `-C` limpia; si `dmesg_restrict` lo bloquea, cae a `/var/log/dmesg` |

Dispatch: por `argv[0]` (symlinks `/bin/ls -> aegis-utils`, también
acepta prefijo `aegis-ls`) o por subcomando (`aegis-utils ls -la`).
`aegis-utils --list` lista los applets; applet desconocido sale con 127.
SIGPIPE se restaura a `SIG_DFL`: `ps aux | head` muere en silencio como
coreutils, sin panic de `println!`.

## Build

```sh
export PATH=$HOME/.cargo/bin:$PATH
cargo check
cargo test --release
# Producción (rootfs): estático musl, sin loader dinámico.
rustup target add x86_64-unknown-linux-musl   # una vez, en la máquina de build
cargo build --release --target x86_64-unknown-linux-musl
```

Perfil release (`Cargo.toml`): `opt-level="z"`, `lto=true`,
`codegen-units=1`, `panic="abort"`, `strip=true`.

Tamaño de referencia medido en la máquina de desarrollo (x86_64,
**glibc dinámico**, stripped): **410 960 bytes (~401 KiB)** para los 12
applets. El target musl no estaba instalado en esa máquina; el binario
estático musl hay que medirlo en el build de la rootfs (se espera el
mismo orden de magnitud). Arquitecturas con números de syscall
definidos: x86_64, aarch64, riscv64; en otras, `mount`/`umount`/`df`/
`hostname`(set)/`dmesg` devuelven "unsupported architecture" y el resto
funciona igual.

## Instalación en la rootfs

```sh
install -m 0755 aegis-utils "$ROOTFS/bin/aegis-utils"
for a in echo ls cat uname uptime ps mount umount df free hostname dmesg; do
  ln -sf aegis-utils "$ROOTFS/bin/$a"
done
```

Sin setuid: `mount`/`umount`/`dmesg -C`/`hostname <nombre>` requieren
root (uso de init/scripts); el mount de usuario, si se quiere, lo sigue
dando `busybox-suid` de Alpine.
