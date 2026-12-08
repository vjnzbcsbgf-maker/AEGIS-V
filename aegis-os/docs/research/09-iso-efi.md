# 09 — Imagen booteable: ISO híbrida EFI/BIOS mínima

> Rol 9/20. Alcance: cómo empaquetar `vmlinuz` (Alpine mínimo, bare metal) +
> `initramfs` (init en Rust como PID 1, rootfs dentro) en una imagen que
> arranque en hardware real y en VM. No se instaló nada (`apt` lo hace otro
> rol) ni se generó ISO real: en esta máquina (Ubuntu 24.04 x86_64) hoy
> faltan `xorriso`, `grub-mkrescue`, `syslinux`, `mtools` y `ukify`; solo
> está `objcopy`. El script queda probado en `--dry-run`.

## Recomendación

**GRUB2 vía `grub-mkrescue` como vía principal** (una sola orden produce
BIOS + UEFI + USB híbrido), y **UKI como artefacto secundario** para
arranque EFI directo / Secure Boot futuro. Limine es la alternativa
atractiva si el tamaño importa; syslinux y systemd-boot no resuelven solos
el híbrido BIOS+EFI.

Clave del diseño: como todo el sistema vive en el initramfs, **no hace
falta squashfs ni rootfs en la ISO**. El bootloader carga kernel+initramfs
a RAM y el kernel no necesita driver de CD/USB para llegar al PID 1 (sí lo
necesitará después si quiere montar el medio o disco: módulos en el
initramfs o built-in, eso es de otro rol). La ISO es, en esencia, un
contenedor de arranque de dos archivos.

## Comparativa de bootloaders

| | BIOS | UEFI | ISO híbrida | Overhead aprox. | Estado / notas |
|---|---|---|---|---|---|
| **GRUB2** (`grub-mkrescue`) | ✅ El Torito `i386-pc` | ✅ El Torito EFI + ESP | ✅ MBR+GPT isohybrid, `dd` a USB | ~10–20 MB (módulos de ambas plataformas) | Maduro, es lo que usan Debian/Ubuntu live. Config `grub.cfg` única para ambos modos. Secure Boot solo vía shim firmado (ver abajo). |
| **syslinux/isolinux** | ✅ `isolinux.bin` | ⚠️ `syslinux.efi` aparte, config duplicada | ⚠️ `isohybrid` manual post-xorriso | ~1–2 MB | Upstream parado desde 6.04 (2019). Funciona, pero dos configs (`isolinux.cfg`/`syslinux.cfg`) y más piezas manuales. Solo si se busca lo mínimo en BIOS. |
| **systemd-boot** | ❌ | ✅ | ❌ no genera ISO | ~100 KB | Excelente en disco instalado/ESP y con UKI, pero no cubre BIOS ni El Torito. No sirve como único bootloader de la ISO. |
| **Limine** | ✅ | ✅ | ✅ documentado (xorriso + `limine bios-install`) | <1 MB | Moderno, activo, config `limine.conf` simple, protocolo propio además de Linux. Pega: no asumir paquete en apt de Ubuntu 24.04 (verificar `apt-cache policy limine`); si no está, habría que vendorizar el binario oficial con checksum fijado. |
| **UKI / EFI stub** (sin bootloader) | ❌ | ✅ un único `.efi` | ❌ (es un archivo para un ESP FAT) | stub ~100 KB sobre kernel+initramfs | Ver sección UKI. Ideal como segundo artefacto, no como ISO. |

## Estructura de la ISO (vía GRUB)

Lo que ponemos nosotros en el staging; el resto lo genera `grub-mkrescue`:

```
staging/
└── boot/
    ├── vmlinuz            # kernel Alpine (linux-lts, no -virt: bare metal)
    ├── initramfs.img      # init Rust + rootfs; compresión por magic
    └── grub/
        └── grub.cfg       # generado por el script (3 entradas)
```

Lo que `grub-mkrescue` añade en la ISO resultante:

- **El Torito BIOS**: imagen `boot/grub/i386-pc/eltorito.img` (arranque CD/USB legacy).
- **El Torito EFI**: `efi.img`, un FAT con `EFI/BOOT/BOOTX64.EFI` (GRUB x86_64-efi).
- **Híbrido**: MBR isohybrid + tabla GPT con la partición ESP apuntando a
  `efi.img`, de modo que la misma imagen vale para CD, `dd` a USB y VM.
- Módulos GRUB de ambas plataformas bajo `boot/grub/{i386-pc,x86_64-efi}/`.

`grub.cfg` generado: timeout 3 s, `search --label AEGIS_OS` (en EFI el
root inicial puede ser el ESP, no el volumen ISO), y entradas normal
(`console=tty0 console=ttyS0,115200n8`), debug serial
(`earlyprintk=serial…`) y `nomodeset`. Cmdline configurable con
`--cmdline`; sin parámetros de root (`root=` no aplica: el root es el
initramfs).

## Paquetes apt necesarios (los instala otro rol)

Host de referencia: Ubuntu 24.04 (nombres Debian equivalentes).

```bash
# Vía principal GRUB (imprescindibles)
sudo apt install xorriso grub-common grub-pc-bin grub-efi-amd64-bin mtools
#   xorriso            motor ISO9660/El Torito que usa grub-mkrescue
#   grub-common        grub-mkrescue / grub-mkstandalone
#   grub-pc-bin        plataforma i386-pc  -> arranque BIOS
#   grub-efi-amd64-bin plataforma x86_64-efi -> arranque UEFI (sin firmar)
#   mtools             grub-mkrescue lo usa para crear el ESP FAT (efi.img)

# Solo si se exploran las alternativas
sudo apt install isolinux syslinux-common syslinux-efi   # vía syslinux
sudo apt install systemd-boot-efi systemd-ukify          # UKI (stub + ukify)
sudo apt install sbsigntool shim-signed grub-efi-amd64-signed  # Secure Boot
sudo apt install qemu-system-x86 ovmf                    # pruebas BIOS/UEFI
```

Aviso importante: si falta `grub-pc-bin` **o** `grub-efi-amd64-bin`,
`grub-mkrescue` no falla: genera en silencio una ISO de un solo modo. Por
eso `make-iso.sh` hace preflight de `/usr/lib/grub/i386-pc` y
`/usr/lib/grub/x86_64-efi` y aborta (salvo `ALLOW_SINGLE=1` explícito).

## Script: `scripts/make-iso.sh`

Borrador funcional, sin instalar nada ni tocar red:

```bash
scripts/make-iso.sh                       # artifacts/vmlinuz + artifacts/initramfs.cpio.gz
                                          #   -> artifacts/aegis-os.iso (+ sha256)
scripts/make-iso.sh --kernel RUTA --initramfs RUTA --out RUTA \
                    --cmdline "..." --label AEGIS_OS
scripts/make-iso.sh --uki artifacts/BOOTX64.EFI        # ISO + UKI
scripts/make-iso.sh --uki-only                         # solo UKI
scripts/make-iso.sh --dry-run                          # staging + grub.cfg + comando, sin generar
```

Internamente: valida entradas, genera el staging y `grub.cfg`, comprueba
herramientas/plataformas y ejecuta
`grub-mkrescue -o <out> <staging> -- -volid <LABEL>` (lo tras `--` va a
xorriso). Probado: `bash -n` OK, `--dry-run` con archivos dummy genera
staging/cfg correctos, y sin paquetes aborta listando el `apt install`
exacto. **No probado aún**: la generación real y el arranque (faltan los
paquetes y un kernel/initramfs reales).

## Alternativa UKI / EFI stub

Un UKI (Unified Kernel Image) empaqueta kernel + initramfs + cmdline +
os-release como secciones PE (`.linux`, `.initrd`, `.cmdline`, `.osrel`)
dentro del stub EFI de systemd. Resultado: un único `BOOTX64.EFI` que el
firmware UEFI arranca directo desde un ESP FAT32 (USB, disco, entrada
NVRAM), sin bootloader ni config. El script lo genera con `objcopy`
(VMAs según la convención del stub: `.osrel=0x20000`, `.cmdline=0x30000`,
`.linux=0x2000000`, `.initrd=0x3000000`) o, si se instala, con
`systemd-ukify`, que es la vía mantenida.

Condiciones y límites:

- El kernel debe llevar **`CONFIG_EFI_STUB=y`** (habitual en el
  `linux-lts` x86_64 de Alpine; verificar en su `/boot/config-*` antes de
  darlo por hecho). Sin EFI stub, el UKI no arranca.
- **Solo UEFI**: no cubre BIOS ni CD El Torito. Complementa a la ISO, no
  la sustituye.
- La cmdline queda **embebida e inmutable** (ventaja para integridad con
  Secure Boot, desventaja para depurar: cada cambio = regenerar).
- Es la pieza firmable: `sbsign` con clave propia enrolada vía MOK, o
  shim. Sin firmar, con Secure Boot activo el firmware lo rechaza — igual
  que el `BOOTX64.EFI` sin firmar de `grub-mkrescue`.

## Secure Boot (fuera de v1, dejar constancia)

La ISO v1 arranca con Secure Boot **desactivado**. Activarlo exige una de:
(a) shim firmado por Microsoft (`shim-signed`) + GRUB firmado
(`grub-efi-amd64-signed`) en el ESP, sustituyendo el GRUB de
`grub-mkrescue` — más trabajo de empaquetado manual; o (b) UKI firmado
con clave propia y enrolada en cada máquina (MOK). Ninguna bloquea el
arranque en VM ni en hardware con SB desactivado.

## Verificación pendiente (cuando estén paquetes + artefactos)

```bash
# BIOS y UEFI en QEMU (serial por stdio para ver el init Rust)
qemu-system-x86_64 -m 512 -cdrom artifacts/aegis-os.iso -serial stdio
qemu-system-x86_64 -m 512 -bios /usr/share/OVMF/OVMF_CODE_4M.fd \
                   -cdrom artifacts/aegis-os.iso -serial stdio
# Inspeccionar la estructura híbrida
xorriso -indev artifacts/aegis-os.iso -report_el_torito plain -report_system_area plain
# USB real (verificar /dev/sdX dos veces)
sudo dd if=artifacts/aegis-os.iso of=/dev/sdX bs=4M status=progress conv=fsync
```

Criterio de éxito: menú GRUB en ambos modos → kernel Alpine → PID 1 Rust
en consola/serial, sin necesitar el medio tras cargar el initramfs.

## Viabilidad

**Alta.** Es el camino estándar de las distros live, reducido a lo mínimo
porque el rootfs va en el initramfs (sin squashfs, sin instalador, sin
persistencia). Riesgos reales, en orden: (1) que el kernel Alpine elegido
no traiga EFI stub o drivers built-in suficientes para la consola — se
comprueba en su config; (2) tamaño: kernel+initramfs van enteros a RAM,
así que el initramfs marca el mínimo de memoria; (3) Secure Boot en
hardware moderno, asumido desactivado en v1; (4) GRUB añade ~10–20 MB —
si eso molesta, migrar a Limine es un cambio acotado (mismo staging,
`limine.conf` + args xorriso propios), a decidir cuando haya ISO real que
medir. Nada de esto requiere escribir un bootloader propio.
