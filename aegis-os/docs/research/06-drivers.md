# 06 — Drivers bare metal: `linux-virt` vs `linux-lts` (Alpine)

> Alcance: AEGIS-OS, Alpine mínimo x86_64, init/shell propio en Rust (musl).
> Pregunta: ¿qué drivers trae cada kernel de Alpine para hardware real
> (NVMe, SATA/AHCI, USB xHCI, virtio, e1000/igb, framebuffer, teclado
> PS/2 y USB, serie 8250), qué módulos van en el initramfs según el
> escenario y qué kernel usar para ISO bare metal vs QEMU rápido?

## 0. La corrección importante: casi nada es "built-in"

En Alpine, **ambos kernels son modulares**: la inmensa mayoría de drivers
van como `=m` (ficheros `.ko.gz` en `/lib/modules/<versión>-{lts,virt}/`),
no como `=y` dentro de `vmlinuz`. Built-in queda el núcleo imprescindible
para arrancar hasta el initramfs: PCI/ACPI/EFI, devtmpfs, consola VGA y
serie 8250, framebuffer EFI/VESA/simpledrm básico, loop/squashfs según
configuración, etc.

Consecuencia directa para AEGIS-OS: **si el init Rust vive en el
initramfs y no cargamos módulos, no hay disco, ni red, ni USB, ni teclado
USB**, aunque el kernel "soporte" ese hardware. El soporte existe, pero
en forma de `.ko.gz` que alguien tiene que cargar. Ese alguien es
nuestro init (ver §5). La alternativa a largo plazo es recompilar el
kernel con la ruta de arranque en `=y`, pero eso es otra fase: hoy se
trabaja con los kernels de Alpine tal cual.

Definición oficial de Alpine (wiki *Kernels*):

- `linux-lts` — LTS "configured for a generous selection of hardware".
- `linux-virt` — mismo LTS "configured for VM guests (disables most
  hardware in favor of a commonly-virtualized subset of drivers)".

Ambos salen del mismo aport `main/linux-lts` (flavors `lts` y `virt`,
configs `lts.x86_64.config` / `virt.x86_64.config`), así que comparten
versión y parches; solo cambia la config. El tamaño lo dice todo
(x86_64, rama edge al consultar): `linux-virt` ≈ 42 MiB de paquete /
50 MiB instalado frente a `linux-lts` ≈ 135 MiB / 149 MiB. Es decir,
**lts trae ~3× más módulos**; virt no es un kernel distinto, es el mismo
con la mayoría del hardware físico desactivado.

## 1. Tabla por driver

Leyenda: `y` = built-in en `vmlinuz` · `m` = módulo `.ko.gz` en el
paquete (hay que meterlo en el initramfs y cargarlo) · `—` = no viene ·
`m?` = probablemente módulo, **verificar contra la config fijada**
(§6) antes de darlo por hecho.

| Hardware | Driver / CONFIG | `linux-virt` | `linux-lts` | Notas |
|---|---|---|---|---|
| NVMe | `nvme`, `nvme-core` (`BLK_DEV_NVME`) | **m** | m | Sorpresa: virt sí lo trae (nubes con NVMe). Sin firmware. |
| SATA/AHCI | `ahci`, `libahci`, `ata_piix`, `ata_generic` + `sd_mod` | **m** | m | virt lo conserva (discos SATA emulados / passthrough). Sin firmware. |
| USB host | `xhci-hcd`, `xhci-pci`, `ehci-*`, `ohci-*`, `uhci-hcd`, `usbcore` | **m** | m | xHCI incluido en virt. Excepción firmware: xHCI Renesas uPD72020x. |
| USB storage | `usb-storage`, `uas` | m | m | Imprescindible si la ISO/root va en pendrive USB. |
| virtio | `virtio_pci`, `virtio_blk`, `virtio_net`, `virtio_scsi`, `virtio_console`, `virtio_gpu`, `virtio_input`, `virtio_balloon`, `9pnet_virtio` | **m** (núcleo virtio `y/m`) | m | Es el centro de virt; en lts también está todo. |
| Ethernet Intel emulada/servidor | `e1000`, `e1000e`, `igb`, `igc`, `ixgbe`, `iavf` | m (`e1000/e1000e` confirmado; `igb` m?) | m | Sin firmware. `e1000e` = NIC por defecto de QEMU/VMware; `igb` = I210/I350 típicas de servidor/placa. |
| Ethernet consumo/otras | `r8169` (Realtek), `tg3`, `bnx2`, `mlx5`, `ena`, `gve`, `vmxnet3`, `hv_netvsc` | parcial: cloud/hipervisor sí (`ena`, `vmxnet3`, `hv_netvsc`, `mlx5`…); `r8169` m? no asumir | m (todo) | La Realtek de placa de escritorio es el hueco clásico de virt. `r8169` además puede pedir firmware `rtl_nic/*`. |
| Framebuffer / consola gráfica | consola VGA, `efifb`/VESA, `simpledrm` (+ `sysfb`) | y/m | y/m | Suficiente para texto en cualquier UEFI/BIOS sin firmware. `simpledrm` no usa firmware. |
| GPU real (KMS) | `i915`, `amdgpu`, `radeon`, `nouveau`, `ast`, `mgag200`, `bochs` | — (salvo `virtio_gpu`, `bochs`/simpledrm) | m | En bare metal con virt: solo framebuffer genérico, sin aceleración ni modos nativos. `i915`/`amdgpu` exigen firmware (`linux-firmware-i915`/`-amdgpu`) o pantalla negra. |
| Teclado PS/2 | `i8042`, `atkbd`, `libps2` | m? (verificar) | m | Ojo: si es `m` y no va en el initramfs, en QEMU i440fx/q35 y en placas con PS/2 no hay teclado hasta cargarlo. |
| Teclado/ratón USB | `usbhid`, `hid-generic`, `hid` + xHCI/EHCI | m | m | Cadena completa: `usbcore → xhci-pci → usbhid → hid-generic`. |
| Serie 8250 | `SERIAL_8250`, consola `ttyS0` | **y** (consola) | **y** (consola) | La vía de depuración fiable: `console=ttyS0,115200`. En bare metal real casi nunca hay puerto físico; en QEMU es oro. |
| Wi-Fi / Bluetooth | `iwlwifi`, `ath*`, `btusb`… | — | m + firmware | Fuera de alcance v1, pero es otra razón para no usar virt en portátil. |
| Sonido, MMC/SD, touchpad I2C, sensores/batería | ALSA, `mmc_block`, `i2c_hid`… | — / muy recortado | m | Idem: virt es para invitados, no para portátiles. |
| SCSI/RAID servidor | `megaraid_sas`, `mpt3sas`, `virtio_scsi`, `hv_storvsc` | parcial (virtio/Hyper-V/iSCSI sí) | m (todo) | Si el bare metal es un servidor con RAID hardware, hace falta lts + feature `scsi`/`raid`. |
| Filesystems de arranque | `ext4`, `squashfs`, `loop`, `isofs`, `vfat` | m (ext4 confirmado) | m | `vfat` para la ESP; `isofs`/`sr_mod` si se arranca de CD/DVD. |

Lectura honesta de la tabla: **`linux-virt` no es inútil en bare metal**
— trae como módulos NVMe, AHCI, xHCI, e1000/e1000e y framebuffer
genérico, así que una máquina de escritorio/servidor típica probablemente
arranca con él en modo texto. Pero es una apuesta: en cuanto la NIC es
Realtek, la GPU necesita KMS/firmware, hay Wi-Fi, RAID o cualquier
hardware "de persona", virt se queda sin driver y no hay módulo que
cargar porque ni siquiera viene en el paquete. `linux-lts` cubre todo
eso a cambio de ~100 MiB más de módulos que en el initramfs ni se notan
si se seleccionan bien (§3): el coste de lts se paga en el repo/ISO,
no en RAM, porque solo se cargan los módulos que casan con el hardware.

## 2. Qué significa esto para el init Rust

1. **Carga de módulos propia.** Sin OpenRC/mdev/udev, el init debe:
   montar `devtmpfs`/`sysfs`/`proc`, recorrer `/sys/bus/pci/devices/*/modalias`
   (y USB/ACPI) y resolver contra `modules.alias`, o cargar una lista
   explícita ordenada por dependencias (`modules.dep`). La lista
   explícita es más simple y determinista para v1; el coldplug por
   modalias es el paso siguiente para bare metal genérico.
2. **Módulos comprimidos.** Alpine entrega `.ko.gz`. `finit_module(2)`
   necesita el ELF descomprimido salvo que el kernel tenga
   descompresión de módulos activada: verificar en la config fijada y,
   si hace falta, descomprimir en el init (flate2/miniz) o al construir
   el initramfs. Decidirlo antes de escribir el cargador.
3. **Orden de arranque seguro:** consola serie+VGA primero (built-in),
   luego almacenamiento (NVMe/AHCI/USB/virtio-blk), luego HID
   (PS/2 y USB), luego red. Si algo falla, que falle con shell en
   `ttyS0`/`tty0`, no con pantalla negra.
4. **Firmware:** solo donde toca (§1). Meter `linux-firmware` entero
   (~cientos de MiB) en la ISO es inaceptable; subpaquetes selectivos
   (`-i915`, `-amdgpu`, `-rtl_nic`…) o ninguno en v1 si nos basta
   simpledrm + Ethernet Intel.

## 3. Módulos en el initramfs: bare metal vs QEMU

Alpine genera el initramfs con `mkinitfs` y "features"
(`/etc/mkinitfs/features.d/*.modules`, globs sobre `/lib/modules`).
El defecto de Alpine es:

```
features="ata base cdrom ext4 keymap kms mmc nvme raid scsi usb virtio"
```

Ese defecto está pensado para instalar en cualquier cosa. Para AEGIS-OS
conviene recortarlo por escenario. Aunque usemos init propio, las
features de mkinitfs sirven como lista de la compra de `.ko` a copiar
(o se usa mkinitfs con nuestro `/init`).

### 3.1 ISO bare metal (kernel `linux-lts`)

```
features="ata base cdrom ext4 keymap kms mmc nvme usb virtio"
# + feature propia "net" (ver abajo). raid/scsi solo si se quiere servidor.
```

- `ata` → `ahci`, `ata_piix`, `sd_mod`, `sr_mod` (SATA + CD).
- `nvme` → `nvme`, `nvme-core`.
- `usb` → `xhci/ehci/ohci/uhci`, `usb-storage`, `uas`, `usbhid`, `hid-generic`.
- `kms` → `simpledrm` + DRM real (`i915`, `amdgpu`…) — ojo, arrastra
  mucho; si v1 es solo texto, valorar feature propia con solo
  `simpledrm`/`efifb` y dejar KMS para después.
- `virtio` → gratis y útil: la misma ISO arranca en QEMU/Proxmox.
- `ext4` (+ el fs que use root), `base` (loop/squashfs si aplica),
  `keymap`, `mmc` (SD/eMMC), `cdrom`.
- **Red: no hay feature fina por defecto** (`network` mete todo
  `drivers/net/**`). Crear feature propia con la lista corta:
  `e1000 e1000e igb igc r8169 tg3 bnx2 virtio_net` + dependencias
  (`libphy`, `ptp`, `dca`… las resuelve `modules.dep`).
- PS/2: confirmar que `atkbd`/`i8042` entran (pueden no estar en
  ninguna feature por defecto); si no, añadirlos a la feature propia.
- Firmware selectivo según §2.4, o ninguno en v1.

### 3.2 QEMU rápido de desarrollo (kernel `linux-virt`)

```
features="base ext4 virtio"
# + "usb" solo si se prueba teclado/almacenamiento USB emulado
```

- Disco `virtio-blk` (`/dev/vda`) o `virtio-scsi`, red `virtio-net`,
  consola serie `-nographic` o `virtio-console`, gráfica
  `virtio-gpu`/std con simpledrm si hace falta pantalla.
- Initramfs de pocos MiB, arranque en ~1 s, iteración rápida del init.
- **Matriz de emulación bare metal** (con la ISO lts, no con virt):
  `-machine q35` + `-device nvme`, controlador `ahci`, `-device
  qemu-xhci` + `usb-storage`/`usb-kbd`, `-device e1000e`. Así se prueba
  la ruta real sin salir de QEMU.

### 3.3 Si root vive en el initramfs

Si v1 no hace `switch_root` (init+shell en RAM), los módulos de disco
solo hacen falta para montar datos/instalar, no para arrancar: el
initramfs puede ser aún más pequeño y cargar drivers bajo demanda.
Pero el teclado (PS/2/USB) y la consola sí son obligatorios desde el
primer segundo: que no dependan de montar nada.

## 4. Recomendación

| Escenario | Kernel | Initramfs | Por qué |
|---|---|---|---|
| **ISO bare metal** | **`linux-lts`** | §3.1 (ata+nvme+usb+kms/simpledrm+virtio+net corta) | Único que garantiza NIC/GPU/RAID/Wi-Fi reales. El sobrecoste es tamaño de ISO, no RAM ni velocidad. |
| **QEMU dev diario** | **`linux-virt`** | §3.2 (`base ext4 virtio`) | ~3× menos paquete, initramfs mínimo, arranque más rápido; todo virtio. |
| Prueba "casi bare metal" | la misma ISO lts | el de la ISO | Emular NVMe/AHCI/xHCI/e1000e en q35 valida la ruta real. |

Un solo init Rust para los tres: lo que cambia es la lista de módulos
que lleva el initramfs, no el código. No mantener dos ISOs "de verdad":
la de lts es el producto; virt es solo el atajo de desarrollo.

## 5. Verificación obligatoria antes de construir

Las configs cambian entre versiones de Alpine; la tabla §1 mezcla
confirmaciones del índice de paquetes (`.ko.gz` presentes en
`linux-virt`: `nvme`, `ahci`, `xhci-pci`, `e1000`, `e1000e`, `usbcore`,
`ehci/ohci`, `virtio_scsi`, `sd_mod`…) con el comportamiento documentado
de cada flavor. Antes de fijar la lista de módulos, con la versión de
Alpine elegida y los paquetes descargados (sin instalar nada en el host):

```sh
# ¿built-in (y), módulo (m) o ausente?
grep -E 'CONFIG_(BLK_DEV_NVME|SATA_AHCI|USB_XHCI_PCI|VIRTIO_(PCI|BLK|NET)|E1000|E1000E|IGB|R8169|DRM_SIMPLEDRM|DRM_I915|DRM_AMDGPU|KEYBOARD_ATKBD|SERIO_I8042|USB_HID|SERIAL_8250|EXT4_FS|SQUASHFS)=' \
  /boot/config-*-lts /boot/config-*-virt

# ¿qué .ko trae realmente cada paquete?
tar -tzf linux-virt-*.apk | grep -E '(nvme|ahci|xhci|igb|r8169|atkbd|usbhid).*\.ko'
tar -tzf linux-lts-*.apk  | wc -l   # orden de magnitud vs virt
```

Y la prueba que manda: arrancar la ISO lts en QEMU q35 emulando
NVMe+AHCI+xHCI+e1000e y, cuando haya máquina, en hardware real con
`console=tty0 console=ttyS0,115200` y guardar el `dmesg` completo.
Hasta entonces, todo `m?` de la tabla es hipótesis, no hecho.

## Fuentes

- Alpine wiki, *Kernels*: definición de `linux-lts` (hardware generoso)
  vs `linux-virt` (invitados VM, subset virtualizado); firmware como
  paquetes aparte. <https://wiki.alpinelinux.org/wiki/Kernels>
- Índice de paquetes Alpine (`pkgs.alpinelinux.org`): tamaños x86_64
  edge — `linux-virt` 42,2 MiB / 49,9 MiB instalado,
  `linux-lts` 135,2 MiB / 149,1 MiB — y contenidos `.ko.gz` de
  `linux-virt` (nvme, ahci, xhci, e1000/e1000e, usb, virtio_scsi…).
- `mkinitfs`: features por defecto
  `ata base cdrom ext4 keymap kms mmc nvme raid scsi usb virtio`
  y ficheros `features.d/*.modules` (logs de build de Alpine).
