# 01 — Kernel config: Linux adaptado a AEGIS (Alpine, sin KVM)

Rol 1/15. No se compiló ningún kernel. Fuentes locales: artefactos y logs de
`~/workspace/projects/AEGIS-OS` (README, `docs/research/01-kernel.md`,
`06-drivers.md`, `12-optimizacion.md`, `logs/boot-measure/`) y la config real
extraída en memoria del `.apk` aarch64 ya descargado. Fragmentos propuestos
en `../../config/`.

## 0. Veredicto en 5 líneas

1. **<1000 ns frío es imposible para Linux, por ~4–6 órdenes de magnitud.**
   Solo descomprimir un kernel de ~3 MB a 1–3 GB/s cuesta 1–3 ms
   (1.000–3.000× el presupuesto entero), y un solo byte por serie a
   115200 baudios tarda 86,8 µs en el cable. El piso honesto a probar es
   **decenas de ms nativo / segundos en TCG sin KVM** (§5), no ns.
   Los ns son de AEGIS-V (launch MicroVM medido: 2.605 ns con LTO en Uno Q);
   Linux y AEGIS-V juegan en ligas distintas y conviene no mezclarlas.
2. El kernel actual (Alpine `linux-virt`) es genérico de hipervisor:
   **13.505.024 B** x86_64 (7.3.7-1) / **11.076.096 B** aarch64 (7.3.8-r0),
   con **1.722 `=y` + 889 `=m`** (x86_64, config oficial según research
   previa) y **1.628 `=y` + 873 `=m`** (aarch64, medido hoy del `.apk`).
   Para shell en initramfs sobra el 70–80 % de eso.
3. Propuesta: **kernel propio desde `tinyconfig` + fragmento AEGIS**,
   `CONFIG_MODULES=n`, todo `=y`, 1 vCPU, virtio-mmio, serie, root =
   initramfs. Objetivo estimado: **350–600 `=y`, 0 `=m`, vmlinuz
   x86_64 de 2,5–4,5 MB** (estimación a validar en la primera compilación,
   no una medición).
4. Dos perfiles: **micro** (piso de arranque, QEMU microvm/virt, sin
   PCI/ACPI/USB/VGA) y **compat** (q35/bare-metal texto: PCI+ACPI+EFI+
   NVMe/AHCI/USB-HID/e1000e en `=y`). Fragmentos en `config/`.
5. **Linux no puede correr hoy sobre la ISA AEGIS / AEGIS-QEMU** (sin MMU,
   privilegios, interrupciones ni timer de SO: lo dice su propio README).
   "Linux adaptado a AEGIS" viable hoy = Linux x86_64/aarch64 en QEMU TCG
   o bare metal (Uno Q), con AEGIS-V como payload en userspace. Portar
   Linux a la ISA AEGIS es un `arch/` nuevo entero, fuera de esta config.

## 1. Estado actual medido (AEGIS-OS)

| | x86_64 | aarch64 |
|---|---|---|
| Kernel | Alpine `linux-virt` 7.3.7-1, SMP PREEMPT_DYNAMIC | `linux-virt` 7.3.8-r0, SMP PREEMPT_DYNAMIC |
| `vmlinuz-virt` | 13.505.024 B (12,9 MiB) | 11.076.096 B (10,6 MiB) |
| Config `=y` / `=m` | 1.722 / 889 (config oficial 7.3.7-1) | 1.628 / 873 (del `boot/config-7.3.8-0-virt` del `.apk` local) |
| initramfs (root completo) | 1.423.949 B | 1.411.982 B |
| Boot TCG sin KVM, mediana a prompt `aegis#` | 4,022 s wall / 2,13 s uptime guest | 2,056 s wall / 1,45 s uptime guest |
| Guest hasta `Run /init` (dmesg) | ≈1,92–2,03 s | — |

Detalles de la config aarch64 real que explican tamaño/boot: `SMP=y` con
`NR_CPUS=4096`, `HZ=1000`, `PREEMPT_DYNAMIC=y`, `KERNEL_GZIP=y`,
`MODULES=y` + `MODULE_SIG=y`, `DEBUG_INFO=y`, `KFENCE/FTRACE/KPROBES/
PERF_EVENTS/DEBUG_FS=y`, `AUDIT=y`, `BPF=y`, `CGROUPS/NAMESPACES/USER_NS=y`,
`NETFILTER=y`, `IPV6=y`, `NUMA=y`, `PM/SUSPEND/HIBERNATION/KEXEC/
CRASH_DUMP=y`, `CPU_FREQ/CPU_IDLE/THERMAL=y`, `INIT_ON_ALLOC_DEFAULT_ON=y`.
Y lo importante para el arranque: casi todo driver útil va `=m`
(`VIRTIO_MMIO=m`, `VIRTIO_BLK=m`, `VIRTIO_NET=m`, `BLK_DEV_NVME=m`,
`SATA_AHCI=m`, `USB=m`, `EXT4_FS=m`…; solo `VIRTIO_PCI=y`,
`VIRTIO_CONSOLE=y`, serie 8250/PL011 `=y`). Es decir: hoy el sistema
arranca porque el root es el initramfs y no necesita cargar ningún módulo;
en cuanto quiera disco/red/USB, paga carga de módulos o no tiene driver.
En el `.apk` aarch64 hay **873 `.ko.gz`** (netfilter/nft ≈150, crypto 74,
NLS 50, DM 26…): peso muerto para AEGIS.

`linux-lts` (referencia research previa, x86_64): vmlinuz 15.345.152 B,
2.463 `=y` + 3.537 `=m`, `.apk` 141.750.184 B frente a 44.058.770 B de
virt. Solo tiene sentido como fuente de drivers bare-metal (Wi-Fi/GPU/
Realtek/MMC) que virt ni trae; para kernel propio partimos de tinyconfig,
no de ninguno de los dos.

## 2. Diseño: tres fragmentos, cero módulos

En `~/workspace/projects/AEGIS-LINUX/config/`:

- `aegis-micro-common.fragment` — común: `MODULES=n`, `SMP=n`,
  `PREEMPT_NONE`, `HZ_100`, `CC_OPTIMIZE_FOR_SIZE`, initramfs zstd como
  único descompresor (`RD_ZSTD=y`, resto fuera), `DEVTMPFS(+MOUNT)`,
  `TMPFS/PROC_FS/SYSFS`, `BINFMT_ELF/SCRIPT`, serie 8250, virtio-mmio +
  blk/net/console en `=y`, IPv4 + AF_UNIX, seccomp + stack protector.
  Fuera: PCI, VT/DRM/FB, USB, sonido, media, BT/WLAN, MMC/MTD/SCSI/ATA/
  NVMe, I2C/SPI/GPIO, IPv6, netfilter/bridge/WireGuard/TUN, RAID/dm,
  swap, PM/suspend/hibernación, hotplug, NUMA, kexec/crash, debug-info/
  ftrace/kprobes/perf/KFENCE/IKCONFIG, audit, BPF syscall, io_uring,
  cgroups/namespaces, `INIT_ON_ALLOC/FREE_DEFAULT_ON`.
- `aegis-micro-x86_64.fragment` — QEMU `-machine microvm` (sin PCI/ACPI/
  EFI), `KERNEL_ZSTD=y` (A/B contra `KERNEL_LZ4`), sin microcode/MCE/EDAC.
- `aegis-micro-aarch64.fragment` — QEMU `-machine virt`: PL011, GICv3,
  PSCI, DT (`OF=y`), sin ACPI/EFI. **No** incluye drivers del SoC de la
  Uno Q real (ver §6).
- `aegis-compat.fragment` — delta sobre micro para q35/bare-metal texto:
  PCI+ACPI+EFI stub, virtio-pci, VT+simpledrm+fbcon, PS/2, NVMe+AHCI+
  SCSI/SD, ext4/vfat, USB xHCI/EHCI+storage+HID, e1000/e1000e. Todo `=y`.

Regla de oro: **no aplicar el fragmento sobre la config Alpine virt**.
Un fragmento solo apaga lo que nombra; los 1.628 `=y` de Alpine seguirían
ahí. Se parte de `make tinyconfig`, se fusiona con
`scripts/kconfig/merge_config.sh -m`, `make olddefconfig`, y se audita:
`grep -c '=m$' .config` = 0 y diff del fragmento contra el `.config`
resultante (Kconfig reactiva símbolos por `select`/`depends`; manda el
`.config`, no el fragmento). La config Alpine queda como referencia de
qué símbolos existen en 7.3.x, no como base.

## 3. Tamaño y boot esperados (estimaciones, a medir)

| Perfil | `=y` objetivo | Imagen estimada | Boot a `/init` estimado |
|---|---|---|---|
| micro x86_64 (zstd) | 350–600 | bzImage 2,5–4,5 MB | nativo/KVM: 10–40 ms; TCG: 0,5–1,5 s guest |
| micro aarch64 | 350–600 | Image 5–8 MB (sin comprimir) | idem, algo más en TCG |
| compat | 700–1.100 | bzImage 4–7 MB | +20–80 ms nativo por PCI/ACPI/probes |
| actual Alpine virt | 1.628–1.722 (+873–889 `=m` sin cargar) | 11,1–13,5 MB | medido TCG: 1,92–2,03 s guest a `/init` (x86_64) |

Anclas: Firecracker especifica ≤125 ms a init con kernel mínimo en KVM;
microvm medido en su serie de introducción: ~115 ms a shell frente a
~363 ms q35. Nuestro init Rust ya cuesta ~1–3 ms; el kernel manda.
Sin KVM (TCG o emulador propio) todo se multiplica ~5–20×: por eso el
actual da segundos y el micro seguirá dando décimas/segundos en TCG.
La ganancia real de la config propia en TCG es proporcionalmente la
misma (menos código que emular: 3–5× menos imagen e initcalls), pero
ninguna config convierte TCG en ns.

Palancas ordenadas por impacto en boot: (1) menos `=y`/initcalls y sin
probes PCI/ACPI/USB; (2) imagen pequeña + zstd/lz4 en vez de gzip
(descompresión); (3) 1 vCPU sin SMP (sin bring-up de APs); (4) consola
única serie + `quiet loglevel=3` (cada byte 8250 emulado es un VM-exit;
a 115200 reales, 86,8 µs/byte); (5) sin esperas: nada de entropía, RTC,
calibración TSC larga (`tsc=reliable` solo si el host lo garantiza),
`random.trust_cpu=on` solo en VM desechable; (6) initramfs zstd nivel
bajo o sin comprimir si viaja por page cache. `CC_OPTIMIZE_FOR_SIZE`
vs `FOR_PERFORMANCE` y `KERNEL_ZSTD` vs `KERNEL_LZ4`: A/B, no dogma.

Cmdline perfil micro (x86_64):
`console=ttyS0,115200 quiet loglevel=3 rdinit=/init panic=-1 reboot=t`
(aarch64: `console=ttyAMA0`). Debug: quitar `quiet`, añadir
`printk.time=1 initcall_debug earlyprintk=serial,ttyS0,115200`.

## 4. Qué se desactiva y qué se pierde (riesgos)

- **Sin módulos**: no hay carga dinámica de drivers ni firmware tardío;
  hardware no previsto en compilación = hardware invisible. Actualizar
  un driver = recompilar y redistribuir kernel. A cambio: superficie de
  ataque mínima (sin `init_module`), boot determinista, sin depmod/udev.
- **Sin SMP**: 1 CPU para siempre en ese binario. Si AEGIS-V quiere
  paralelismo real en el guest, hace falta variante `SMP=y, NR_CPUS=4/8`
  y pagar bring-up; decidir por perfil, no por defecto.
- **Sin PCI/ACPI/USB/VT (micro)**: solo microvm/virt con virtio-mmio y
  serie. No arranca en q35 con disco SATA, ni en bare metal, ni da
  pantalla/teclado. Para eso está compat; no mezclar objetivos.
- **Sin IPv6/netfilter/cgroups/namespaces/BPF/io_uring**: sin
  contenedores, sin firewall en guest, red IPv4 básica. Si el roadmap
  pide aislamiento tipo capability en Linux, namespaces/seccomp/Landlock
  vuelven en el perfil de producción (seccomp ya se queda).
- **`INIT_ON_ALLOC` fuera y (si se usa) `mitigations=off`**: ganancia de
  ms a cambio de mitigaciones reales. Solo perfil de medición/VM
  desechable sin secretos; producción los reactiva y lo documenta.
- **Sin debug/tracing/KALLSYMS_ALL/IKCONFIG**: depurar un panic cuesta
  más; mantener un build `debug` gemelo con `initcall_debug`,
  `EARLY_PRINTK`, símbolos, y no usarlo para medir el piso.
- **Uno Q real**: el fragmento aarch64 es para `virt`, no para el SoC de
  la placa. En hardware real faltarán reloj/pinctrl/reguladores/USB/
  almacenamiento propios y su DTB; o se añaden esos drivers `=y`
  (perfil `unoq`), o la Uno Q sigue corriendo AEGIS-V nativo y Linux
  vive en QEMU. No flashear nada sin aprobación de Mario.
- **Mantenimiento**: kernel propio = dejar de heredar `apk upgrade`.
  Hay que fijar versión fuente (la de Alpine 7.3.x o LTS upstream),
  seguir CVEs y recompilar; es el coste fijo de esta decisión.
- Símbolos Kconfig de 7.3.x pueden renombrarse entre versiones: la
  auditoría post-`olddefconfig` (§2) es obligatoria en cada bump.

## 5. Cómo probar el piso (protocolo, sin KVM)

1. Misma máquina/definición que AEGIS-OS: wall-clock host desde spawn de
   QEMU hasta prompt, + uptime guest, + dmesg con `printk.time=1
   initcall_debug` para el top de initcalls. Separar siempre TCG de
   nativo; nunca extrapolar uno a otro.
2. Fases a cronometrar por separado: QEMU hasta primer byte serie,
   descompresión+early, initcalls, unpack initramfs, `/init` hasta
   prompt. El init imprime su timestamp monotónico como primera línea.
3. A/B de un cambio cada vez (zstd vs lz4, size vs performance, SMP on/
   off), ≥5 corridas + warmup, mediana y min; anotar cmdline exacta y
   `grep -c '=y$'/'=m$'` de la config usada junto a cada número.
4. Criterio de éxito realista: micro en TCG <1 s guest a prompt (desde
   2,13 s actuales) y, si algún día hay host con KVM o bare metal,
   <50 ms a prompt. El <1000 ns se descarta con la aritmética de §0,
   no con más optimización.

## 6. Recomendación

Compilar primero **micro x86_64** (microvm, TCG) y medir contra el
4,022 s/2,13 s actual; es el experimento más barato que valida tamaño,
`=y` reales y ganancia. Después micro aarch64 (virt) y solo entonces
compat/unoq según dónde quiera Mario que viva Linux. Mantener Alpine
`linux-virt` como kernel de rescate conocido hasta que el propio pase
los tests de shell de AEGIS-OS.
