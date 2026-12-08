# 15 — Rootfs mínima: Alpine + aegis-utils (Rust/musl) + BusyBox de respaldo

Estado: diseño + crate implementado y probado en host. Pendiente: build
musl y ensamblado real de la rootfs (el target `x86_64-unknown-linux-musl`
no está instalado en la máquina de desarrollo; no se instaló nada).

## Decisión

Base **Alpine Linux minirootfs** (musl + BusyBox + apk), no una rootfs
hecha a mano desde cero: da loader musl, `apk` para crecer por paquetes,
OpenRC y baselayout probados, por unos pocos MB. Encima:

- **Utilidades propias**: `aegis-utils`, binario multicall Rust sin
  dependencias, estático musl, en `/bin/aegis-utils` con symlinks por
  applet. Crate en `staging/crates/aegis-utils/` (ver su README).
- **BusyBox como respaldo**: todo lo que aegis-utils no cubre (`sh`,
  `cp`, `mv`, `rm`, `mkdir`, `init`, `getty`, `login`, `su`, …) lo
  sigue dando el BusyBox de Alpine. Sin colisiones: cada nombre en
  `/bin` apunta a un solo binario.

Regla de precedencia: si un applet existe en aegis-utils, su symlink
apunta ahí; el resto, a `busybox`. Migrar un applet = cambiar un
symlink, reversible en un paso.

## Layout

```
/                       root:root 0755
├── bin/                binarios esenciales + granja de symlinks
│   ├── aegis-utils     0755  multicall propio (estático musl)
│   ├── echo ls cat uname uptime ps mount umount df free hostname dmesg
│   │                   -> aegis-utils
│   ├── busybox         0755  respaldo Alpine
│   └── sh cp mv rm mkdir rmdir ln chmod chown kill sleep … -> busybox
├── sbin/               init -> ../bin/busybox, openrc, apk helpers,
│                       modprobe/… -> busybox
├── lib/
│   ├── ld-musl-x86_64.so.1   loader (symlink a libc.musl-x86_64.so.1)
│   ├── libc.musl-x86_64.so.1
│   └── modules/<kver>/       solo si la imagen lleva módulos
├── usr/
│   ├── bin/            herramientas no esenciales (apk va en /sbin)
│   ├── lib/            librerías de paquetes apk
│   └── share/          (mínimo: sin man/locale salvo que se pidan)
├── etc/
│   ├── passwd group    0644   root + usuarios de sistema de baselayout
│   ├── shadow          0600 root:root (o root:shadow)
│   ├── hostname        "aegis" (lo lee OpenRC; `hostname <n>` lo reescribe)
│   ├── hosts           127.0.0.1 localhost / ::1 localhost
│   ├── fstab           rootfs + tmpfs de /run /tmp (ver abajo)
│   ├── inittab         busybox init: sysinit OpenRC, getty en tty1/consola
│   ├── profile         PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
│   ├── os-release      NAME="AEGIS-OS", ID=aegis, ID_LIKE=alpine
│   ├── resolv.conf     lo escribe DHCP; placeholder vacío
│   ├── apk/repositories  repos Alpine fijados por versión (pin, no edge)
│   └── init.d/ conf.d/ runlevels/   OpenRC
├── dev/                devtmpfs (kernel) — nodos estáticos mínimos
│                       solo en la imagen initramfs: console, null, zero
├── proc/  sys/         puntos de montaje (proc, sysfs)
├── run/                tmpfs 0755; /run/lock, /var/run -> /run
├── tmp/                tmpfs 1777 (sticky)
├── var/
│   ├── log/            dmesg (snapshot de boot), messages
│   ├── cache/apk/      vacío en imagen (apk --no-cache)
│   └── lib/            estado de paquetes/servicios
├── root/               0700
└── home/               vacío hasta crear usuarios
```

Notas:

- Sin *usr-merge*: se respeta el layout clásico de Alpine (`/bin` y
  `/sbin` reales). Menos fricción con apk/OpenRC que forzar symlinks
  estilo Fedora.
- `aegis-utils` en `/bin`, no `/usr/bin`: debe existir antes de montar
  `/usr` (si algún día va en partición aparte) y dentro del initramfs.
- Nada de setuid propio. `mount`/`umount`/`dmesg -C`/`hostname <nombre>`
  son para root/init; si se quiere mount de usuario, el paquete
  `busybox-suid` de Alpine ya lo resuelve con su lista auditada.
- `/etc/shadow` 0600, `/root` 0700, `/tmp` 1777: lo único con permisos
  especiales; el resto 0755/0644 root:root.

## Paquetes base (apk)

Mínimo viable, todo lo demás se añade por demanda:

| Paquete | Para qué |
|---|---|
| `alpine-baselayout` | /etc base, passwd/group, estructura de directorios |
| `musl` | libc + loader (aegis-utils estático no lo necesita; el resto sí) |
| `busybox` (+ `busybox-suid` si se quiere su/mount de usuario) | respaldo + `sh`/`init` |
| `apk-tools` | gestión de paquetes en la imagen instalada |
| `openrc` | init de servicios (busybox init + OpenRC, estándar Alpine) |
| `ca-certificates` | solo si la imagen va a hablar HTTPS (apk con repos https lo agradece) |

Fuera por defecto: kernel (va fuera de la rootfs o en `/boot` según el
medio), firmware, man-pages, locales, `bash`, editores (`vi` de BusyBox
alcanza). `dmesg` propio lee el ring buffer vía `syslog(2)`; con
`kernel.dmesg_restrict=1` un usuario normal cae al snapshot
`/var/log/dmesg` que deja el servicio `dmesg` de OpenRC.

## Dos variantes de imagen

1. **Disco/VM (rootfs completa)**: ext4 (o squashfs + overlay tmpfs
   para modo live/inmutable). Lleva apk y OpenRC completos.
   `fstab` típico:
   ```
   /dev/vda2  /      ext4  rw,relatime        0 1
   proc       /proc  proc  nosuid,nodev,noexec 0 0
   sysfs      /sys   sysfs nosuid,nodev,noexec 0 0
   devtmpfs   /dev   devtmpfs nosuid           0 0
   tmpfs      /run   tmpfs nosuid,nodev,mode=755 0 0
   tmpfs      /tmp   tmpfs nosuid,nodev,mode=1777 0 0
   ```
2. **Initramfs (rescate/arranque)**: cpio+gzip con busybox +
   aegis-utils + nodos estáticos `console/null/zero`, sin apk ni
   OpenRC; `/init` es un script `sh` que monta proc/sys/dev, busca la
   rootfs real y hace `switch_root`. Aquí el binario estático musl
   brilla: cero dependencias de loader.

## Ensamblado (staging)

```
staging/
├── crates/aegis-utils/     fuente + Cargo.toml (profile size: z/lto/strip)
└── rootfs-overlay/         (a crear) etc/hostname, etc/os-release, …
                            se copia encima tras apk, pisa baselayout
```

```sh
# 1. Utilidades propias, estáticas musl
export PATH=$HOME/.cargo/bin:$PATH
cargo build --release --manifest-path staging/crates/aegis-utils/Cargo.toml \
    --target x86_64-unknown-linux-musl

# 2. Base Alpine en un directorio (sin chroot, sin tocar el host)
apk add --root "$ROOTFS" --initdb --no-cache \
    --repositories-file /dev/null \
    -X https://dl-cdn.alpinelinux.org/alpine/v3.22/main \
    alpine-baselayout musl busybox apk-tools openrc
#    (versión de Alpine a fijar al ensamblar; ejemplo ilustrativo)

# 3. Overlay propio + granja de symlinks
cp -a staging/rootfs-overlay/. "$ROOTFS/"
install -m 0755 target/x86_64-unknown-linux-musl/release/aegis-utils \
    "$ROOTFS/bin/aegis-utils"
for a in echo ls cat uname uptime ps mount umount df free hostname dmesg; do
  ln -sf aegis-utils "$ROOTFS/bin/$a"
done
```

Ojo: `apk add --root` desde un host no-Alpine necesita el binario `apk`
estático de Alpine (o hacerlo dentro de un contenedor Alpine). No se
hizo en esta tarea: sin instalar paquetes en el host.

## Tamaño (referencia, a medir al ensamblar)

| Pieza | Tamaño |
|---|---|
| `aegis-utils` (12 applets) | **410 960 B (~401 KiB)** medido: x86_64 glibc dinámico, `opt-level=z`, LTO, stripped. Estático musl: por medir, mismo orden esperado |
| BusyBox Alpine | ~0,8–1 MB (estimación típica, por medir) |
| Minirootfs Alpine desempaquetada | orden de 8–12 MB (estimación; el tarball ronda 3–4 MB) |

Conclusión: las utilidades propias cuestan ~0,4 MB y no obligan a
quitar BusyBox; la rootfs sigue siendo "Alpine mínima + identidad
propia", no un fork de userland.

## Verificación al ensamblar

- [ ] `file bin/aegis-utils` → estático, sin `PT_INTERP`.
- [ ] `chroot "$ROOTFS" /bin/sh -c 'ls -la /; uname -a; ps aux; df -h; free -h; uptime; hostname; mount'`
- [ ] Dispatch por symlink y por subcomando (`aegis-utils ls` ≡ `ls`).
- [ ] `ps aux | head` sin panic (SIGPIPE por defecto).
- [ ] Boot en VM: getty en consola, OpenRC sin servicios fallidos,
      `dmesg` como root y como usuario (fallback `/var/log/dmesg`).
- [ ] Permisos: `shadow` 0600, `/root` 0700, `/tmp` 1777, ningún
      setuid fuera de `busybox-suid` si se instala.

## Limitaciones conocidas de aegis-utils v0.1

- `ls` una columna siempre (sin layout en columnas ni colores).
- `ps aux` TTY aproximado (`ttyN` desde `tty_nr`, sin pts exacto) y
  RSS asume páginas de 4 KiB.
- `mount` sin fstab: sin argumentos lista; montar por nombre de
  fstab lo sigue haciendo BusyBox.
- Fechas de `ls -l` en UTC (sin tzdata).
- Syscalls con número definido para x86_64/aarch64/riscv64; otra
  arquitectura requiere añadir su tabla en `src/main.rs` (`mod nr`).
