# 10 — QEMU y herramientas (AEGIS-OS)

Verificado el 2026-12-07 (MST) en Ubuntu 24.04.5 LTS (noble), amd64.
Instalación mínima con `apt-get install -y --no-install-recommends`
(`DEBIAN_FRONTEND=noninteractive`), sin compilar nada.
Log completo: `logs/10-qemu-apt.log` (40 paquetes nuevos, 25.6 MB de
descarga, 124 MB en disco).

## Instalado

| Paquete | Versión |
|---|---|
| qemu-system-x86 (+ qemu-system-common/data, seabios 1.16.3-2, ipxe-qemu) | 1:8.2.2+ds-0ubuntu1.20 (`QEMU emulator version 8.2.2`) |
| cpio | 2.15+dfsg-1ubuntu2.1 (GNU cpio 2.15) |
| xorriso | 1:1.5.6-1.1ubuntu3 (xorriso 1.5.6) |
| grub-efi-amd64-bin | 2.12-1ubuntu7.3 (módulos en `/usr/lib/grub/x86_64-efi/`) |
| grub-pc-bin | 2.12-1ubuntu7.3 (`/usr/lib/grub/i386-pc/boot.img`) |
| grub-common (dependencia) | 2.12-1ubuntu7.3 (`grub-mkrescue` 2.12) |
| syslinux-common | 3:6.04~git20190206.bf6db5b4+dfsg1-3ubuntu3 (`/usr/lib/syslinux/modules/bios/ldlinux.c32`) |
| isolinux | 3:6.04~git20190206.bf6db5b4+dfsg1-3ubuntu3 (`/usr/lib/ISOLINUX/isolinux.bin`) |
| musl-tools (+ musl, musl-dev) | 1.2.4-2 (`musl-gcc` = wrapper sobre gcc 13.3.0 del host) |

Todos los paquetes pedidos estaban disponibles en los repos noble;
ninguno quedó fuera.

No instalado (no se pidió): **OVMF** — no hay firmware UEFI para QEMU
(`/usr/share/OVMF*` no existe) ni `grubx64.efi` firmado. Los módulos
GRUB EFI sí están, así que se puede construir la imagen EFI, pero para
*arrancarla* en QEMU hará falta instalar `ovmf` en otro paso. El arranque
BIOS (SeaBIOS + GRUB i386-pc / isolinux) sí funciona ya.

## KVM / TCG

- `/dev/kvm`: **no existe** → KVM no accesible.
- `/proc/cpuinfo`: sin flags `vmx`/`svm` (VM sin virtualización anidada).
- El binario soporta ambos aceleradores (`qemu-system-x86_64 -accel help`
  → `tcg`, `kvm`), pero en esta máquina solo se puede usar **TCG**
  (emulación por software: arranque y ejecución lentos, tenerlo en cuenta
  en timeouts).
- Smoke test OK: QEMU con `accel=tcg`, 128 MB, `-nographic` arrancó
  SeaBIOS 1.16.3 (cortado con `timeout 5`, exit 124 esperado).

## RAM del host

Justa: 7.8 GiB totales, ~1.2 GiB disponibles tras la instalación
(otros subagentes en paralelo). Usar **256 MB** por VM (512 MB máximo),
1 vCPU, y siempre con `timeout` en automatización. No lanzar varias
instancias a la vez.

## Comando QEMU recomendado (nographic, serie)

ISO (BIOS, GRUB/isolinux) — interactivo, serie en la terminal:

```bash
timeout 60s qemu-system-x86_64 \
  -machine q35,accel=tcg \
  -cpu qemu64 \
  -m 256M -smp 1 \
  -cdrom artifacts/aegis-os.iso \
  -boot order=d \
  -nic none \
  -nographic -serial mon:stdio -monitor none \
  -no-reboot
```

- Salir: `Ctrl-A x`. `-nic none` evita el retardo de iPXE/netboot.
- `-no-reboot`: un triple fault termina QEMU en vez de reiniciar en bucle
  (bueno para CI). Para depurar el triple fault, añadir
  `-no-shutdown -d cpu_reset,int -D logs/qemu-debug.log`.
- Kernel directo (si es bzImage/Multiboot compatible con `-kernel`):

```bash
timeout 60s qemu-system-x86_64 \
  -machine q35,accel=tcg -cpu qemu64 -m 256M -smp 1 \
  -kernel artifacts/kernel.elf -initrd artifacts/initramfs.cpio.gz \
  -append "console=ttyS0,115200 earlyprintk=serial" \
  -nic none -nographic -serial mon:stdio -monitor none -no-reboot
```

- Captura de log serie a fichero (sin entrada interactiva): sustituir
  `-nographic -serial mon:stdio` por
  `-display none -serial file:logs/serial.log`.
- Si algún día hay `/dev/kvm`, cambiar `accel=tcg` por `accel=kvm` y
  `-cpu qemu64` por `-cpu host`; nada más cambia.
