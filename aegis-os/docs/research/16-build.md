# 16 — Build reproducible de AEGIS-OS

Borrador implementado en `scripts/build.sh` (POSIX sh, `set -eu`). No se ejecutó
el build completo (descarga de ISO + compilación musl) por alcance de la tarea.
Sí se validó sintaxis, `--check` y el empaquetador de initramfs (§7).

## 1. Flujo

```
dl-cdn.alpinelinux.org (oficial)
 ├─ alpine-minirootfs-3.24.4-x86_64.tar.gz ──► staging/rootfs/ (BusyBox+musl+apk)
 └─ alpine-virt-3.24.4-x86_64.iso ───────────► boot/vmlinuz-virt (+modloop, isolinux)
crates Rust (workspace raíz o crates/*/) ──cargo musl──► /init, /bin/aegis-*
rootfs-overlay/ (opcional) ─────────────────► se aplica sobre la base
staging/rootfs/ ──cpio newc reproducible──► artifacts/*-initramfs.cpio.gz
kernel + initramfs ──grub-mkrescue|xorriso──► artifacts/*.iso (si hay herramientas)
artifacts/MANIFEST.txt + SHA256SUMS (nombre, bytes, sha256)
```

Uso: `scripts/build.sh` (build), `scripts/build.sh --check` (preflight sin
descargar ni compilar), `--help`. Todas las opciones son variables al inicio
del script, sobreescribibles por entorno.

## 2. Alpine fijado (pin) y verificación

Versión fijada: **Alpine 3.24.4** (`v3.24`, x86_64), verificada en el CDN
oficial el 2026-12-07. SHA256 tomados de los `.sha256` oficiales y fijados en
el script; al descargar, el script cruza el pin contra el `.sha256` publicado
y aborta si difieren, y verifica el archivo descargado contra el pin.

| Archivo | Bytes | SHA256 (pin) | Para qué |
|---|---:|---|---|
| `alpine-minirootfs-3.24.4-x86_64.tar.gz` | 3,704,088 | `cdaa38cb…923012` | rootfs base: BusyBox respaldo, musl, apk |
| `alpine-virt-3.24.4-x86_64.iso` | 70,254,592 | `157d353f…8b4f` | kernel `vmlinuz-virt` (listado netboot: 6.18.60-0-virt) |
| `alpine-netboot-3.24.4-x86_64.tar.gz` | 393,280,297 | `1502e776…51a8` | fuente alternativa de kernel, solo necesita `tar` |

Decisiones:

- **`virt` y no `standard`** (370 MB): AEGIS-OS arranca primero en QEMU/VM; el
  kernel virt es el adecuado y la descarga es 5× menor. Para hardware real:
  `KERNEL_FLAVOR=lts` (ojo: cambia el archivo ISO y hay que actualizar su pin).
- **Kernel desde la ISO** (`KERNEL_SOURCE=iso`, defecto) extrayendo
  `boot/vmlinuz-virt` con `xorriso` > `bsdtar` > `7z`, sin montar ni root.
  Si no hay extractor, `KERNEL_SOURCE=netboot` saca el mismo kernel del
  tarball oficial con solo `tar`, a cambio de descargar 393 MB (trae también
  lts y ambos modloops).
- **Minirootfs como base** en vez de construir BusyBox/musl a mano: es el
  rootfs oficial mínimo, ya trae los symlinks de applets de BusyBox
  (`/bin/sh`, etc.) que quedan como respaldo aunque el init/shell sean Rust.
- Pendiente antes de congelar versión: hay referencias a Alpine 3.25
  (2026-12-03) no verificadas en el CDN oficial; el pin actual es el último
  confirmado directamente contra `dl-cdn.alpinelinux.org`.
- Limitación: pin + `.sha256` vienen del mismo origen. Endurecer después con
  verificación GPG de los `.asc` oficiales contra la clave de Alpine fijada
  en el repo.

## 3. Contrato con los crates Rust

- Target `x86_64-unknown-linux-musl` (estático por defecto), `--release`,
  `--locked` si existe `Cargo.lock` (si no, avisa: sin lockfile versionado no
  hay reproducibilidad completa). `CARGO_INCREMENTAL=0` y
  `--remap-path-prefix` para que la ruta del checkout no entre en los binarios.
- Descubrimiento: workspace en la raíz (`Cargo.toml` con `[workspace]`) o
  crates sueltos en `crates/*/Cargo.toml` (respaldo: `staging/crates/*/`,
  donde hoy viven `aegis-init`, `aegis-shell` y `aegis-utils`), con
  `target/` compartido.
- Instalación: todo ejecutable en `target/<triple>/release/` va a `/bin/`,
  excepto `aegis-init` (o `init`), que va a `/init` (+ symlink
  `/bin/aegis-init`). `/bin/sh` sigue siendo BusyBox; el shell Rust queda como
  `/bin/aegis-shell` para no pisar el respaldo.
- **Respaldo BusyBox**: si falta el init Rust (o `SKIP_RUST=1`),
  `ALLOW_BUSYBOX_INIT=1` (defecto) pone `/init -> bin/busybox` y genera un
  `/etc/inittab` mínimo (proc/sys/devtmpfs + shell respawn) para poder probar
  arranque. Con `ALLOW_BUSYBOX_INIT=0` el build falla, útil en CI.
- Recomendado: fijar también la versión de rustc con `rust-toolchain.toml`
  en la raíz cuando existan los crates; el script hoy solo la reporta en
  `--check`.

## 4. Rootfs e initramfs

- El rootfs se **reconstruye desde cero** en cada corrida desde el minirootfs
  cacheado y verificado: base → `os-release`/`hostname` generados →
  `rootfs-overlay/` (si existe, gana) → binarios Rust (ganan). Sin residuos
  de corridas anteriores; borrados solo dentro de `staging/` (guardia en
  `safe_rm_rf`).
- Initramfs `newc` generado con **python3 stdlib** (sin depender de `cpio`
  ni de root): entradas ordenadas, uid/gid 0, `mtime=SOURCE_DATE_EPOCH`
  (fijado a la fecha de la release de Alpine), inodos secuenciales, gzip con
  `mtime` fijo y sin nombre. Los nodos `/dev/console|null|zero|tty|random|
  urandom` se codifican en el cpio sin `mknod`, para que el kernel tenga
  consola antes de montar devtmpfs.
- Módulos del kernel: por defecto **no** se incluyen (el kernel virt trae lo
  esencial de VM integrado). `INCLUDE_MODLOOP=1` mete
  `/lib/modules/modloop.squashfs` en el rootfs; el init Rust tendría que
  montarlo (requiere loop+squashfs disponibles) o extraer de ahí los `.ko`.
  Es la principal incógnita de arranque a resolver con el init.

## 5. Salidas e ISO

En `artifacts/` (se borran las de la misma versión antes de generar, para que
una corrida sin ISO no deje una ISO vieja):

- `aegis-os-<ver>-vmlinuz-virt`, `aegis-os-<ver>-initramfs.cpio.gz`
- `aegis-os-<ver>-rootfs.tar.gz` (tar GNU `--sort=name --owner=0 --mtime=@…`,
  `gzip -n`; se omite con aviso si el tar no es GNU)
- `aegis-os-<ver>-x86_64.iso` solo si hay `grub-mkrescue` (BIOS+UEFI) o
  `xorriso` + `isolinux.bin` extraído de la ISO de Alpine (solo BIOS, con
  `isolinux.cfg` generado). Sin herramientas: aviso y se sigue; kernel +
  initramfs bastan para QEMU:
  `qemu-system-x86_64 -kernel … -initrd … -append 'console=ttyS0' -nographic`
- `MANIFEST.txt` y `SHA256SUMS` con tamaño en bytes y SHA256 de cada salida.

Idempotencia: descargas cacheadas en `staging/downloads/` reutilizadas si el
pin coincide (segunda corrida sin red), rootfs e ISO staging reconstruidos,
salidas regeneradas y manifiesto recalculado.

## 6. Requisitos del host y estado de esta máquina

Requeridos: `tar`, `gzip`, `sha256sum`, `python3`, `curl` o `wget`, y para
los crates `cargo` + target musl (`rustup target add x86_64-unknown-linux-musl`).
Opcionales: `xorriso`/`bsdtar`/`7z` (extraer kernel de la ISO; sin ellos,
`KERNEL_SOURCE=netboot`), `grub-mkrescue` (ISO UEFI), `strip`.

Observado aquí el 2026-12-07 (`--check`): presentes tar/gzip/sha256sum/
python3/curl/strip, Rust en `~/.cargo/bin` (el script lo añade al PATH:
rustc/cargo 1.100.1, target `x86_64-unknown-linux-musl` instalado) y también
xorriso 1.5.6, grub-mkrescue, cpio y qemu-system-x86_64 (aparecieron durante
la tarea, instalados por otro agente; bsdtar/7z siguen ausentes pero no hacen
falta). Es decir: el camino por defecto `KERNEL_SOURCE=iso` con ISO de salida
ya es viable en esta máquina, pendiente solo de ejecutar el build completo y
probar arranque en QEMU.

## 7. Validación realizada

- `sh -n scripts/build.sh` OK; `--check` corre y reporta lo de §6 sin
  descargar ni compilar; `--help` documenta uso.
- Empaquetador probado con un rootfs de juguete en `/tmp` (init, busybox,
  symlink `sh`, hostname): dos empaquetados byte a byte idénticos
  (mismo SHA256), y un parser independiente confirmó magic `070701`,
  uid 0, mtime fijado, `dev/console` 5:1 y trailer `TRAILER!!!`.
- Checksums de §2 obtenidos de los `.sha256` oficiales (solo se bajaron esos
  archivos pequeños y cabeceras HEAD; ninguna ISO/tarball).
- No probado: descarga completa, compilación musl de los crates,
  extracción real de la ISO, generación de ISO y arranque en QEMU.
