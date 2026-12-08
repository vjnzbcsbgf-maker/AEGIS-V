# 02 — Kernel: cmdline óptima (QEMU TCG) y viabilidad de kernel propio

Rol 2/15. Contexto: AEGIS-LINUX sobre Alpine `linux-virt`, sin KVM,
arranque rápido, rootfs = initramfs propio con `/init` Rust (PID 1) y shell
por consola serie. Inspeccionados `~/workspace/projects/AEGIS-OS/`
(artifacts, scripts, README, `docs/pruebas.md`, logs de medición y
`docs/research/01-kernel.md` + `08-cmdline.md`, que ya cubría x86_64 y aquí
se extiende a aarch64 + TCG + impacto medido). No se compiló ni se arrancó
nada nuevo: los números son los ya registrados y las estimaciones van
marcadas como tales.

## 0. Estado actual (verificado en los artefactos)

| | x86_64 | aarch64 |
|---|---|---|
| Kernel | `vmlinuz-virt` 13 MB, 7.3.7-1-virt, bzImage gzip, `SMP PREEMPT_DYNAMIC` | `vmlinuz-virt` 11 MB, 7.3.8-0-virt, imagen EFI (stub) |
| initramfs | 1,4 MB gzip | 1,4 MB gzip |
| Cmdline en uso (README/medición) | `console=ttyS0,115200 panic=-1 rdinit=/init quiet loglevel=3` (+`tsc=reliable` en medición) | `console=ttyAMA0 panic=-1 rdinit=/init quiet loglevel=3` |
| QEMU | TCG, 1 vCPU, 256M, máquina por defecto (i440FX) y q35 probada | TCG, `virt`, `cortex-a57`, 512M, 1 vCPU |
| Mediana spawn→prompt | **4,022 s** wall (uptime guest 2,130 s) | **2,056 s** wall (uptime guest 1,450 s) |
| Sin `quiet` | 4,137 s wall | — |

Config aarch64 extraída del `.apk` local (`boot/config-7.3.8-0-virt`):
1.628 opciones `=y`, 874 `=m`; `CONFIG_AUDIT=y`, `CONFIG_CPU_MITIGATIONS=y`,
`CONFIG_MODULE_SIG=y`, `CONFIG_SERIAL_8250_CONSOLE=y`,
`CONFIG_SERIAL_AMBA_PL011_CONSOLE=y`, `CONFIG_KFENCE=y`,
`CONFIG_SLUB_DEBUG=y`, `CONFIG_DEBUG_INFO_BTF=y`, `CONFIG_NR_CPUS=4096`,
`CONFIG_HZ=1000`, `CONFIG_IPV6=y`, `CONFIG_USB_SUPPORT=y` (USB `=m`),
SCSI/ATA `=m`, `CONFIG_RANDOMIZE_BASE` **no** activado en aarch64,
`CONFIG_IKCONFIG` no activado (la config no viaja en el kernel: hay que
guardarla junto al artefacto). LSM: `landlock,lockdown,yama,loadpin,
safesetid,integrity` (sin SELinux/AppArmor compilados en esta config).

Del log x86 sin `quiet` (333 líneas, 22 KB por serie): calibración de delay
ya saltada (`Calibrating delay loop (skipped)… lpj=1494834`), TSC calibrado
contra HPET a 1494,834 MHz y `clocksource tsc-early` activo, mitigaciones
Spectre v1/v2 activas (retpolines), `audit_enabled=0` ya por defecto,
`Run /init` en t=2,027 s guest. Es decir: varios "atajos" clásicos ya están
aplicados o son inertes en este kernel/TCG.

## 1. Cmdlines recomendadas (exactas)

Tres perfiles que **no deben mezclarse**; la separación debe ser por
perfil de build/imagen, no por disciplina manual.

### 1.1 Por defecto (segura; QEMU y base para bare metal)

```text
# x86_64
console=ttyS0,115200n8 rdinit=/init quiet loglevel=3 panic=-1
# aarch64
console=ttyAMA0 rdinit=/init quiet loglevel=3 panic=-1
```

Es, salvo `n8`, la que ya se usa. `panic=-1` + `qemu -no-reboot` = fallo
visible en CI en vez de cuelgue. Para bare metal/producción cambiar a
`panic=10 oops=panic` y añadir segunda consola solo si hay pantalla
(ver §3); el resto de endurecimiento de `08-cmdline.md` §1.2 sigue vigente.

### 1.2 Medición extrema (solo VM desechable: sin secretos, sin red, sin código no confiable)

```text
# x86_64
console=ttyS0,115200n8 rdinit=/init quiet loglevel=3 panic=-1 tsc=reliable mitigations=off audit=0 random.trust_cpu=on nowatchdog nmi_watchdog=0 kfence.sample_interval=0 slub_debug=- preempt=none
# aarch64
console=ttyAMA0 rdinit=/init quiet loglevel=3 panic=-1 mitigations=off audit=0 random.trust_cpu=on nowatchdog kfence.sample_interval=0 slub_debug=- preempt=none
```

Cada flag extra es un atajo con coste de seguridad (§2); ninguno debe
llegar a una imagen que ejecute código ajeno o guarde secretos. El init
debería fallar cerrado si detecta `mitigations=off`/`random.trust_cpu=on`
en un perfil de producción (leyendo `/proc/cmdline`).

### 1.3 Depuración (temporal)

```text
# x86_64
console=tty0 console=ttyS0,115200n8 earlyprintk=serial,ttyS0,115200 rdinit=/init loglevel=7 printk.time=1 panic=0
# aarch64
console=ttyAMA0 earlycon rdinit=/init loglevel=7 printk.time=1 panic=0
```

## 2. Parámetro a parámetro: efecto, impacto estimado y riesgo

Impactos: **[M]** medido en los logs existentes, **[E]** estimación a
confirmar con A/B (§5). En TCG todo coste por instrucción se amplifica,
pero también hay dilatación temporal (wall 4,02 s vs guest 2,13 s): los
tiempos guest no extrapolan a KVM/bare metal.

| Parámetro | Veredicto | Impacto arranque | Riesgo / nota |
|---|---|---|---|
| `console=` única, serie | Sí, siempre | Evita duplicar cada `printk`; `tty0`/fbcon es lo más caro | El **último** `console=` es `/dev/console`. x86: `ttyS0` (8250); aarch64 `virt`: `ttyAMA0` (PL011). Expone logs a quien tenga el puerto |
| `quiet loglevel=3` | Sí | **[M]** x86: 4,137→4,022 s wall (−115 ms, −2,8 %) junto a `tsc=reliable`; guest −10 ms, dentro del ruido (σ≈70–110 ms). Sin logs por serie el ahorro real crece con el volumen (22 KB en el log sin quiet) | Oculta avisos; `loglevel=3` conserva errores. `loglevel=0` ocultaría también errores: no compensa |
| `rdinit=/init` | Sí, explícito | Nulo (es el default si existe `/init`); auditable | `init=` es para raíz real; no usar ambos. Quien edita la cmdline puede poner `rdinit=/bin/sh` → root: la cmdline no es frontera de confianza (UKI firmada / Secure Boot en producción) |
| `panic=-1` | Medición/CI | Nulo salvo fallo | Con `-no-reboot`, QEMU termina. Producción: `panic=10 oops=panic` |
| `tsc=reliable` (solo x86) | Solo medición | **[E]** ≈0 en este caso: la calibración ya se salta y `tsc-early` ya manda; evita chequeos de estabilidad posteriores | Si el TSC no es invariante (bare metal viejo/multisocket/migración): saltos de tiempo, timers incorrectos. En aarch64 no existe; el timer genérico ya es fiable |
| `mitigations=off` | Solo VM desechable | **[E]** arranque: poco (las retpolines ya están compiladas; se ahorra selección/parcheo y coste por syscall/switch, más visible en carga que en boot; en TCG el guest emulado apenas nota la barrera, el coste lo pone la emulación) | **El riesgo mayor de la lista**: ejecución especulativa sin mitigar → un proceso no confiable lee memoria kernel/ajena. Nunca con secretos, red o código ajeno; nunca en bare metal. En aarch64 desactiva mitigaciones Spectre/Meltdown equivalentes (`UNMAP_KERNEL_AT_EL0` etc.) |
| `audit=0` | Opcional medición | **[E]** ≈0: el log ya muestra `audit_enabled=0` por defecto; solo se ahorra la inicialización del subsistema | Sin rastro forense. Decidir por necesidad forense, no por velocidad |
| `random.trust_cpu=on` | Solo medición | **[E]** 0 en boot salvo que algo bloquee en `getrandom()` temprano (TLS, HashMap de Rust). Ojo: el `-cpu` por defecto de TCG puede ni exponer RDRAND/RDSEED → flag inerte | Confianza ciega en el RNG del fabricante: claves del primer arranque predecibles si es defectuoso. Alternativa segura en QEMU: `virtio-rng` (`-device virtio-rng-pci`), sin tocar la cmdline |
| `nowatchdog` / `nmi_watchdog=0` (nmi solo x86) | Solo medición | **[E]** muy bajo (timers periódicos en TCG) | Sin detección de cuelgues del kernel: un hang queda mudo. En producción es justo lo contrario de lo que se quiere |
| `kfence.sample_interval=0` | Medición; candidato a config propia | **[E]** bajo: KFENCE va compilado (`=y`) y muestrea asignaciones cada 100 ms por defecto | Pierde detección de use-after-free/OOB en runtime. En producción, si se quiere el ahorro, mejor no compilarlo que desactivarlo por cmdline |
| `slub_debug=-` | Medición | **[E]** bajo; `SLUB_DEBUG=y` compilado, sin flags de debug activos el coste ya es mínimo | Sin chequeos de heap. Igual que KFENCE: es decisión de config, no de cmdline |
| `preempt=none` | Solo medición | **[E]** muy bajo en boot monohilo (`PREEMPT_DYNAMIC` lo permite) | Latencia e interactividad peores; con shell interactiva puede notarse. No es un flag de arranque, es de planificación |
| `lpj=1494834` (x86) | **No** | 0: la calibración ya se salta usando la frecuencia del timer | Valor frágil ante cambio de `-cpu`/frecuencia; delays incorrectos si no coincide |
| `nomodeset` | Solo si hay GPU no usada | Evita probe KMS si QEMU presenta VGA/virtio-gpu; con `-display none` y sin GPU, inerte | Sin gráfico real. En ISO/bare metal con pantalla es decisión de producto |
| `earlyprintk`/`earlycon`, `printk.time=1`, `ignore_loglevel` | Solo depuración | Negativo (más caracteres por serie) | Doble salida; fuga de información temprana |
| `ipv6.disable=1` | Solo si el producto es IPv4-only | **[E]** bajo (initcall IPv6 compilado `=y`); reduce superficie de red | Rompe cualquier uso IPv6 futuro; es decisión de producto/seguridad, no micro-optimización |
| `i8042.nokbd/noaux`, `usbcore.nousb`, `scsi_mod.scan=none`, `pci=noaer`, `pcie_ports=off` | Experimento, no defecto | **[E]** bajo y dependiente de la máquina QEMU (i440FX vs q35 vs virt); USB/SCSI/ATA son `=m` y no se cargan si el init no los pide, así que parte ya está ahorrado | Rompe teclado PS/2, USB, escaneo de discos o hotplug/AER PCIe según el caso. Solo con A/B que demuestre ganancia y anotando la pérdida |
| `acpi=off`, `noapic`, `nolapic`, `nosmp`/`maxcpus=1`, `numa=off`, `hpet=disable`, `clocksource=` forzado | **No** | Con 1 vCPU y sin NUMA ya no hay casi nada que ahorrar; ACPI/HPET se usan (IRQ, calibración TSC, poweroff) | Rompen IRQ, gestión de energía, apagado y tiempo. El resultado dejaría de representar al sistema real |
| `nokaslr`, `nosmep`, `nosmap`, `pti=off`, `selinux=0`/`apparmor=0`, `lockdown=none`, `module.sig_enforce=0`, `sysrq_always_enabled`, `init=/bin/sh`, `single` | **Nunca** como optimización | Irrelevante | Quitan protecciones de memoria/LSM/firma o dan shell root. Además SELinux/AppArmor ni están en el LSM de esta config: serían flags inertes que ensucian `/proc/cmdline` y el entorno del init |
| `root=`, `rootwait`, `ip=dhcp`, `net.ifnames=0`, `modules=`/`modloop=`/`apkovl=` | No aplican | — | Rootfs = initramfs: no hay raíz en disco. `ip=dhcp` añadiría espera y superficie de red antes de userspace. `modules=` etc. los interpreta el `/init` stock de Alpine, no el kernel ni nuestro init Rust: inertes aquí |
| `initcall_blacklist=`, `log_buf_len=` menor, `printk.devkmsg=off` | No por defecto | **[E]** blacklist: potencialmente lo mayor de la cmdline, pero frágil | Blacklist rompe con cada actualización de kernel y puede saltarse inicialización de seguridad sin avisar. `log_buf_len` ahorra RAM (128 KB con `LOG_BUF_SHIFT=17`), no tiempo, y pierde logs de depuración |

Resumen de impacto cmdline: lo ya aplicado (`quiet`, consola única,
`rdinit`) captura casi todo lo seguro: **[M]** ~0,1 s wall en x86. El
perfil extremo completo probablemente añada **[E]** otros 0–0,2 s wall en
TCG (a demostrar, §5), a cambio de perder mitigaciones, entropía
confiable, watchdog y chequeos de heap. No es el camino a un arranque
"instantáneo": el grueso es descompresión del kernel (13/11 MB gzip),
initcalls de 1.628 opciones `=y` y sondeo ACPI/PCI, todo emulado por TCG.

## 3. Diferencias x86_64 vs aarch64

- Consola: `ttyS0,115200n8` (8250) vs `ttyAMA0` (PL011 de `virt`; el baud
  es nominal en QEMU). Si se añade `console=tty0` para pantalla, va
  **después** si la pantalla debe ser `/dev/console`, sabiendo que fbcon
  encarece cada `printk`.
- `tsc=reliable`, `nmi_watchdog=0`, `lpj=`, `earlyprintk=serial,…` son
  x86; en aarch64: `earlycon` para depurar y nada de TSC.
- `mitigations=off` existe en ambas, con mitigaciones distintas detrás;
  el riesgo es el mismo.
- aarch64 Alpine `virt` no trae `CONFIG_RANDOMIZE_BASE`: no hay KASLR que
  desactivar (ni que perder); si se compila kernel propio aarch64,
  activarlo es ganancia de seguridad, no de velocidad.
- La máquina importa tanto como la cmdline: i440FX (defecto) vs q35 vs
  `microvm` (ya probada: no llegó al prompt) en x86; `virt` + `cortex-a57`
  en aarch64. Fijar `-machine`/`-cpu` en toda medición y no mezclar series.

## 4. ¿Compilar kernel propio en esta VM? Viable con alcance pequeño

Recursos observados al inspeccionar (2026-12-07): 4 vCPU visibles
(AMD EPYC, compartidas; cuota efectiva menor), 7,8 GiB RAM totales con
solo ~0,68 GiB disponibles en ese momento (otros agentes trabajando),
1 GiB swap, 148 GiB de disco libres, **sin `/dev/kvm`**. Toolchain:
gcc 13.3 y make presentes, `libssl-dev` presente; **faltan** `bc`,
`bison`, `flex`, `pahole` (dwarves), `libelf-dev`, clang y el cross-gcc
aarch64. `qemu-system-aarch64` presente; `qemu-system-x86_64` no estaba
en el PATH al inspeccionar (las mediciones previas sí lo usaron: verificar
antes de medir).

Estimaciones **[E]** (sin compilar nada, como pedía la tarea):

| Alcance | Tiempo aprox. | RAM/disco | Veredicto |
|---|---|---|---|
| Config Alpine `virt` completa (1.628 `=y` + 874 `=m`, ambas arch) | 1–3 h+ por arch con la cuota actual; aarch64 exige cross-toolchain | Árbol+build 10–20 GB; varios GB RAM con `-j4` | **No**: pesado, y reproduce lo que Alpine ya firma y parchea |
| Kernel mínimo propio x86_64 (defconfig recortado/`tinyconfig`+lo necesario: serie 8250, ACPI/PCI, initramfs gzip/zstd, tmpfs/devtmpfs, sin módulos o casi) | 5–20 min el bzImage | 2–5 GB disco; `-j2` para no OOM con la RAM disponible observada | **Viable** como experimento |
| Ídem aarch64 (cross, PL011, GIC, PSCI, virtio) | 5–20 min tras instalar cross-gcc | Similar | Viable, mismo coste de mantenimiento |

Qué se ganaría **[E]**: imagen de ~3–6 MB frente a 13/11 MB (menos
descompresión en TCG), menos initcalls (fuera KFENCE, SLUB_DEBUG, BTF,
audit si no se usa, subsistemas no usados), `NR_CPUS` 4096→4/8 en aarch64,
`HZ` ajustado, cmdline embebida (`CONFIG_CMDLINE`+override) y, en aarch64,
KASLR. Impacto plausible: 10–30 % del tiempo guest en TCG, a demostrar
con A/B; en KVM/bare metal el porcentaje sería menor. Es la única vía con
ganancia grande, pero no es gratis:

- **Mantenimiento y seguridad**: kernel propio = parchear CVEs, auditar
  config de endurecimiento y firmar módulos nosotros; Alpine deja de
  hacerlo. Sin un proceso de actualización, un kernel mínimo envejecido
  es peor que el `linux-virt` al día.
- **Compatibilidad**: cada driver que se quite es hardware que deja de
  arrancar (el `virt` ya es justo para bare metal: sin Wi-Fi/GPU/NIC de
  consumo, ver `01-kernel.md`).
- Recomendación: primero exprimir cmdline + QEMU (§1–2, §5) y solo
  compilar si el objetivo numérico lo exige; si se compila, x86_64
  mínimo primero, `-j2`, sin módulos, config versionada junto al
  artefacto y diff de endurecimiento contra la config Alpine.

## 5. Protocolo A/B para validar cualquier flag

1. Un flag cada vez sobre §1.1, series entrelazadas (A/B/A/B), ≥10
   corridas por variante tras 1 warmup, mismo `-machine`/`-cpu`/`-m`/
   `-smp`, `-accel tcg` explícito, `-nic none`, `-display none
   -monitor none -serial file:… -no-reboot`.
2. Medir wall spawn→prompt y uptime guest; reportar mediana y dispersión,
   no el mínimo. Con σ≈0,1 s, diferencias <0,1 s necesitan más corridas.
3. Verificar efecto real, no asumirlo: `/proc/cmdline` en el guest,
   `/sys/devices/system/cpu/vulnerabilities/*` para mitigaciones,
   `current_clocksource` para TSC, y que el flag no sea desconocido
   (los desconocidos pasan al init como argumentos/entorno).
4. Anotar la cmdline exacta junto a cada número. Ningún número del perfil
   §1.2 se presenta como rendimiento de producción.

## Referencias

- Artefactos y logs locales citados en §0 (`AEGIS-OS/artifacts`,
  `logs/boot-measure/`, `docs/pruebas.md`, `docs/research/01-kernel.md`,
  `08-cmdline.md`).
- Kernel: `Documentation/admin-guide/kernel-parameters.txt` (fuente
  autoritativa de cada parámetro).
