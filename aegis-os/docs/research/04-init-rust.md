# 04 — PID 1 en Rust (`aegis-init`)

Subagente 4/20. Crate standalone en `staging/crates/aegis-init/`
(`Cargo.toml` + `src/main.rs`, ~600 líneas con tests). **Sin dependencias
externas**: las llamadas libc que necesita un init (`mount`, `mknod`,
`sethostname`, `waitpid`, `kill`, `sync`, `reboot`, `signal`, `setsid`,
`ioctl`, `dup2`, `fcntl`, `umask`) se declaran como FFI directo. Nada de
init en shell script y nada del crate `libc`/`nix`: cero supply chain y
binario mínimo para musl estático.

## Qué hace, en orden (como PID 1)

1. `umask(022)`.
2. **Consola temprana**: crea `/dev` y el nodo `/dev/console` (c 5:1) si no
   existen, lo abre O_RDWR y garantiza que los fds 0/1/2 están abiertos
   sobre él (si PID 1 arrancara con un fd cerrado, el primer fichero que
   abriera un hijo se convertiría en su stdin/stdout). Así los errores de
   montaje se ven en la línea serie desde el primer instante.
3. **Montajes** (un fallo no aborta el arranque; `EBUSY` = ya montado, se
   conserva — importante si el initramfs ya montó algo):

   | destino | tipo | flags/datos |
   |---|---|---|
   | `/dev` | devtmpfs | `nosuid,relatime,mode=0755` |
   | `/proc` | proc | `nosuid,nodev,noexec,relatime` |
   | `/sys` | sysfs | `nosuid,nodev,noexec,relatime` |
   | `/dev/pts` | devpts | `nosuid,noexec,relatime,gid=5,mode=0620,ptmxmode=0666` |
   | `/dev/shm` | tmpfs | `nosuid,nodev,mode=1777` |
   | `/run` | tmpfs | `nosuid,nodev,relatime,mode=0755` |
   | `/tmp` | tmpfs | `nosuid,nodev,mode=1777` |
   | `/sys/fs/cgroup` | cgroup2 | `nosuid,nodev,noexec,relatime` (opcional) |

   Tras montar devtmpfs se re-abre `/dev/console` (el montaje tapa el nodo
   creado en el rootfs) y se crean si faltan los nodos `null/zero/full/tty/
   ptmx/random/urandom` (por si el kernel va sin `CONFIG_DEVTMPFS`) y los
   symlinks `/dev/fd`, `stdin`, `stdout`, `stderr` → `/proc/self/fd*`.
4. **Hostname**: `sethostname("aegis-os")`, con fallback escribiendo
   `/proc/sys/kernel/hostname`.
5. **Handlers de señal** (ver tabla abajo).
6. **Banner** ASCII con hostname, versión del kernel
   (`/proc/sys/kernel/osrelease`) y **uptime leído de `/proc/uptime`**.
7. **Shell**: lanza `/bin/aegis-shell` en sesión nueva (`setsid`) con
   `/dev/console` como terminal de control (`ioctl TIOCSCTTY`) y en
   stdin/stdout/stderr. Usar `/dev/console` —y no `ttyS0` a pelo— hace que
   el mismo binario dé shell serie con `console=ttyS0` y shell VGA con
   `console=tty0`, según la cmdline del kernel. Entorno limpio
   (`env_clear`): `PATH` estándar Alpine, `HOME=/root`, `USER/LOGNAME=root`,
   `SHELL=/bin/aegis-shell`, `HOSTNAME=aegis-os`, `TERM` heredado o `xterm`,
   cwd `/root`. En el hijo se resetean a `SIG_DFL` todas las señales que
   init tocó (las disposiciones `SIG_IGN` sobreviven al `exec` y romperían
   el job control de la shell).
8. **Supervisión / reap**: bucle `waitpid(-1, WNOHANG)` cada 100 ms que
   recoge *todos* los zombies (los huérfanos se reparentan a PID 1; si no
   se recogen, se acumulan) y vigila señales de apagado. Se hace polling en
   vez de `waitpid` bloqueante porque `signal()` implica `SA_RESTART` en
   glibc y musl: un `waitpid` bloqueante nunca devolvería `EINTR` y el
   apagado por señal no se atendería hasta que saliera la shell. 100 ms de
   latencia es irrelevante para un init y el coste es despreciable.

## Política de salida de la shell

- Como PID 1 **siempre relanza** la shell: teclear `exit` no mata la
  máquina. Backoff de 200 ms × nº de salidas rápidas consecutivas.
- **Crash-loop**: 5 salidas seguidas durando < 2 s cada una ⇒ algo está
  roto; en vez de girar la consola para siempre, **poweroff limpio**.
  Lo mismo si la shell no puede ni arrancar 5 veces seguidas.
- Si `/bin/aegis-shell` no existe (`ENOENT`, p. ej. staging aún sin la
  shell integrada), cae a **rescue `/bin/sh`** con aviso ruidoso en consola;
  si tampoco existe, poweroff limpio. (Revisar si en producción se quiere
  mantener el rescue: es cómodo en bare metal, pero es una shell root sin
  login si falta el binario — en AEGIS-OS la consola ya es root sin login,
  así que no cambia el modelo de amenaza.)

## Señales (convención tipo busybox init)

| señal | acción |
|---|---|
| `SIGTERM`, `SIGPWR`, `SIGUSR2` | poweroff limpio |
| `SIGUSR1` | halt |
| `SIGINT` | reboot (es como el kernel entrega Ctrl-Alt-Del a PID 1; el Ctrl-C de terminal va al grupo en foreground de la shell, no a init) |
| `SIGCHLD`, `SIGHUP` | ignoradas de facto (el bucle de reap se encarga) |

Apagado limpio = `sync()` → `kill(-1, SIGTERM)` (todos menos init) →
3 s recogiendo zombies → `kill(-1, SIGKILL)` → 1 s → `sync()` →
`reboot(RB_POWER_OFF|RB_HALT_SYSTEM|RB_AUTOBOOT)`. Si `reboot()` vuelve
(sin `CAP_SYS_BOOT`, contenedor), intenta halt y se aparca para siempre:
**PID 1 nunca debe salir** (salir = kernel panic).

Nota: como PID 1, el kernel solo entrega señales con handler instalado;
por eso se instalan todos los de la tabla antes de lanzar la shell.

## Optimización / tamaño

`[profile.release]`: `opt-level = "z"`, `lto = true`, `codegen-units = 1`,
`strip = true`, `panic = "abort"`. `panic=abort` es seguro aquí: PID 1 no
puede desenrollar fuera de `main` de todos modos (salir de PID 1 panica el
kernel), abort elimina las tablas de unwinding, y el código evita
`unwrap/expect` en rutas de runtime tratando cada error de syscall
explícitamente.

Referencia medida en esta máquina (gnu dinámico, el musl estático lo
integra el coordinador):

```
cargo build --release   # x86_64-unknown-linux-gnu
target/release/aegis-init: 400104 bytes (392 KiB), stripped, PIE
ldd: libc.so.6, libgcc_s.so.1
```

El binario musl estático será mayor (lleva libc dentro; típicamente
~450–600 KiB con este perfil), pero sin dependencias en el rootfs.

## Integración (coordinador)

```sh
export PATH=$HOME/.cargo/bin:$PATH
cd staging/crates/aegis-init
cargo build --release --target x86_64-unknown-linux-musl
install -m 0755 target/x86_64-unknown-linux-musl/release/aegis-init \
    <rootfs>/sbin/aegis-init
ln -sf aegis-init <rootfs>/sbin/init   # o init=/sbin/aegis-init en cmdline
```

Requisitos del rootfs/kernel:

- `/bin/aegis-shell` ejecutable (o `/bin/sh` como rescue).
- `/dev/console` en el initramfs/rootfs si se quiere salida antes de que
  init monte devtmpfs (init lo crea si puede, pero con rootfs ro puede
  fallar el `mknod`; el kernel además abre `/dev/console` para PID 1).
- Kernel: `CONFIG_DEVTMPFS=y` recomendado (sin él, init crea los nodos
  básicos a mano), `CONFIG_TMPFS`, proc/sysfs/devpts/cgroup2 según la tabla.
- Cmdline típica serie: `console=ttyS0,115200 init=/sbin/aegis-init`.
- Si va como `/init` de initramfs: este init **no hace `switch_root`**;
  o bien el initramfs es el rootfs definitivo (Alpine mínimo en RAM), o el
  coordinador pone un `/init` previo que monte el rootfs real y haga
  `switch_root`/`exec` a este binario ya como PID 1 en el rootfs.

## Modo dev (pid ≠ 1) y tests

Ejecutado a mano en una máquina de desarrollo es inofensivo: no monta, no
cambia el hostname, no apaga; lanza la shell una vez y propaga su código
de salida (127 si no existe, 128+señal si la matan). `--check` imprime el
banner (con uptime real de `/proc/uptime`) y sale 0; `--help` idem.
`AEGIS_INIT_SHELL=<ruta>` permite probar con otra shell **solo en modo
dev** (como PID 1 la ruta es fija, para que nadie la desvíe por entorno).
Ojo: en modo dev la shell sigue abriéndose sobre `/dev/console`, así que su
salida puede no verse en la terminal que lanzó init.

Verificado en esta máquina:

- `cargo check` ✅ (gnu y `x86_64-unknown-linux-musl`), `cargo clippy` ✅
  sin warnings.
- `cargo test` ✅ 3 tests: `makedev` (console 5:1, null 1:3, ptmx 5:2),
  parseo de `/proc/uptime`, decodificación de wait-status.
- `aegis-init --check` ✅ banner con uptime y kernel reales.
- `AEGIS_INIT_SHELL=/bin/true` → exit 0; `/bin/false` → exit 1;
  ruta inexistente → exit 127, todo con log de lanzamiento/salida.
- `SIGTERM` en modo dev → init lo atiende y sale (en PID 1 sería poweroff).
- No probado aquí (requiere VM/bare metal): montajes reales como PID 1,
  reap de huérfanos reparentados, `TIOCSCTTY` sobre serie, poweroff ACPI.
  Es lo primero a validar en el arranque QEMU del coordinador.

## Limitaciones conocidas / trabajo futuro

- Supervisa solo la shell: sin servicios, sin getty/login, sin red, sin
  fsck, sin `switch_root`, sin remontar rootfs ro en el apagado (el
  `sync` + TERM/KILL cubre el caso Alpine en RAM; si el rootfs es disco
  rw, añadir `mount("/", MS_REMOUNT|MS_RDONLY)` antes del `reboot()`).
- Polling de 100 ms en vez de `signalfd`/self-pipe: simple y portable
  entre glibc/musl sin depender del layout de `struct sigaction`.
- FFI asume `dev_t` de 64 bits y constantes de señal/mount de
  x86_64/aarch64 Linux (válido para el objetivo; riscv64 comparte
  constantes de señal genéricas salvo algunas — revisar si se porta).
