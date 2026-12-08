# AEGIS-OS

Sistema mínimo bare metal construido sobre el **kernel oficial de Alpine
Linux** (linux-virt), con todo el userland propio escrito en **Rust**
estático musl y **Assembly** tuneado en las rutas calientes. Arranca
directo a una shell propia, sin OpenRC, sin login, sin servicios.

- `/init` = `aegis-init` (Rust, PID 1): monta proc/sys/devtmpfs/run/tmp,
  hostname, banner con uptime, lanza la shell y la relanza si sale.
- `/bin/aegis-shell` (Rust): prompt `aegis# ` por syscall `write` cruda en
  Assembly (x86-64 `syscall`, AArch64 `svc #0`). Builtins: help, echo,
  pwd, cd, ls, cat, uname, uptime, clear, env, export, true, false,
  history, exit, poweroff, reboot. Externos por fork/exec en `$PATH`.
- `/bin/aegis-utils` (Rust, multicall): echo, ls, cat, uname, uptime, ps,
  mount, umount, df, free, hostname, dmesg (symlinks en `/bin`).
- `/bin/busybox` = busybox-static oficial de Alpine, **solo rescate**,
  fuera de la ruta de arranque. `/bin/sh` apunta a BusyBox.
- Sin red ni servicios por defecto. Consola local = root sin login:
  es un sistema de consola física, no lo expongas a red tal cual.

## Artefactos (medidos 2026-12-07)

| Artefacto | x86-64 | aarch64 |
|---|---:|---:|
| kernel `vmlinuz-virt` (Alpine 3.25) | 13,505,024 B (7.3.7-1) | 11,076,096 B (7.3.8-r0) |
| `initramfs.cpio.gz` (rootfs completo) | 1,423,949 B | 1,411,982 B |
| ISO híbrida BIOS+UEFI | 26,806,272 B | — |
| `aegis-init` Rust musl | 500,400 B | 439,616 B |
| `aegis-shell` Rust musl | 520,952 B | 461,704 B |
| `aegis-utils` Rust musl | 504,560 B | 446,280 B |

Rutas: `artifacts/x86_64/` y `artifacts/aarch64/`.

## Arrancar en QEMU

```sh
# x86-64, directo a shell serie (lo más rápido)
qemu-system-x86_64 -machine q35,accel=tcg -m 256M -smp 1 -nic none \
  -kernel artifacts/x86_64/vmlinuz-virt \
  -initrd artifacts/x86_64/initramfs.cpio.gz \
  -append 'console=ttyS0,115200 panic=-1 rdinit=/init quiet loglevel=3' \
  -display none -monitor none -serial stdio -no-reboot

# aarch64 (virt)
qemu-system-aarch64 -machine virt -cpu cortex-a57 -accel tcg -m 512M -smp 1 \
  -kernel artifacts/aarch64/vmlinuz-virt \
  -initrd artifacts/aarch64/initramfs.cpio.gz \
  -append 'console=ttyAMA0 panic=-1 rdinit=/init quiet loglevel=3' \
  -display none -monitor none -serial stdio -no-reboot

# ISO x86-64 BIOS o UEFI (GRUB, timeout 3 s)
qemu-system-x86_64 -machine q35,accel=tcg -m 256M \
  -cdrom artifacts/x86_64/aegis-os.iso -boot order=d -nic none \
  -display none -monitor none -serial stdio -no-reboot
```

## Bare metal

La ISO es híbrida (BIOS El Torito + UEFI + isohybrid para USB). Para USB:
verifica el dispositivo con `lsblk` y recién entonces
`sudo dd if=artifacts/x86_64/aegis-os.iso of=/dev/sdX bs=4M conv=fsync`
(esto borra el USB). Secure Boot no está firmado en v0.1: desactívalo o
firma la imagen. El kernel es `linux-virt`: en hardware real puede faltar
Wi-Fi/GPU/NIC de consumo (ver `docs/research/06-drivers.md`); para eso
está `linux-lts` podado. **No se probó en hardware x86 real**, solo QEMU
BIOS+UEFI y la Arduino Uno Q (aarch64) en modo no destructivo.

## Tiempo de arranque medido (QEMU TCG, sin KVM en esta VM)

Método: `scripts/measure-boot.py`, wall-clock host desde spawn de QEMU
hasta ver el prompt `aegis#`, 1 warmup + 5 corridas (x86) / 3 (arm).

- x86-64 directo: **mediana 4.022 s** (min 3.890, max 4.040);
  uptime guest al prompt: mediana 2.130 s.
- aarch64 directo: **mediana 2.056 s** (min 2.030, max 2.121);
  uptime guest: mediana 1.450 s.
- ISO x86-64: prompt en ~12.2 s (BIOS) y ~11.0 s (UEFI), incluye
  firmware + GRUB (timeout 3 s) en TCG.

Esto es emulación TCG sin KVM en una VM compartida: en hardware real o
con KVM el kernel arranca mucho más rápido. No es comparable a los
nanosegundos de la MicroVM de bytecode AEGIS-V.

## Construir

Fuentes en `staging/crates/{aegis-init,aegis-shell,aegis-utils}` (Rust sin
dependencias). Resumen reproducible en `docs/pruebas.md` y
`docs/research/16-build.md`; empaquetado con
`scripts/make-initramfs.py`, ISO con `scripts/make-iso.sh`, medición con
`scripts/measure-boot.py`, tests con `scripts/test-shell.py`.
Kernel y BusyBox: descargas oficiales de `dl-cdn.alpinelinux.org`
(Alpine v3.25; la ISO virt x86-64 se verificó con su `.sha256` oficial).

## Assembly

Ver `docs/assembly.md`: qué quedó en Assembly, por qué y cuánto aportó
(con números, incluido dónde no ganó frente a Rust optimizado).
