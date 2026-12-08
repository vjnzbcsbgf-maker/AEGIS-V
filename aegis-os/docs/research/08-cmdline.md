# 08 — Parámetros de arranque del kernel (cmdline)

Alcance: AEGIS-OS sobre Alpine mínimo x86_64, consola serie, init propio en
Rust como PID 1 desde el initramfs, sin servicios por defecto. Se distinguen
tres perfiles que **no deben mezclarse**: medición en QEMU, producción en
bare metal y depuración. Varias optimizaciones de medición son inaceptables
en producción; la separación debe ser por imagen/perfil de build, no por
disciplina manual.

## 1. Cmdlines recomendadas (exactas)

### 1.1 QEMU — medición de arranque (desechable, sin secretos ni red)

```text
console=ttyS0,115200n8 rdinit=/init quiet loglevel=3 tsc=reliable mitigations=off random.trust_cpu=on audit=0 panic=-1
```

- Solo consola serie: sin `console=tty0` no hay scroll de framebuffer/VGA
  emulado contaminando la medición, y `/dev/console` es `ttyS0`.
- `panic=-1`: ante un panic reinicia de inmediato en vez de colgar el CI;
  combinado con `qemu -no-reboot`, QEMU termina y el fallo es visible.
- `mitigations=off`, `tsc=reliable`, `random.trust_cpu=on` y `audit=0` son
  atajos de medición (ver §4). Solo válidos en una VM desechable, sin
  secretos, sin red y sin código no confiable dentro del guest.
- `nomodeset` se omite a propósito: con `-display none` no hay GPU que
  modesetear. Si se mide con `-vga std`/virtio-gpu presente y la GPU no es
  lo medido, añadir `nomodeset` y anotarlo en el resultado.
- En QEMU la cmdline va con `-append "..."` **solo** en arranque directo
  (`-kernel`/`-initrd`); con firmware + disco, `-append` se ignora y manda
  el bootloader de la imagen.

### 1.2 Bare metal — producción (consola serie + pantalla)

```text
console=ttyS0,115200n8 console=tty0 rdinit=/init quiet loglevel=3 nomodeset mitigations=auto pti=on slab_nomerge randomize_kstack_offset=on vsyscall=none debugfs=off oops=panic panic=10
```

- El **último** `console=` es `/dev/console`: aquí la pantalla (`tty0`) es la
  consola principal y el serie recibe copia de los logs del kernel. Si el
  equipo es headless y el serie manda, invertir el orden. Si solo se usa una
  consola, quitar la otra: cada consola extra duplica el coste de cada
  `printk` (el scroll de fbcon en `tty0` es especialmente caro) y expone
  logs en un puerto más.
- Sin `tsc=reliable`, sin `random.trust_cpu=on`, sin `audit=0`: se deja la
  política por defecto del kernel/Alpine (ver §4).
- `mitigations=auto` es el default; se escribe explícito para que un auditor
  (y el propio init) pueda verificar la política en `/proc/cmdline`.
- `oops=panic panic=10`: un kernel corrupto no sigue corriendo; reinicia a
  los 10 s dejando ver el panic en consola. Riesgo aceptado: bucle de
  reinicios ante fallo persistente (preferible a operar corrupto en un
  appliance sin operador; si hay operador y se quiere preservar la pantalla,
  `panic=0`).
- Endurecimiento opcional, solo tras probarlo en el hardware destino
  (módulos firmados o ninguno, sin kexec ni depuración en caliente):

  ```text
  lockdown=confidentiality module.sig_enforce=1
  ```

  `lockdown=confidentiality` bloquea, entre otros, `/dev/mem`, kexec sin
  firmar y acceso a MSR; puede romper flujos legítimos de mantenimiento.
  `module.sig_enforce=1` impide cargar módulos sin firma: si el initramfs
  carga módulos de Alpine sin firmar para ese kernel, el arranque se queda
  sin drivers. No activar ninguno de los dos sin prueba en el equipo real.

### 1.3 Depuración (temporal, nunca en imagen de producción)

```text
console=tty0 console=ttyS0,115200n8 earlyprintk=serial,ttyS0,115200 rdinit=/init loglevel=7 printk.time=1 panic=0
```

Sin `quiet`, con timestamps y earlyprintk para ver fallos antes de que
exista la consola normal. `panic=0` congela la pantalla con el panic.
Quitar `nomodeset` si lo que se depura es precisamente la GPU/KMS.

### 1.4 Si se usa el initramfs stock de Alpine (sin Rust como PID 1 todavía)

`modules=`, `modloop=`, `apkovl=`, `alpine_repo=`, `pkgs=` **no son
parámetros del kernel**: los interpreta el script `/init` de Alpine
(initramfs-init). Si el init en Rust sustituye a ese script, esos parámetros
quedan inertes salvo que el init los parsee. Con el script stock y modloop,
la línea típica (ajustar módulos al hardware; cada módulo cargado cuesta
tiempo y superficie de ataque) es:

```text
modules=loop,squashfs,nvme,sd-mod,usb-storage,vfat,ext4 console=ttyS0,115200n8 console=tty0 quiet nomodeset
```

Con initramfs propio (Rust) y rootfs = initramfs no hacen falta `root=`,
`ro`/`rw` ni `rootwait`. Solo si el init hace `switch_root` a disco:
`root=UUID=<uuid> ro` y `rootwait` únicamente si el disco es USB/MMC lento
(`rootwait` espera para siempre si el dispositivo no aparece: cuelgue
silencioso en vez de panic).

## 2. Parámetro a parámetro

| Parámetro | QEMU medición | Bare metal | Efecto / coste | Riesgo |
|---|---|---|---|---|
| `console=ttyS0,115200n8` | Sí, única | Sí | Logs + `/dev/console` (si es la última) por serie 16550. 115200 es el máximo fiable en UART real; en QEMU el baud es emulado, pero el volumen de logs sigue costando | Expone logs (y SysRq si se activa) a quien tenga el puerto serie |
| `console=tty0` | No | Sí si hay pantalla | Copia de logs a la VT/fbcon; si va última, es `/dev/console` | Scroll de framebuffer lento; duplica coste de printk |
| `rdinit=/init` | Sí | Sí | Ejecuta `/init` del initramfs como PID 1 (es el default si existe `/init`; explícito = auditable). `init=` es para la raíz real, no usar ambos | Quien pueda editar la cmdline puede poner `rdinit=/bin/sh` → root. Ver §5 |
| `quiet` + `loglevel=3` | Sí | Sí | `quiet` baja el nivel de consola y `loglevel=3` (errores y peor) lo fija; juntos, redundantes a propósito. Menos printk = arranque más rápido, sobre todo por serie, y menos fuga de información en pantalla | Oculta avisos que anticipan fallos; para depurar, perfil §1.3 |
| `nomodeset` | Solo si hay GPU no medida | Sí (appliance sin GUI) | Impide KMS: no se sondea/configura la GPU, queda fbcon/efifb/VGA text. Ahorra el probe de drivers gráficos | Sin aceleración ni resolución nativa; rompe Wayland/GPU. Quitar si se necesita gráfico real |
| `tsc=reliable` | Sí | No por defecto | Marca el TSC fiable: salta la verificación de clocksource en runtime y los chequeos de estabilidad al arrancar | Si el TSC no es invariante/estable (hardware viejo, multisocket, migración), saltos de tiempo: timers, timeouts y orden de logs incorrectos. En bare metal solo con `constant_tsc`+`nonstop_tsc` verificados en `/proc/cpuinfo` y medición A/B |
| `mitigations=off` | Sí, VM desechable | **Nunca** | Desactiva mitigaciones de ejecución especulativa (Spectre, Meltdown, MDS, L1TF, Retbleed…). Ganancia dependiente de carga (syscalls/context switches), no de arranque en sí | Un proceso no confiable dentro del sistema puede leer memoria del kernel/otros procesos. En KVM el host sigue protegido por sus mitigaciones, pero el guest queda expuesto a su propio userspace |
| `mitigations=auto` | — | Sí (explícito) | Política por defecto según CPU. `mitigations=auto,nosmt` es la variante estricta: desactiva SMT, ~mitad de hilos | `nosmt`: coste de rendimiento grande; solo si se ejecuta código no confiable multi-tenant |
| `random.trust_cpu=on` | Sí | No por defecto | Acredita RDRAND/RDSEED como entropía plena: `getrandom()` no bloquea al principio (claves TLS, HashMap de Rust, etc.) | Confía ciegamente en el RNG del fabricante de la CPU. Si es defectuoso o está comprometido, las claves generadas al primer arranque son predecibles. En bare metal: dejar el default, sembrar desde TPM/bootloader, o `virtio-rng` en VM. Aceptable en producción solo si el modelo de amenaza confía en Intel/AMD y se necesita TLS inmediato |
| `audit=0` | Sí | Solo si no hay consumidor de audit | Desactiva el subsistema de auditoría del kernel: algo menos de overhead y de mensajes | Sin rastro forense de syscalls/eventos. Si nadie lee audit, el coste de dejarlo es pequeño; decidir por necesidad forense, no por velocidad |
| `panic=-1` / `panic=10` / `panic=0` | `-1` (con `-no-reboot`) | `10` | Segundos antes de reiniciar tras panic; `-1` inmediato, `0` nunca (cuelga) | `0` en producción = equipo muerto hasta intervención; `-1`/`10` ante fallo persistente = bucle de reinicios |
| `oops=panic` | Indiferente | Sí | Un oops se trata como panic (con `panic=10`, reinicia) en vez de seguir con el kernel corrupto | Un driver defectuoso convierte un fallo parcial en reinicio total (fail-fast deliberado) |
| `reboot=` | No | No por defecto | Fuerza el método de reinicio (`efi`, `pci`, `warm`, `cold`, `t`=triple fault…). El default ACPI/EFI suele funcionar | `reboot=t`/`force` es un reset bruto: sin apagado limpio de dispositivos. Solo fijarlo si en ese hardware concreto el reinicio normal se cuelga, y tras probarlo |
| `pti=on` | — | Sí | Page Table Isolation (Meltdown) forzado aunque la CPU se declare inmune | Coste en syscalls en CPUs afectadas; es el precio de la mitigación |
| `slab_nomerge` | — | Sí | No fusiona caches slab similares: dificulta explotación de heap | Algo más de memoria; coste despreciable |
| `randomize_kstack_offset=on` | — | Sí | Aleatoriza el offset de la pila del kernel en cada syscall | Coste despreciable |
| `vsyscall=none` | — | Sí | Elimina la página vsyscall heredada (superficie de ataque clásica) | Rompe binarios glibc muy antiguos; con musl/Rust no debería importar, verificar cualquier binario heredado |
| `debugfs=off` | — | Sí | No monta debugfs: menos fuga de información del kernel | Sin depuración/tracing vía debugfs en producción (deliberado) |
| `earlyprintk=serial,...` | Solo depuración | No | Salida serie desde muy temprano, antes de la consola normal | Doble salida y coste por carácter; solo §1.3 |
| `printk.time=1` | Solo depuración | No | Timestamp en cada línea de log: útil para medir fases | Más caracteres por serie = más lento |
| `lpj=<n>` | Opcional, mismo vCPU | No | Presetea `loops_per_jiffy` y salta su calibración (hasta ~250 ms/CPU en emulación). Leer el valor de un arranque previo en `dmesg` | Valor incorrecto = delays del kernel incorrectos. Frágil ante cambio de frecuencia/modelo de CPU; en bare metal no compensa |

## 3. Lo que la cmdline NO hace

- **No desactiva servicios.** Sin systemd/OpenRC y con Rust como PID 1, no
  arranca nada que el init no lance. Parámetros tipo `systemd.unit=`,
  `single`, `emergency` son inertes aquí (y peligrosos si algún día hay un
  init que los interprete: son vías a shell root).
- **No sustituye a la config del kernel.** Muchos parámetros se ignoran en
  silencio si el kernel no trae la opción compilada (`console=ttyS0` exige
  `CONFIG_SERIAL_8250_CONSOLE=y`, `mitigations=` exige
  `CONFIG_CPU_MITIGATIONS=y`, etc.). Verificar siempre con `/proc/cmdline`
  y el `dmesg` real, no asumir.
- **Parámetros desconocidos** se pasan al init como argumentos/entorno: el
  init en Rust debe ignorar lo que no reconozca y, en producción, **fallar
  cerrado** si detecta flags de medición (`mitigations=off`,
  `random.trust_cpu=on` en imagen de producción = error de despliegue).
- **Red**: sin servicios no va `ip=dhcp` (autoconfiguración del kernel:
  espera de DHCP + superficie de ataque de red antes de que exista
  userspace). Si el init necesita red, que la levante él, explícitamente.
  `net.ifnames=0` es opcional: sin udev los nombres ya son los del kernel.
- **Micro-ajustes de latencia** (`isolcpus=`, `nohz_full=`, `rcu_nocbs=`,
  `transparent_hugepage=`, `pcie_aspm=off`, `ipv6.disable=1`, `psi=0`) no
  aceleran el arranque; solo con carga y topología conocidas. No incluir
  por defecto.

## 4. Flags inseguros: lista negra y condicionales

Nunca en bare metal (y en QEMU solo si se indica):

| Flag | Riesgo |
|---|---|
| `mitigations=off`, `spectre_v2=off`, `pti=off`/`nopti`, `retbleed=off`, etc. | Ejecución especulativa sin mitigar: fuga de memoria entre procesos/kernel. Solo medición en VM desechable sin código no confiable |
| `nokaslr` | Desactiva la aleatorización del kernel: exploits con direcciones conocidas. Solo depuración |
| `nosmep`, `nosmap`, `noexec=off` | Quita protecciones de memoria supervisor/ejecución. Nunca |
| `selinux=0`, `apparmor=0`, `lockdown=none` | Desactiva LSM/endurecimiento. Nunca como "optimización" |
| `module.sig_enforce=0` | Permite módulos sin firmar. Nunca en producción |
| `rdinit=/bin/sh`, `init=/bin/sh`, `single`, `emergency` | Shell root sin autenticación. Solo rescate físico deliberado |
| `sysrq_always_enabled` | SysRq completo en consola (serie incluida): quien tenga el puerto controla la máquina |
| `acpi=off`, `noapic`, `nolapic`, `pci=off`, `nosmp`/`maxcpus=1` | "Aceleran" rompiendo gestión de energía, IRQ y SMP. En TCG monovCPU pueden servir para un experimento, pero el resultado no representa al sistema real |
| `intel_iommu=off`, `amd_iommu=off`, `iommu=off` | Sin protección DMA: un dispositivo (Thunderbolt, PCIe) puede leer/escribir RAM. En bare metal estricto, lo contrario: `intel_iommu=on` o `amd_iommu=on` según CPU, si hay puertos expuestos |
| `vsyscall=emulate` | Reactiva la superficie vsyscall heredada |
| `mce=ignore_ce` / ignorar errores de memoria | Oculta fallos de hardware; en estricto, `mce=0` (panic ante error incorregible) |
| `random.trust_cpu=on`, `random.trust_bootloader=on` | Condicional: confianza total en RNG de CPU/firmware. OK en QEMU; en bare metal solo con modelo de amenaza que lo acepte |
| `tsc=reliable`, `clocksource=tsc` forzado | Condicional: tiempo incorrecto si el TSC no es fiable. OK en QEMU/KVM; en bare metal verificar invarianza antes |
| `audit=0`, `debugfs=on` | Condicional: pérdida forense / fuga de info. `audit=0` solo sin necesidad forense; `debugfs=on` solo depuración |

## 5. La cmdline no es una frontera de confianza

Quien pueda editar la cmdline en el bootloader obtiene root
(`rdinit=/bin/sh`). La cmdline de producción debe ir **firmada y no
editable**: UKI (Unified Kernel Image) con la cmdline embebida en la sección
`.cmdline`, Secure Boot activo y, si el hardware lo permite, measured boot
con TPM. Alternativas más débiles: contraseña de bootloader (GRUB/syslinux)
y `CONFIG_CMDLINE` + `CONFIG_CMDLINE_OVERRIDE` compilados en el kernel.
Sin eso, cualquier endurecimiento de §1.2 es cosmético ante acceso físico
al menú de arranque. El puerto serie también es acceso físico: logs con
`loglevel=3` minimizan la fuga, y no debe haber getty/login en serie si no
hay autenticación real detrás.

## 6. Protocolo de medición (para que los números signifiquen algo)

1. Separar siempre **TCG vs KVM** y modelo de vCPU (`-cpu host` vs
   `qemu64`): los tiempos de TCG no extrapolan a bare metal, y
   `mitigations=off` apenas se nota en TCG pero sí en KVM/bare metal.
2. El init imprime como primera línea un timestamp monotónico
   (`clock_gettime(CLOCK_MONOTONIC)`) por serie; medir desde el lanzamiento
   de QEMU hasta esa línea, con `-serial file:... -display none -monitor none`
   (sin mux de monitor que añada ruido).
3. A/B de un flag cada vez, varias repeticiones, arranque frío y caliente
   por separado. Anotar la cmdline exacta junto a cada resultado
   (`cat /proc/cmdline` dentro del guest).
4. Verificar que cada flag tuvo efecto (`dmesg | grep -i "command line"`,
   mitigaciones en `/sys/devices/system/cpu/vulnerabilities/*`, clocksource
   en `/sys/devices/system/clocksource/clocksource0/current_clocksource`):
   un flag ignorado por falta de `CONFIG_` produce mediciones falsas.
5. Ningún número obtenido con el perfil §1.1 se presenta como rendimiento
   de producción: producción es §1.2, con mitigaciones y sin atajos de
   entropía/TSC.

## Referencias

- Kernel: `Documentation/admin-guide/kernel-parameters.txt` (fuente
  autoritativa de cada parámetro y sus valores).
- Alpine: initramfs-init y parámetros propios (`modules=`, `modloop=`,
  `apkovl=`) en la wiki de Alpine Linux (boot process / mkinitfs).
