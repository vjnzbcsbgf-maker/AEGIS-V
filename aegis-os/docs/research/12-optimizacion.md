# 12 — Optimización de arranque hasta shell (AEGIS-OS)

Checklist priorizado para Alpine mínimo + init/shell en Rust (musl estático),
arrancando en QEMU/KVM. Objetivo: **prompt usable**, no «kernel cargado».

> **Honestidad de las cifras.** Al escribir esto el proyecto está vacío
> (sin kernel, initramfs ni init propios) y esta máquina no tiene
> `/dev/kvm` ni QEMU en PATH, así que **nada está medido localmente**.
> Las estimaciones son rangos anclados en datos publicados (ver §9) y en
> el coste conocido de cada fase. Sin KVM (TCG/emulación) todo esto se
> multiplica por ~5–20× y las cifras dejan de aplicar. Primera tarea al
> tener imagen: medir (§8) y sustituir rangos por medianas propias.

Definición de medida usada en todo el doc:

- **t0** = proceso QEMU lanzado en el host (kernel/initrd ya en page cache).
- **t_shell** = prompt impreso y shell respondiendo a la primera tecla/echo.
- No incluye DHCP, red, servicios ni login: si hacen falta, van *después*
  del prompt o en paralelo, nunca en la ruta crítica.

---

## 1. Presupuesto por fases (estimado, KVM, host moderno, 1 vCPU)

| Fase | Alpine stock: q35 + SeaBIOS + mkinitfs + OpenRC | q35 afinado, direct kernel boot | microvm afinado (objetivo) |
|---|---|---|---|
| QEMU init + firmware | 300–1500 ms (SeaBIOS; OVMF: 0,5–3 s) | 70–150 ms | 15–65 ms |
| Descompresión + early kernel | 30–100 ms | 10–40 ms | 5–20 ms |
| Initcalls / probing de drivers | 300–1500 ms (PCI+ACPI+módulos) | 60–150 ms | 20–60 ms |
| Initramfs: unpack + scripts | 200–1000 ms (mkinitfs: módulos, mdev, switch_root) | 5–30 ms | 1–10 ms |
| Init + servicios hasta login | 1000–4000 ms (OpenRC, getty, login) | 2–10 ms (init Rust) | 1–5 ms (init Rust) |
| Shell: exec + prompt | 50–300 ms (login+profile) | 1–5 ms | 1–5 ms |
| **Total t0 → prompt** | **~2–8 s** | **~180–400 ms** | **~50–160 ms** |

Referencias que sostienen la columna microvm/q35: en la serie que
introdujo `microvm` (2019), boot medio microvm **115 ms** vs q35
**363 ms**; q35 con `-cpu host` bajaba a 243 ms y con `pci=lastbus=0`
a 191 ms, aún ~40 % más lento que microvm. Firecracker (VMM mínimo
dedicado, no QEMU) especifica ≤125 ms hasta init con kernel mínimo:
ese es el suelo realista de la clase, no una promesa para QEMU.
Meta honesta para AEGIS-OS v1: **<250 ms con q35 afinado, <150 ms con
microvm**, medido en el host de Mario. Por debajo de ~80 ms ya manda
el arranque del propio proceso QEMU, no el guest.

---

## 2. P0 — Lo que da el 90 % (hacer primero, en este orden)

### 2.1 Direct kernel boot, sin bootloader ni firmware pesado
- [ ] QEMU carga kernel+initrd directamente: `-kernel vmlinuz -initrd initramfs -append "..."`. Nada de GRUB/syslinux/extlinux en disco.
- [ ] Nada de OVMF/UEFI: es el firmware más lento (cientos de ms a segundos). En q35 queda SeaBIOS (~40 ms hasta `start_kernel` en los datos de 2019); en microvm, sin option ROMs, el firmware tiende a ~0–2 ms.
- Ganancia: **−0,5 a −3 s** frente a boot desde disco con firmware+bootloader. Riesgo: kernel vive fuera de la VM; versionarlo junto a la imagen.

### 2.2 `-machine microvm` si el guest lo tolera; q35 afinado si no
- [ ] **microvm** (x86_64): sin PCI ni ACPI, dispositivos `virtio-*-device` sobre virtio-mmio (máx. 8), serial ISA. Es la opción rápida por diseño (115 vs 363 ms publicados).
  - Requisitos guest: `CONFIG_VIRTIO_MMIO=y`, `CONFIG_VIRTIO_BLK=y`/`NET`/`CONSOLE` según uso, drivers `virtio-pci` inútiles. Verificar en el config del kernel Alpine `linux-virt` antes de asumir: si virtio-mmio viene como módulo (`=m`), hay que cargarlo desde el initramfs o recompilar (§3.1).
  - Limitaciones: sin VGA/USB/SATA/NVMe/PCIe, sin ACPI (apagado vía reboot/serial), opciones `x-option-roms=off` son inestables entre versiones de QEMU (prefijo `x-`).
- [ ] **q35 como fallback compatible**: `-nodefaults -no-user-config -display none -vga none`, sin NIC si no hay red, y `pci=lastbus=0` en cmdline para no escanear 256 buses PCI (−50 ms aprox. en datos 2019; verificar que los virtio-pci queden en bus 0).
- [ ] No confundir: `virt` es la machine de **aarch64**; `linux-virt` de Alpine es el *flavor* de kernel para hipervisores. En x86_64 la elección es microvm vs q35/pc.
- Ganancia microvm vs q35 afinado: **−70 a −200 ms**. Riesgo: compatibilidad de dispositivos; por eso mantener ambos perfiles de lanzamiento desde el día 1.

### 2.3 `-accel kvm -cpu host`, 1 vCPU
- [ ] `-cpu host` siempre con KVM: expone TSC-deadline y features reales; con el CPU por defecto (`qemu64`) la calibración del APIC timer costaba ~120 ms extra en q35 (363→243 ms publicados). En microvm la ganancia es menor pero sigue siendo gratis.
- [ ] `-smp 1` para llegar a shell: cada vCPU extra paga bring-up de APs (decenas de ms si el kernel es SMP). Si la carga necesita más, subir después de medir; ideal futuro: kernel sin SMP para el perfil shell.
- [ ] `-m 256M` (o lo justo): más RAM no acelera el boot y QEMU tarda en mapear/tocar páginas si se usa prealloc.
- Ganancia: **−20 a −120 ms** según machine. Riesgo: `-cpu host` ata la imagen a hosts con KVM y features similares (aceptable: es nuestro entorno).

### 2.4 Initramfs como rootfs final, minúsculo
- [ ] El initramfs **es** el sistema: sin disco raíz, sin `switch_root`, sin esperar a que aparezca un bloque. Si luego hace falta persistencia, montar virtio-blk *después* del prompt.
- [ ] Contenido objetivo: `/init` (Rust musl estático), shell (Rust o busybox `sh`), `/dev/console` y `/dev/null` estáticos (nodos que el kernel necesita antes de devtmpfs), `/etc` mínimo (passwd/hostname si acaso). Nada de `apk`, locales, tzdata, man, firmware.
- [ ] Tamaño objetivo: **<2–4 MB sin comprimir**. Cada MB extra es unpack + page faults en ruta crítica.
- [ ] No usar `mkinitfs` de Alpine para la ruta rápida: está pensado para root en disco (módulos, mdev, descubrimiento). Construir el cpio a mano (`find . | cpio -o -H newc`).
- Ganancia frente a initramfs genérico + switch_root: **−200 ms a −1 s**.

### 2.5 Sin módulos en la ruta crítica
- [ ] Con kernel Alpine stock (`linux-virt`): **cero `modprobe` antes del prompt**. Todo lo necesario para consola+shell debe estar `=y` en ese kernel; verificar con `grep -E 'VIRTIO|SERIAL_8250|DEVTMPFS|TMPFS' /boot/config-virt`. Si algo imprescindible es `=m`, cargarlo explícito por ruta con `insmod` desde el initramfs (sin depmod, sin alias, sin udev) y contar su coste.
- [ ] Nada de OpenRC `hwdrivers`/coldplug: enumerar hardware para cargar «lo que haya» es lo contrario de este diseño; el hardware virtual es conocido y fijo.
- [ ] Objetivo final (§3.1): kernel propio con `CONFIG_MODULES=n` y todo `=y`.
- Ganancia: cada módulo = abrir+descomprimir+relocalizar+initcall ≈ 0,1–5 ms; decenas de módulos (coldplug típico) = **−50 a −500 ms**.

### 2.6 devtmpfs, sin udev ni mdev
- [ ] `CONFIG_DEVTMPFS=y` + `CONFIG_DEVTMPFS_MOUNT=y`: el kernel monta `/dev` solo, antes de ejecutar `/init`, con los nodos de los drivers ya registrados. Coste ~0 en userspace.
- [ ] Prohibido en ruta crítica: `udevd`, `mdev -s` (escanea todo `/sys`), `udevadm settle`/esperas de eventos. Si algún dispositivo aparece tarde, su nodo lo crea devtmpfs igualmente; los permisos finos se ajustan después del prompt si hacen falta.
- [ ] Mantener nodos estáticos `/dev/console` (5:1) y `/dev/null` (1:3) en el cpio: sin ellos el kernel no puede abrir la consola para PID 1.
- Ganancia frente a mdev/udev+settle: **−50 a −500 ms** (udev con settle puede pasar de 1 s). Riesgo: permisos por defecto de devtmpfs; revisar si la shell corre sin privilegios.

### 2.7 Init Rust sin esperas + shell inmediata
- [ ] PID 1 en Rust, musl estático, `panic=abort`, strip. Trabajo total antes de shell: montar `proc`, `sysfs`, `tmpfs` en `/run` (devtmpfs ya viene montado), hostname, `setsid` + `TIOCSCTTY` sobre la consola, y `exec` de la shell — o fork de shell + bucle `waitpid` cosechando zombies si PID 1 debe quedarse de supervisor. Elegir conscientemente: `exec` directo es lo más rápido y simple para VM efímera de un solo usuario; supervisor si habrá servicios/hijos.
- [ ] **Cero esperas**: nada de `sleep`, polling de dispositivos, fsck, DHCP, NTP, esperar entropía, leer config de disco, ni `println!` decorativos (cada carácter por serial emulado es un VM-exit; el banner cuesta más que montar proc).
- [ ] Sin getty ni login ni profile: la shell arranca directa con entorno ya puesto (`PATH`, `HOME`, `TERM` desde init), prompt simple, sin `.rc` que escanee directorios, sin MOTD. Si se usa busybox `sh`, compilar solo applets necesarios; si la shell es Rust propia, builtins sin fork para lo común.
- [ ] Servicios (red con IP estática o DHCP, sshd, agentes) **después** de imprimir el prompt, en segundo plano desde init. DHCP en ruta crítica cuesta 100 ms–varios s: es el error clásico.
- Ganancia frente a OpenRC+getty+login: **−1 a −4 s**. El init Rust en sí debería costar **<1–3 ms**; si cuesta más, hay una espera escondida.

### 2.8 Consola serial y silencio del kernel
- [ ] `console=ttyS0` + `quiet loglevel=3`: imprimir el log completo por serial 8250 emulado puede costar **decenas a cientos de ms** según volumen. Perfil `debug` separado con `loglevel=7 printk.time=1` para diagnosticar; perfil rápido por defecto.
- [ ] Un solo `console=`: cada consola extra duplica el coste de printk.
- [ ] Valorar `virtio-console` (`hvc0`) si el volumen de salida de la shell importa: mucho más rápido que 8250, a cambio de driver `=y` y device extra en QEMU. Para prompt interactivo, ttyS0 basta.

---

## 3. P1 — Kernel a medida (cuando el stock frene)

### 3.1 Config mínima tipo Firecracker/tinyconfig
Partir de `tinyconfig` o del config `linux-virt` de Alpine y podar, o
partir de cero añadiendo solo lo necesario (más lento de construir,
mejor resultado). Todo `=y`, `CONFIG_MODULES=n`:

- [ ] Esenciales: `DEVTMPFS(+_MOUNT)`, `TMPFS`, `PROC_FS`, `SYSFS`, `BINFMT_ELF`, `SERIAL_8250_CONSOLE`, `VIRTIO`, `VIRTIO_MMIO` (microvm) o `VIRTIO_PCI` (q35), `VIRTIO_BLK/NET/CONSOLE` según perfil, `EXT4` solo si habrá disco raíz/persistente.
- [ ] Fuera: USB, sonido, GPU/DRM, wifi, bluetooth, filesystems no usados, `KASAN/KFENCE`/debug de todo tipo, `IKCONFIG`, tracing en el perfil rápido, ACPI en microvm (no existe), NUMA, hotplug de CPU/memoria.
- [ ] `CONFIG_SMP=n` en el perfil 1-vCPU (ahorra bring-up y código); `CONFIG_HZ=100` o tickless según carga; `CONFIG_PREEMPT` no aporta al boot.
- [ ] Compresión del kernel: zstd o lz4 en vez de gzip/xz (xz descomprime lento: evitar). Con kernel de 3–6 MB la diferencia es de **5–30 ms**.
- [ ] Opción: initramfs embebido (`CONFIG_INITRAMFS_SOURCE`) sin comprimir: elimina el `-initrd` separado; en la práctica QEMU ya lo carga desde page cache, ganancia pequeña pero simplifica el artefacto a un solo fichero.
- Ganancia total frente a `linux-virt` stock bien usado: **−30 a −150 ms** y varios MB. Riesgo: mantener un config propio es trabajo continuo (actualizaciones de seguridad del kernel dejan de ser «apk upgrade»); por eso es P1 y no P0.

### 3.2 Cmdline afinada
Base propuesta (perfil rápido, microvm o q35):

```
console=ttyS0 quiet loglevel=3 rdinit=/init tsc=reliable panic=-1 reboot=t
```

- [ ] `quiet loglevel=3` — ver §2.8. (Debug: quitar `quiet`, añadir `printk.time=1 initcall_debug`.)
- [ ] `tsc=reliable` + `clocksource=tsc` si el host lo soporta: evita calibraciones de reloj; con `-cpu host` y KVM el TSC es estable. Ganancia pequeña (0–20 ms), riesgo bajo en VM.
- [ ] `random.trust_cpu=on`: evita esperas de entropía si algo pide `getrandom` bloqueante temprano. **Tradeoff de seguridad**: confiar en RDRAND del host; aceptable en VM efímera local, documentarlo y no activarlo por defecto si la VM genera claves.
- [ ] `mitigations=off`: puede ahorrar 0–30 ms de boot y algo de runtime, pero **desactiva mitigaciones de Spectre/Meltdown**. Solo en VM desechable sin datos sensibles y con decisión explícita de Mario; no en el perfil por defecto.
- [ ] q35: `pci=lastbus=0` (§2.2). Evitar `acpi=off`/`noapic` a ciegas: en q35 pueden romper el APIC y salir más caros o inestables; probarlos solo midiendo.
- [ ] `audit=0` si el kernel trae audit; `cgroup_disable=*` solo si no se usan cgroups (en Alpine/musl probablemente no hacen falta para shell).
- [ ] Nada de `root=`/`rootwait` si el root es el initramfs: `rootwait` con un root inexistente es una espera infinita disfrazada.

### 3.3 Compresión del initramfs: medir, no dogma
- [ ] Con initramfs <4 MB cargado por QEMU desde page cache del host, la carga es casi gratis y manda la descompresión: **sin comprimir o lz4** (formato legacy, `lz4 -l`, requiere `CONFIG_RD_LZ4=y`) suele ganar por unos ms.
- [ ] Si la imagen viaja por red/disco frío, manda el tamaño: **zstd nivel bajo** (`zstd -1`..`-3`, `CONFIG_RD_ZSTD=y`) da ~30 % menos que lz4 con descompresión aún rápida. zstd -19 no aporta al boot (comprime lento en build, descomprime igual).
- [ ] Evitar gzip (lento descomprimiendo frente a lz4/zstd) y xz (el más lento).
- [ ] Verificar qué `CONFIG_RD_*` trae el kernel Alpine antes de elegir formato.
- Ganancia entre opciones con estos tamaños: **1–15 ms**. Es micro-optimización; no bloquear P0 por esto.

### 3.4 Dispositivos QEMU mínimos
- [ ] `-nodefaults -no-user-config -display none -monitor none` (o `mon:stdio` si se quiere multiplexar), sin NIC/sin disco si el perfil shell no los necesita: cada device virtio es un probe en el guest (1–10 ms) y trabajo de init en QEMU.
- [ ] Red solo si hace falta antes del prompt (normalmente no): `virtio-net-device` (microvm) / `virtio-net-pci` (q35); `-netdev user` añade coste de arranque en host frente a tap, pero tap exige setup. Medir antes de complicarse.
- [ ] `-rtc base=utc,clock=host` o `rtc=off` en microvm si el guest no necesita RTC (la hora puede venir del host por otro canal); un RTC emulado que nadie lee es probe gratis de regalar.
- Ganancia: **−5 a −50 ms** acumulados.

---

## 4. P2 — Micro-optimizaciones (solo con medición que las justifique)

- [ ] Binarios Rust: `opt-level=3`, `lto="fat"`, `codegen-units=1`, `panic="abort"`, strip; musl estático. El tamaño importa más que el opt-level para el primer exec (page faults). Objetivo init+shell <1 MB en total.
- [ ] `-mem-prealloc` / hugepages: pueden mejorar runtime pero **empeoran** el arranque de QEMU (tocar todas las páginas); probar solo si el perfil es «VM longeva».
- [ ] Fijar vCPU a un core físico (`taskset`) y host sin ruido: reduce varianza (p95), no la mediana.
- [ ] Kernel compilado con Clang+LTO: posible −5–15 % en initcalls; coste de toolchain y compatibilidad. Solo si el kernel propio (P1) ya existe.
- [ ] `CONFIG_CC_OPTIMIZE_FOR_PERFORMANCE` frente a `FOR_SIZE`: medir; con initramfs en RAM el tamaño también cuesta page faults.
- [ ] Snapshot/restore de QEMU o Firecracker: saltarse el boot entero restaurando estado (~decenas de ms) es otra arquitectura (estado congelado, entropía/reloj que refrescar); fuera de alcance v1, anotado como techo futuro.
- [ ] Arranque en paralelo de lo diferible: si algún día hay servicios, lanzarlos tras el prompt y que la shell no dependa de ellos (ya en P0, aquí solo recordatorio).

---

## 5. Perfiles de lanzamiento de referencia

Microvm (objetivo rápido):

```sh
qemu-system-x86_64 \
  -accel kvm -cpu host -smp 1 -m 256M \
  -machine microvm,x-option-roms=off,rtc=off \
  -nodefaults -no-user-config -display none \
  -serial mon:stdio \
  -kernel vmlinuz-virt -initrd initramfs.cpio.lz4 \
  -append "console=ttyS0 quiet loglevel=3 rdinit=/init tsc=reliable panic=-1"
# + solo si hace falta: -drive file=disk.img,format=raw,if=none,id=hd \
#     -device virtio-blk-device,drive=hd
```

q35 (fallback compatible):

```sh
qemu-system-x86_64 \
  -accel kvm -cpu host -smp 1 -m 256M \
  -machine q35 -nodefaults -no-user-config -display none -vga none \
  -serial mon:stdio \
  -kernel vmlinuz-virt -initrd initramfs.cpio.lz4 \
  -append "console=ttyS0 quiet loglevel=3 rdinit=/init tsc=reliable panic=-1 pci=lastbus=0"
# + solo si hace falta: -device virtio-blk-pci,drive=hd (con su -drive)
```

Notas: sintaxis `x-option-roms` puede cambiar entre versiones de QEMU;
`mon:stdio` mezcla monitor y serial (Ctrl-A c para conmutar). Verificar
ambos comandos contra la versión de QEMU del host de Mario antes de
darlos por buenos.

---

## 6. Antipatrones (lo que hay que evitar explícitamente)

1. Boot desde disco con GRUB/OVMF «porque es lo normal» → segundos.
2. OpenRC/systemd + getty + login para llegar a una shell local efímera.
3. `mdev -s`, udev + `settle`, coldplug de módulos «por si acaso».
4. DHCP/NTP/fsck en ruta crítica; red antes que prompt.
5. Banner/MOTD/log verboso por serial emulado.
6. Initramfs de mkinitfs con todos los módulos «para que funcione en cualquier hardware»: el hardware es virtual y conocido.
7. `sleep` «para dar tiempo a que aparezca el dispositivo»: si hay que esperar algo, esperar el evento concreto (poll en sysfs/devtmpfs), no un tiempo fijo.
8. Optimizar compresión o flags de Rust antes de medir: son ms; los segundos están en firmware, módulos y servicios.

---

## 7. Riesgos y decisiones abiertas

- **microvm vs q35**: microvm gana ~2–3× en boot pero limita dispositivos (sin PCI/ACPI/VGA). Decisión: ¿el perfil shell necesita algo más que serial + (quizá) virtio-blk/net? Si no, microvm por defecto y q35 de fallback.
- **Kernel stock vs propio**: stock `linux-virt` = mantenimiento cero, boot bueno si todo lo crítico es `=y`; propio = −30–150 ms y control total, pero hay que mantenerlo. Empezar stock, pasar a propio solo si la medición lo pide.
- **Seguridad**: `mitigations=off` y `random.trust_cpu=on` quedan fuera del perfil por defecto hasta decisión explícita.
- **quiet**: oculta errores de arranque; mantener perfil debug a un flag de distancia y que el init imprima errores siempre, aunque el kernel calle.
- **PID 1 = shell (exec) vs supervisor**: exec es más rápido/simple; supervisor cosecha zombies y reinicia shell si muere. Para VM efímera interactiva, exec; si habrá servicios, supervisor mínimo.

---

## 8. Cómo medir (antes de optimizar nada más)

1. Marcador: el init escribe `AEGIS_SHELL_READY` por serial justo antes de exec/fork de la shell; el host cronometra desde lanzar QEMU hasta leer el marcador (script que lee stdout con timestamps). Medir también hasta primer echo respondido si se quiere t_shell estricto.
2. 20 ejecuciones por configuración, reportar **mediana y p95**, separando page cache fría (primera vez / `drop_caches` en host si se puede) de caliente.
3. Desglose interno: un boot con `printk.time=1 initcall_debug` y guardar el log; los initcalls >5 ms son la lista de trabajo de P1.
4. Cambiar **una variable por vez** (machine, cmdline, compresión) y anotar en una tabla en este mismo doc. Sin tabla, no hay optimización, hay opiniones.
5. Confirmar en el host de Mario: `/dev/kvm` accesible, versión de QEMU, CPU. Sin KVM, replantear expectativas (§1).

---

## 9. Fuentes

- Serie `microvm` en qemu-devel (2019): microvm 115 ms vs q35 363 ms; q35 con `-cpu host` 243 ms; con `pci=lastbus=0` 191 ms; ~39 ms de SeaBIOS antes de `start_kernel` en q35.
  https://www.mail-archive.com/qemu-devel@nongnu.org/msg632847.html
- Firecracker (NSDI'20 y spec del proyecto): ≤125 ms hasta init con kernel mínimo sin módulos y VMM dedicado; suelo de referencia de la clase microVM.
  https://eecs582.github.io/readings/firecracker.pdf
- Compresión initramfs: zstd descomprime ~5× más lento que lz4 pero imagen mucho menor; si manda la carga desde disco gana zstd, si manda la descompresión (page cache/QEMU) gana lz4 o sin comprimir.
  https://www.mail-archive.com/kernel-packages@lists.launchpad.net/msg455711.html
- ArchWiki, mejorar rendimiento de boot: sin initramfs o initramfs mínimo, lz4 vs zstd según CPU/disco, drivers de raíz built-in.
  https://wiki.archlinux.org/title/Improve_boot_performance
