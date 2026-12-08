# 01 — Kernel Alpine mínimo para AEGIS-OS

Investigación realizada el 2026-12-07 (America/Mazatlan) contra fuentes oficiales
de Alpine: `dl-cdn.alpinelinux.org`, `alpinelinux.org` y la wiki oficial.
No se descargó ningún kernel completo: solo índices, configs del kernel y
peticiones `HEAD` para verificar URLs y tamaños exactos.

## Recomendación concreta para el coordinador

**Doble entrada de arranque, un solo initramfs propio:**

1. **`linux-lts` como kernel principal de bare metal**, pero **sin incluir su
   árbol completo de módulos**: del `.apk` se extraen solo `vmlinuz-lts` y una
   lista blanca de módulos (con sus dependencias según `modules.dep`) para el
   initramfs/rootfs. El `vmlinuz-lts` solo pesa 1,84 MB más que el de virt;
   el resto de la diferencia son módulos que no se cargan si no se incluyen.
   Así el arranque queda prácticamente igual de rápido que con virt, pero con
   drivers para hardware real (Wi-Fi, GPU Intel/AMD, Ethernet Realtek/Intel
   igb/igc, MMC, etc.).
2. **`linux-virt` como kernel de desarrollo/QEMU y de hardware conocido y
   probado**: es el más pequeño y el de arranque más limpio en VM, pero
   **no sirve como único kernel bare-metal genérico**: no trae Wi-Fi
   (`CONFIG_WIRELESS` desactivado), ni `i915`/`amdgpu`/`nouveau`, ni
   `r8169`/`igb`/`igc`, ni MMC. En una laptop típica eso significa sin red
   inalámbrica, sin aceleración gráfica y posiblemente sin Ethernet.

Si el coordinador obliga a un solo kernel y el hardware objetivo es
desconocido: **`linux-lts` con módulos podados**. Si el objetivo es solo
QEMU/VM o una máquina concreta ya probada con virt: **`linux-virt`**.

En ambos casos:

- **No usar el initramfs ni el modloop de Alpine** en el producto final:
  construir un initramfs propio (cpio) con nuestro PID 1 en Rust estático
  musl como `/init`, la shell Rust y solo los módulos de la lista blanca.
  El initramfs de Alpine (9,6 MB virt / 27,1 MB lts) trae BusyBox y hooks de
  `mkinitfs` que no necesitamos; BusyBox queda solo como respaldo, fuera del
  camino de arranque principal.
- **No incluir firmware por defecto.** `linux-lts` depende de
  `linux-firmware-any`; si se usa el resolvedor `apk`, esa dependencia se
  satisface con `linux-firmware-none` (1.338 bytes, paquete vacío) y se añade
  solo el subpaquete de firmware concreto que pida el hardware
  (p. ej. `linux-firmware-intel` para iwlwifi, 138,8 MB el `.apk`: nunca
  meterlo entero sin podar). `linux-virt` ni siquiera declara dependencia de
  firmware.
- Fijar versión exacta + tamaño + checksum `C:` del índice en el script de
  build (abajo), y re-resolver desde `APKINDEX` cuando Alpine publique un
  kernel nuevo en la rama: el repo de la rama es móvil, el `.apk` viejo
  desaparece.

## Versión estable actual

- Rama estable actual: **Alpine v3.25**, release **3.25.0** (2026-12-03),
  según `latest-stable/releases/x86_64/latest-releases.yaml`.
- Arquitectura asumida: **x86_64** (bare metal típico + QEMU). Existe también
  aarch64 en la misma rama (3.25.0, con sabores rpi/uboot/virt); si el
  objetivo cambia, hay que repetir esta verificación para esa arch.
- Ojo a la diferencia release vs repo: los artefactos de release/netboot
  3.25.0 traen kernel **7.3.7-1**, mientras que el repo `v3.25/main` ya
  publica **7.3.8-r0** (índice modificado el 2026-12-07 23:26 GMT). Para
  AEGIS-OS conviene tomar el kernel del **repo** (más nuevo, con parches) y
  usar netboot/ISO solo como referencia o para verificar firmas de release.

## Comparación linux-virt vs linux-lts (x86_64, v3.25)

Datos del `APKINDEX` oficial de `v3.25/main/x86_64` (538.843 bytes) y de los
configs oficiales publicados en netboot (`config-7.3.7-1-{virt,lts}`):

| | linux-virt 7.3.8-r0 | linux-lts 7.3.8-r0 |
|---|---|---|
| Tamaño `.apk` | 44.058.770 B (42,0 MiB) | 141.750.184 B (135,2 MiB) |
| Tamaño instalado | 52.106.806 B (49,7 MiB) | 156.412.276 B (149,2 MiB) |
| Dependencias | `initramfs-generator` | `initramfs-generator`, `linux-firmware-any` |
| `vmlinuz` (netboot 7.3.7-1) | 13.505.024 B (12,9 MiB) | 15.345.152 B (14,6 MiB) |
| Config: `=y` / `=m` | 1.722 / 889 | 2.463 / 3.537 |
| modloop netboot | 22.401.024 B | 327.716.864 B |
| initramfs netboot | 9.616.927 B | 27.092.977 B |
| Checksum `C:` en índice | `Q1hZK/n76RLEUUszWqRNHFPoGwGBw=` | `Q1qBYK6MAt+6Fl0yEziGn/MLfL8g4=` |

Ambos son el mismo kernel base LTS (el origen `o:` de ambos paquetes es
`linux-lts`, mismo commit de aports), compilados con GCC 15.2.0 de Alpine,
compresión gzip (`CONFIG_KERNEL_GZIP=y`), `CONFIG_EFI_STUB=y` (arrancables
directamente como EFI stub, sin bootloader si se quiere), firma de módulos
activada (`CONFIG_MODULE_SIG=y`: no cargar módulos ajenos sin firmar) e
initramfs gzip/xz/zstd soportado. La wiki oficial lo resume así: lts =
«configurado para una selección generosa de hardware»; virt = «para invitados
VM, desactiva la mayoría del hardware en favor de un subconjunto virtualizado
común».

### Qué trae cada uno (config oficial 7.3.7-1)

Común y útil para AEGIS-OS (ambos): ACPI, PCI, EFI stub, consola VT +
framebuffer (`SYSFB_SIMPLEFB`, `FRAMEBUFFER_CONSOLE`), teclado PS/2
(`KEYBOARD_ATKBD=y`), serie 8250, tmpfs/devtmpfs integrados, `SATA_AHCI`
(integrado `=y` en virt, módulo en lts), y como **módulos** (`=m`, hay que
incluirlos en el initramfs si se necesitan antes de montar la raíz):
NVMe, `BLK_DEV_SD`, USB XHCI/EHCI + storage/UAS + HID, ext4, vfat, exfat,
btrfs/xfs/f2fs, squashfs, overlayfs, virtio-blk/net/scsi, e1000/e1000e,
vmxnet3, dm-crypt, loop.

Solo en **lts** (ausente o desactivado en virt): Wi-Fi completo
(cfg80211, iwlwifi, ath9k/10k/11k/12k, rtw88/89, mt7921, brcmfmac),
GPU real (i915, amdgpu, nouveau, xe), Ethernet bare-metal (r8169, igb, igc,
ixgbe, ice, mlx5, bnxt), MMC/SD, la mayoría de HID USB, sonido HDA completo
(493 opciones `SND_` frente a 26), media/cámaras, `FB_EFI`. Virt se queda con
GPU virtual (virtio-gpu, bochs, qxl, vmwgfx, simpledrm como módulo).

Implicación para el arranque rápido: casi todo lo de almacenamiento/red es
módulo en ambos, así que **el tiempo de arranque lo manda nuestro initramfs**
(qué módulos metemos y cargamos), no el sabor. Un initramfs mínimo con
PID 1 Rust + shell + ~10–30 módulos de lista blanca arranca igual con lts que
con virt; la ventaja real de virt es tamaño de imagen y menos superficie en
VM. Cargar módulos en paralelo desde el init y no esperar a hardware que no
existe (sin udev/mdev escaneando todo) es donde se gana el tiempo.

## URLs exactas verificadas (HEAD 200, 2026-12-07)

Repo (kernel 7.3.8-r0, lo que debe consumir el build):

- `https://dl-cdn.alpinelinux.org/alpine/v3.25/main/x86_64/APKINDEX.tar.gz`
  (538.843 B)
- `https://dl-cdn.alpinelinux.org/alpine/v3.25/main/x86_64/linux-virt-7.3.8-r0.apk`
  (44.058.770 B)
- `https://dl-cdn.alpinelinux.org/alpine/v3.25/main/x86_64/linux-lts-7.3.8-r0.apk`
  (141.750.184 B)
- `https://dl-cdn.alpinelinux.org/alpine/v3.25/main/x86_64/linux-firmware-none-20261124-r0.apk`
  (1.338 B, para satisfacer `linux-firmware-any` sin firmware)
- `https://dl-cdn.alpinelinux.org/alpine/v3.25/main/x86_64/alpine-keys-2.6-r0.apk`
  (12.200 B, claves públicas RSA de paquetes; verificado descargándolo)

Netboot de release 3.25.0 (kernel 7.3.7-1, referencia/descarga directa):

- `https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/x86_64/netboot/vmlinuz-virt`
  (13.505.024 B)
- `https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/x86_64/netboot/vmlinuz-lts`
  (15.345.152 B)
- `https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/x86_64/netboot/modloop-virt`
  (22.401.024 B) y `.../modloop-lts` (327.716.864 B)
- `https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/x86_64/netboot/initramfs-virt`
  (9.616.927 B) y `.../initramfs-lts` (27.092.977 B)
- `https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/x86_64/netboot/config-7.3.7-1-virt`
  (154.025 B) y `.../config-7.3.7-1-lts` (287.471 B) — útiles para auditar
  drivers sin descargar el kernel.

Release completa:

- `https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/x86_64/latest-releases.yaml`
  (3.320 B, con tamaño y sha256/sha512 de cada sabor)
- `https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/x86_64/alpine-virt-3.25.0-x86_64.iso`
  (71.303.168 B) + `.iso.sha256` + `.iso.sha512` + `.iso.asc`
- `https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/x86_64/alpine-standard-3.25.0-x86_64.iso`
  (396.361.728 B, sabor con kernel lts) + `.sha256`/`.sha512`/`.asc`
- `https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/x86_64/alpine-netboot-3.25.0-x86_64.tar.gz`
  (417.439.826 B: **no descargar** salvo necesidad; contiene ambos kernels,
  initramfs y modloops) + `.tar.gz.sha256`/`.sha512`/`.asc`

## Checksums y firmas disponibles

- **Artefactos de release (ISO/netboot tar.gz)**: `.sha256`, `.sha512` y
  firma GPG `.asc` junto a cada archivo, y los mismos hashes dentro de
  `latest-releases.yaml`. Ejemplos verificados:
  - `alpine-virt-3.25.0-x86_64.iso` sha256
    `185c413aa9120a3a44caa6a63f8591fd4780f20a551fd3f9a7c96851f3c83360`
  - `alpine-netboot-3.25.0-x86_64.tar.gz` sha256
    `9ca4996d1626e902db1a842fe987daef68ffb4b88d3aecefe723e8072e479481`
  - `alpine-standard-3.25.0-x86_64.iso` sha256
    `41e0182e9059c9732806a3ce648f9a39146ac30924d9bc87e187be87c052fa11`
  - Clave GPG oficial del firmante: `https://alpinelinux.org/keys/ncopa.asc`
    (3.092 B, verificada con HEAD 200). Verificación:
    `curl https://alpinelinux.org/keys/ncopa.asc | gpg --import` y
    `gpg --verify <archivo>.asc <archivo>`, más `sha256sum -c <archivo>.sha256`.
    Descargar hashes/firmas solo del sitio oficial, no de mirrors.
- **Archivos sueltos de netboot** (`vmlinuz-*`, `modloop-*`, `initramfs-*`):
  **no tienen** `.sha256`/`.asc` propios en el directorio. Si se descargan
  sueltos por HTTPS desde dl-cdn, la única garantía es TLS + comparar contra
  el contenido del tar.gz firmado o contra el `.apk` del repo. Para el build
  reproducible, preferir el `.apk`.
- **Paquetes `.apk` del repo**: no hay `.sha256` suelto; la cadena de
  confianza es la de apk: el `APKINDEX.tar.gz` lleva firma RSA
  (`.SIGN.RSA.alpine-devel@lists.alpinelinux.org-6165ee59.rsa.pub`, presente
  en el índice descargado), cada entrada del índice lleva el checksum `C:`
  del paquete (tabla de arriba), y cada `.apk` lleva su propio segmento de
  firma RSA sobre el segmento de control. Las claves públicas están en el
  paquete `alpine-keys` (en `/etc/apk/keys/` y `/usr/share/apk/keys/x86_64/`).
  Lo correcto es verificar con `apk verify`/`apk fetch` usando esas claves;
  extraer con `tar` a secas **no verifica nada** (probado con
  `alpine-keys-2.6-r0.apk`: GNU tar lista el contenido e ignora los
  checksums `APK-TOOLS.checksum.SHA1`).

## Cómo extraer vmlinuz y módulos

### Desde el `.apk` (vía recomendada)

Un `.apk` v2 son tres streams gzip concatenados (firma, control con
`.PKGINFO`, datos); GNU tar lo lee como un tar.gz normal. Tras verificar la
firma con apk (o, como mínimo, tamaño exacto + checksum `C:` del índice
firmado), la extracción selectiva es:

```sh
# Descargar (solo el sabor elegido; no ambos a la vez con RAM justa)
curl -fLO https://dl-cdn.alpinelinux.org/alpine/v3.25/main/x86_64/linux-lts-7.3.8-r0.apk
# o: linux-virt-7.3.8-r0.apk

# Inspeccionar rutas reales antes de asumir nombres (la versión del
# directorio de módulos no es idéntica a la del paquete: en netboot el
# kernel 7.3.7 se llama 7.3.7-1-{lts,virt})
tar -tzf linux-lts-7.3.8-r0.apk | grep -E '^boot/|^lib/modules/[^/]+/$'

# Extraer solo el kernel y los módulos (sin scripts ni metadatos)
mkdir -p staging/kernel-lts
tar -xzf linux-lts-7.3.8-r0.apk -C staging/kernel-lts \
    boot/vmlinuz-lts 'lib/modules/*'
# Resultado esperado: staging/kernel-lts/boot/vmlinuz-lts y
# staging/kernel-lts/lib/modules/<release>-lts/{kernel/...,modules.dep,...}
```

De ahí, el build copia al initramfs solo la lista blanca de `.ko*` más sus
dependencias (resolver con `modules.dep` del propio paquete, no a mano) y
regenera `modules.dep`/`modules.alias` del subconjunto o carga por ruta
explícita desde el init Rust. No copiar el árbol entero de lts
(149 MiB instalado) a la imagen.

Si el host de build tiene `apk-tools`, preferir `apk fetch` + `apk verify`
con las claves de `alpine-keys` antes de extraer; si no, el script debe al
menos fijar tamaño + `C:` y fallar si no coinciden.

### Desde netboot (atajo para pruebas)

```sh
curl -fLO https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/x86_64/netboot/vmlinuz-virt
curl -fLO https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/x86_64/netboot/vmlinuz-lts
```

Directo y sin extracción, pero es el kernel 7.3.7-1 de release (no el
7.3.8-r0 del repo) y sin checksum propio: válido para probar arranque en
QEMU hoy, no como fuente fijada del build. Los módulos de netboot van en el
`modloop-*` (imagen aparte que el initramfs de Alpine monta); para nuestro
initramfs propio es más limpio sacar los módulos del `.apk`.

### Desde la ISO virt (alternativa verificable con GPG)

La ISO `alpine-virt` (71,3 MB) contiene `boot/vmlinuz-virt`, su initramfs y
modloop, con sha256/sha512/GPG publicados. Es la vía con verificación de
release más simple si se quiere el sabor virt sin pasar por apk, a costa de
descargar 71 MB para un kernel de 13,5 MB.

## Notas para el arranque rápido

- Cmdline sugerida para probar: `console=tty0 console=ttyS0,115200 quiet
  loglevel=3` y nuestro `/init` en el initramfs; añadir `root=` solo si la
  raíz va en disco (entonces los módulos de almacenamiento/fs de la lista
  blanca deben ir en el initramfs sí o sí, porque ext4/NVMe/USB son `=m`).
- Si todo el sistema vive en el initramfs (RAM) y solo se necesita
  teclado/pantalla, en virt casi no hacen falta módulos (PS/2 y fbcon van
  integrados; USB HID y evdev son módulos: incluirlos si el teclado es USB).
- `CONFIG_MODULE_SIG=y`: solo módulos del propio paquete Alpine (firmados);
  nada de módulos compilados por nosotros sin firmar o el kernel los rechaza.
- Actualizaciones: al subir de kernel dentro de v3.25 hay que re-extraer
  vmlinuz **y** módulos del mismo `.apk` (van emparejados por release);
  nunca mezclar vmlinuz de una versión con módulos de otra.

## Fuentes

- Índice y paquetes: `https://dl-cdn.alpinelinux.org/alpine/v3.25/main/x86_64/`
  (`APKINDEX.tar.gz` parseado localmente).
- Release: `https://dl-cdn.alpinelinux.org/alpine/latest-stable/releases/x86_64/latest-releases.yaml`
  y directorio `.../v3.25/releases/x86_64/` (+ `netboot/`).
- Wiki oficial: página «Kernels» (lts vs virt) e «Installation»
  (verificación sha256 + GPG con `https://alpinelinux.org/keys/ncopa.asc`),
  y «Apk spec» (formato .apk v2: firma/control/datos, verificación en
  `/etc/apk/keys`).
