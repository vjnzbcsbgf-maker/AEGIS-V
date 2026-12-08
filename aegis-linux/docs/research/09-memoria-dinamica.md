# 09 — Memoria y CPU dinámicas (AEGIS-LINUX / AEGIS-QEMU)

Rol 9/15. Diseño, no implementación: este documento no cambia código de
AEGIS-OS ni de AEGIS-QEMU. Como Mario **no especificó** CPU/RAM objetivo,
la regla central es: **ningún tamaño queda grabado en la imagen**; todo se
decide al lanzar, con perfiles, override explícito y límites validados.

## 1. Estado inspeccionado (2026-12-07)

### AEGIS-OS (Linux real en QEMU)

- RAM/CPU fijos en la documentación: x86-64 `-m 256M -smp 1`, aarch64
  `-m 512M -smp 1`, ISO `-m 256M` (`AEGIS-OS/README.md`).
- Los scripts ya aceptan parámetros, con defaults distintos:
  `scripts/test-shell.py` → `--memory 256M --smp 1`;
  `scripts/measure-boot.py` → `--memory 512M --smp 1`. Es decir, la
  configurabilidad existe en el harness, pero no hay una política común
  ni validación contra los recursos del host.
- `docs/research/10-qemu.md` registró un host justo (7,8 GiB totales,
  ~1,2 GiB disponibles en ese momento) y recomendó 256 MB por VM,
  512 MB máximo, 1 vCPU, una instancia a la vez. Al inspeccionar para
  este documento el host seguía justo (~0,7 GiB disponibles, 4 CPU):
  cualquier perfil "amplio" debe comprobar `MemAvailable` antes de
  lanzar, no asumirlo.
- Initramfs: 1.423.949 B comprimido / 2.578.432 B sin comprimir
  (x86-64) y 1.411.982 / 2.469.376 B (aarch64). El rootfs completo
  desempaquetado ocupa ~2,5 MiB de RAM: es pequeño frente a 256 MiB,
  pero debe entrar en la fórmula de tamaño mínimo (§3).
- `aegis-init` monta tmpfs en `/dev/shm`, `/run` y `/tmp` **sin `size=`**
  (`staging/crates/aegis-init/src/main.rs`, `mount_all()`). Sin `size=`,
  cada tmpfs tiene como límite por defecto el 50 % de la RAM física:
  tres montajes = hasta 150 % de RAM prometida. No se reserva nada al
  montar (tmpfs crece bajo demanda), pero un proceso que llene `/tmp`
  puede llevar al guest a OOM en vez de recibir `ENOSPC`. Es el hueco
  más importante a cerrar (§5).
- No hay evidencia en el repo de `CONFIG_VIRTIO_BALLOON` en el kernel
  Alpine `linux-virt` usado, ni QEMU estaba en el `PATH` al inspeccionar
  (`qemu-system-x86_64: command not found`). Balloon queda por tanto
  como diseño condicionado a verificar el config del kernel (§4).

### AEGIS-QEMU (VM propia, bytecode AEGIS)

- `GuestMemory` es un `Vec<u8>` plano, inicializado a cero de forma
  inmediata: `vec![0; len]` (`src/memory.rs`). Accesos con bounds-check
  total y semántica atómica: un store parcialmente fuera de rango no
  escribe nada. Esa semántica hay que preservarla en cualquier rediseño.
- El tamaño se pasa a `Vm::new(program, mem_bytes)`, pero los call-sites
  lo fijan a mano: 4096 B en benchmarks/tests, 65536 B para shell/OS
  (`src/main.rs`). La shell guest exige ≥ `0x20a0` B (`src/guest.rs`).
  No hay flag CLI ni crecimiento: si el guest toca fuera, es fault.
- Snapshot/plantilla (`src/snapshot.rs`): `VmTemplate::clone_launch`
  copia la imagen completa, coste O(`mem_bytes` + programa); el pool
  (`VmPool`/`reset_vm`) reutiliza buffers y sobrescribe. El propio
  código declara: *"No hay copy-on-write ni memoria compartida entre
  VMs (sin dependencias ni `mmap` no se puede hacer en Rust seguro)"*.
  Esa afirmación es cierta para un `Vec<u8>` plano, pero **no** para
  memoria paginada con `Arc` de la std (§6.3): ahí sí hay COW en Rust
  seguro sin dependencias.
- Los motores rápidos asumen memoria plana contigua: `threaded.rs` y
  los JIT reciben un slice mutable y comprueban límites sobre él. Un
  backend paginado no puede sustituir al plano sin tocar esos motores
  (§6.4).

## 2. Principios

1. **La imagen es agnóstica**: el mismo kernel+initramfs arranca con
   cualquier RAM/CPU dentro de los límites; el init dimensiona tmpfs y
   cgroups desde `/proc/meminfo` en tiempo de arranque, no desde
   constantes de build.
2. **Override explícito manda**: flag/entorno del usuario > perfil >
   autodetección. Lo elegido se imprime en el log de lanzamiento y en
   el banner del guest (RAM total, vCPU online) para que cada medición
   sea reproducible.
3. **Validar antes de lanzar, fallar cerrado**: RAM fuera de rango,
   vCPU > CPU del host o RAM > `MemAvailable` − reserva del host ⇒
   error claro, no un QEMU que entra en swap/OOM del host.
4. **Dinámico ≠ mágico**: hay tres niveles, en orden de coste:
   (a) elegir tamaño al lanzar (`-m`/`-smp`), (b) ajustar en caliente
   con balloon/online-offline de CPU, (c) hotplug real
   (virtio-mem/pc-dimm). Se implementa (a) ya, (b) si el kernel lo
   soporta, (c) solo si aparece una necesidad medida.
5. **No contaminar mediciones**: balloon y hotplug quedan fuera del
   perfil de medición de arranque; un número medido con balloon activo
   no es comparable con uno sin él.

## 3. QEMU: `-m` y `-smp` configurables

### 3.1 Perfiles

| Perfil | RAM | vCPU | Uso | Estado |
|---|---:|---:|---|---|
| `minimo` | 128 MiB | 1 | Candidato a suelo; solo SeaBIOS probado a 128 MB, **no** el arranque completo | Por probar (§7) |
| `estandar` | 256 MiB (x86-64) / 512 MiB (aarch64) | 1 | Default actual del README | Probado |
| `amplio` | 512 MiB | 2 | Trabajo interactivo, compilar en guest, balloon | Por probar (§7) |
| `auto` | ver fórmula | ver fórmula | Host desconocido (Uno Q, portátil) | Diseño |

Fórmula `auto` (host Linux; en la Uno Q: 4 núcleos, 3,6 GiB):

```text
ram_guest  = clamp( MemAvailable_host / 4 , 256 MiB , 1024 MiB )
             redondeado a múltiplo de 64 MiB
vcpu       = clamp( nproc_host - 1 , 1 , 4 )     # dejar 1 CPU al host
reserva    = nunca lanzar si ram_guest > MemAvailable - 512 MiB
```

En TCG (sin KVM, caso actual) más vCPU no siempre acelera: cada vCPU es
un hilo emulado compitiendo por las CPU del host; `-accel tcg,thread=multi`
(MTTCG) ayuda solo si el guest realmente paraleliza. Por eso `amplio`
sube a 2, no a "todas".

### 3.2 Interfaz del lanzador

Un único punto de entrada (script o flags de los existentes) con la
misma semántica en `test-shell.py` y `measure-boot.py` — hoy difieren
en el default (256 vs 512) y eso debe unificarse en `estandar`:

```sh
AEGIS_RAM=512M AEGIS_CPUS=2 ./run.sh        # override explícito
./run.sh --profile amplio                   # perfil
./run.sh --profile auto                     # autodetección
```

Validación: `AEGIS_RAM` con sufijo `M`/`G`, 128 MiB ≤ RAM ≤ 4096 MiB;
`1 ≤ AEGIS_CPUS ≤ nproc`; aviso (no error) si RAM > 512 MiB en el host
compartido actual. El comando resultante, plantilla:

```sh
qemu-system-x86_64 -machine q35,accel=tcg,thread=multi \
  -m "$RAM" -smp "$CPUS" -nic none \
  -kernel artifacts/x86_64/vmlinuz-virt \
  -initrd artifacts/x86_64/initramfs.cpio.gz \
  -append 'console=ttyS0,115200 panic=-1 rdinit=/init quiet loglevel=3' \
  -display none -monitor none -serial stdio -no-reboot
```

### 3.3 CPU dinámica en caliente (opcional, fase 2)

- Declarar techo al lanzar: `-smp 2,maxcpus=4` y añadir vCPU con QMP
  `device_add` (`host-x86_64-cpu` en q35). En aarch64 `virt` el hotplug
  de CPU es mucho más limitado; no prometer paridad entre arquitecturas.
- Alternativa barata sin hotplug: arrancar con el máximo y apagar
  núcleos desde el guest (`echo 0 > /sys/devices/system/cpu/cpuN/online`)
  o limitar con `maxcpus=N` en la cmdline. Sirve para medir escalado
  sin relanzar QEMU.
- Requisito guest: `CONFIG_HOTPLUG_CPU` para online/offline; verificar
  en el config antes de diseñar sobre ello, igual que balloon.

## 4. Balloon (virtio-balloon)

Qué es: un dispositivo cooperativo; el host pide al driver guest que
"infle" el balloon (retenga páginas) para devolver RAM al host, o que
lo desinfle para recuperarla. No cambia el `-m` declarado: cambia la
RAM efectivamente disponible dentro del guest.

### 4.1 Requisitos previos (verificar, no asumir)

```sh
# dentro del guest o sobre el config del kernel Alpine linux-virt
zgrep -E 'CONFIG_VIRTIO(_PCI|_BALLOON)=' /proc/config.gz   # o config-virt
```

- `CONFIG_VIRTIO_BALLOON=y` (o `=m` + módulo en el initramfs, peor) y
  `CONFIG_VIRTIO_PCI=y` en q35 (`VIRTIO_MMIO` si se pasa a microvm).
- QEMU con el dispositivo: `-device virtio-balloon-pci,free-page-reporting=on,deflate-on-oom=on`
  y canal de control QMP (`-qmp unix:...,server,nowait`) — hoy los
  lanzamientos usan `-monitor none`, así que balloon exige añadir QMP.
- `free-page-reporting=on`: el guest reporta páginas libres y el host
  las descarta sin inflar el balloon; es la mitad del beneficio con
  cero riesgo de presión de memoria. `deflate-on-oom=on`: si el guest
  entra en OOM, el balloon se desinfla solo antes de matar procesos.

### 4.2 Política propuesta

- Solo en sesiones largas/interactivas, **nunca** en medición de arranque.
- Arrancar a RAM completa (`-m 512M`), objetivo inicial 512 MiB;
  inflar en pasos de 64 MiB vía QMP `balloon` con suelo de 256 MiB
  (el perfil `estandar` probado). Nunca por debajo del suelo: por
  debajo, tmpfs + rootfs en RAM compiten y el OOM killer decide.
- Observar con QMP `query-balloon` y, si se activa el polling de stats
  del dispositivo, la memoria libre guest; sin agente guest no hay
  política automática fiable: el ajuste lo pide el operador o un
  umbral simple sobre `MemAvailable` leído por serie/`free`.
- Interacción con tmpfs: las páginas de tmpfs son memoria del guest
  como cualquier otra; inflar el balloon con `/tmp` lleno fuerza
  reclaim/OOM. Por eso los topes de tmpfs de §5 son requisito previo
  de balloon, no un extra.
- Alternativa fase 3 si balloon se queda corto: **virtio-mem**
  (`-object memory-backend-ram,size=1G,id=mem -machine memory-backend=mem
  -device virtio-mem-pci,memdev=mem,requested-size=...`) o DIMMs
  hotplug (`-m 512M,maxmem=2G,slots=2` + `pc-dimm`). Cambian la RAM
  *visible* (`MemTotal`) en caliente, a cambio de exigir
  `CONFIG_MEMORY_HOTPLUG`/`CONFIG_VIRTIO_MEM` y más complejidad de
  lanzamiento. No se recomienda hasta que balloon demuestre no bastar.

## 5. Initramfs y tmpfs: dimensionado

El rootfs vive en RAM (initramfs desempaquetado, ~2,5 MiB) y no se
libera nunca (es la raíz). Sobre eso, `aegis-init` debe montar tmpfs
con topes derivados de la RAM real detectada:

```text
/run      size = min(16 MiB, RAM/16)    mode=0755 nosuid nodev
/dev/shm  size = min(32 MiB, RAM/8)     mode=1777 nosuid nodev noexec
/tmp      size = min(64 MiB, RAM/4)     mode=1777 nosuid nodev noexec
          suma de topes ≤ ~37 % de RAM en el peor caso (256 MiB)
```

| RAM guest | `/run` | `/dev/shm` | `/tmp` | Suma |
|---:|---:|---:|---:|---:|
| 128 MiB | 8 MiB | 16 MiB | 32 MiB | 56 MiB |
| 256 MiB | 16 MiB | 32 MiB | 64 MiB | 112 MiB |
| 512 MiB | 16 MiB | 32 MiB | 64 MiB | 112 MiB |
| 1024 MiB | 16 MiB | 32 MiB | 64 MiB | 112 MiB |

Notas de diseño:

- Los topes son **límites, no reservas**: tmpfs solo consume lo que se
  escribe. El objetivo es que llenar `/tmp` dé `ENOSPC`, no OOM.
- `noexec` en `/tmp` y `/dev/shm`: hoy no está; si algún flujo legítimo
  ejecuta desde `/tmp`, se documenta y se exceptúa, no se quita en
  silencio. `/run` sin `noexec` por si algún servicio futuro lo necesita.
- Implementación en el init: montar `proc` primero, leer `MemTotal` de
  `/proc/meminfo` (o `sysinfo(2)`), calcular y pasar `size=<bytes>` en
  los datos de `mount(2)`. Override por cmdline propia, p. ej.
  `aegis.tmp=128M`, parseada por el init (parámetro desconocido para el
  kernel, llega al init; ver doc 08 de AEGIS-OS sobre cmdline).
- Redimensionar en caliente: `mount -o remount,size=N /tmp`. Crecer es
  seguro; encoger por debajo de lo usado falla — el init/la shell deben
  tratar ese error como "no se pudo", no como fatal.
- Complemento: cgroup2 ya se monta; un `memory.max` para la shell y sus
  hijos (p. ej. 75 % de RAM) acota un proceso desbocado sin tocar tmpfs.
  Opcional, fase 2.
- Suelo de RAM del sistema: kernel + rootfs (~2,5 MiB) + tmpfs usados +
  shell/utils. El perfil `minimo` de 128 MiB es plausible pero **no
  está probado**; §7 lo convierte en prueba, no en afirmación.

## 6. AEGIS-QEMU: memoria guest que crece y snapshot COW

### 6.1 Configuración en vez de constantes

```rust
pub struct MemConfig {
    pub initial_bytes: usize,  // p. ej. 64 KiB para la shell (hoy fijo)
    pub max_bytes: usize,      // techo duro; tocar más allá = fault
    pub page_bytes: usize,     // 4096 por defecto
}
```

CLI: `--mem 64K --mem-max 16M`, con validación (potencias/múltiplos de
página, `initial ≤ max`, techo absoluto para no agotar el host).
`Vm::new` conserva su firma actual como atajo (`max = initial`, sin
crecimiento) para no romper tests ni benchmarks existentes.

### 6.2 Crecimiento bajo demanda (backend paginado)

Semántica propuesta, conservadora:

- Hay un **límite comprometido** (`committed`, arranca en `initial`) y
  un **techo** (`max`). Leer/escribir dentro de `committed` funciona
  como hoy. Un acceso que cruza `committed` pero cabe en `max` **crece**
  `committed` hasta la siguiente página (o bloque de crecimiento, p.
  ej. duplicar hasta 1 MiB y luego pasos de 1 MiB) y se completa.
  Un acceso más allá de `max` es fault, con la atomicidad actual: un
  `store64` a caballo del techo no escribe ningún byte.
- Crecimiento solo por acceso es cómodo pero implícito; se añade
  también API explícita `grow_to(bytes) -> Result<_, MemError>` para
  que el host (y en el futuro una `ecall` de tipo `sbrk`/`mmap` guest,
  si la ISA la gana) pida memoria de forma auditable. Si algún día hay
  capabilities sobre memoria, crecer debe exigir capability: el techo
  `max` lo fija el host al crear la VM, nunca el guest.
- Estructura: directorio de páginas
  `Vec<Option<Arc<Page>>>` con `Page = [u8; 4096]`, dimensionado
  `max/page` entradas (16 MiB ⇒ 4096 entradas, trivial). Página ausente
  = página de ceros compartida al leer; se materializa al escribir
  (demand-zero). Así, declarar `max=16M` cuesta kilobytes, no 16 MiB
  de ceros como el `vec![0; len]` actual.
- Accesos que cruzan página (un `load64`/`store64` no alineado a
  caballo de dos páginas) se resuelven byte a byte o con copia temporal
  de 8 B: correcto primero, rápido después; el caso común (dentro de
  una página) va directo.
- Aritmética comprobada en todo: `addr + 8` cerca de `u64::MAX`,
  `max` no múltiplo de página, crecimiento que desborda `usize` en
  32 bits. Mismo estilo que el `checked_sub` actual de `memory.rs`.

### 6.3 Snapshot COW con `Arc` (Rust seguro, sin dependencias)

- La plantilla (`VmTemplate`) guarda sus páginas como `Arc<Page>`
  inmutables. `clone_launch` copia solo el **directorio** (punteros
  `Arc`), no los bytes: coste O(nº de páginas), no O(`mem_bytes`).
  Con 64 KiB son 16 punteros; con 16 MiB, 4096 punteros frente a
  copiar 16 MiB.
- Al escribir una página compartida, `Arc::make_mut` la copia solo si
  hay otro dueño (COW clásico). Páginas nunca escritas se comparten
  entre todas las VMs lanzadas de la plantilla y con la plantilla.
- Bitmap de páginas sucias por VM: el reset del pool deja de
  sobrescribir toda la memoria y pasa a **restaurar el directorio**
  desde la plantilla y soltar las páginas privadas sucias: coste
  O(páginas sucias), no O(`mem_bytes`). Esto ataca directamente el
  coste lineal que `snapshot.rs` documenta hoy para el pool.
- Seguridad: una página compartida jamás se escribe in situ
  (`make_mut` lo garantiza); al soltar páginas privadas del inquilino
  anterior se liberan sin copiarlas a la plantilla. El scrub actual
  (sobrescribir antes de reutilizar) se sustituye por "soltar y
  re-apuntar a la plantilla", que es aislamiento lógico equivalente o
  mejor; el borrado forense sigue sin prometerse, como hoy. La
  revocación de capabilities y el avance de generación del reset no
  cambian.
- Alternativa `mmap` (fase 3, solo si se mide necesidad): `memfd` +
  `mmap(MAP_PRIVATE)` da COW del kernel y páginas demand-zero gratis,
  y el proyecto ya usa `mmap` por syscall directa en los JIT. A cambio:
  `unsafe`, diferencias x86-64/aarch64 y gestión de fds. El diseño
  paginado con `Arc` consigue lo mismo en seguro; `mmap` solo ganaría
  si el directorio de páginas resultara ser el cuello de botella medido.

### 6.4 Convivencia con los motores actuales

- **Ruta plana intacta**: memoria ≤ 64 KiB (shell, benchmarks, meta de
  lanzamiento rápido) sigue con `Vec<u8>` plano y pool actual. El
  backend paginado es para memoria grande o snapshots compartidos; no
  se regresa el camino caliente por una generalidad que no usa.
- Interfaz común mínima (`load64/store64/load8/store8/len/grow_to`)
  con dos implementaciones; en el intérprete, despacho por `enum` o
  genéricos monomorfizados, **no** `dyn Trait` en el bucle caliente.
- `threaded.rs` y JIT exigen slice contiguo: con backend paginado o se
  materializa una copia plana al entrar en esos motores (coste
  explícito y medido), o esos motores rechazan memoria paginada como
  hoy rechazan `ecall`. Nada de emular paginado dentro del JIT en v1.

## 7. Pruebas: dos configuraciones

Misma imagen, misma arquitectura (x86-64), solo cambian RAM/CPU.
Ningún resultado se afirma hasta correrlas; QEMU debe estar instalado
y el host con `MemAvailable` suficiente (una VM a la vez).

| | Config A `estandar` | Config B `amplio` |
|---|---|---|
| RAM / vCPU | 256 MiB / 1 | 512 MiB / 2 |
| Comando base | `test-shell.py --memory 256M --smp 1` | `test-shell.py --memory 512M --smp 2` |
| Extra | — | balloon (si §4.1 verifica) con QMP |

Comprobaciones en ambas, registrando valores reales en una tabla de
resultados (plantilla abajo, sin rellenar de antemano):

1. **Arranque**: llega al prompt `aegis#`; mediana de 5 arranques con
   `measure-boot.py --memory <RAM> --smp <N>` (1 warmup), anotando que
   es TCG sin KVM.
2. **RAM visible**: `cat /proc/meminfo` → `MemTotal` algo menor que
   `-m` (reservas del kernel/firmware); debe escalar ~×2 de A a B.
3. **CPU visible**: `nproc` / `grep -c processor /proc/cpuinfo` = 1 en
   A, 2 en B; en B, carga paralela simple (dos bucles) sin cuelgue.
4. **tmpfs acotado**: `df -h /run /dev/shm /tmp` muestra los topes de
   §5 (A: 16/32/64 MiB; B: mismos topes por el `min()`), y llenar
   `/tmp` hasta el tope produce `ENOSPC` con el sistema vivo y la
   shell respondiendo — no OOM ni panic.
5. **Balloon (solo B, si aplica)**: inflar 512→384→256 MiB por QMP;
   en cada paso `MemAvailable` guest baja y el RSS del proceso QEMU en
   el host baja; desinflar a 512 lo restaura; con `/tmp` lleno a su
   tope, inflar hasta el suelo de 256 MiB no mata la shell
   (`deflate-on-oom` como red).
6. **Host**: RSS de QEMU y `MemAvailable` del host antes/durante/después;
   al salir QEMU, la RAM vuelve (sin fugas del harness).

Aceptación: A y B arrancan a prompt, topes tmpfs exactos, `ENOSPC` sin
OOM, y B no tarda más que A en arrancar de forma significativa (si
tarda más con 2 vCPU en TCG, se documenta y `amplio` pasa a 1 vCPU con
más RAM: el dato manda).

Pruebas unitarias AEGIS-QEMU (cuando se implemente §6): crecer al tocar
más allá de `initial` y preservar datos; fault atómico más allá de
`max`; `load64`/`store64` cruzando página; dos VMs de una plantilla
escriben la misma página sin verse (COW); reset restaura la plantilla
tocando solo páginas sucias; `grow_to` con desbordamiento rechazado;
equivalencia plano vs paginado en los programas de test existentes.

Plantilla de resultados:

| Medida | A: 256 MiB/1 | B: 512 MiB/2 |
|---|---|---|
| Arranque a prompt, mediana (s, TCG) | | |
| `MemTotal` guest (MiB) | | |
| vCPU online | | |
| Topes `/run` `/dev/shm` `/tmp` (MiB) | | |
| Llenar `/tmp`: `ENOSPC` sin OOM (sí/no) | | |
| Balloon 512→256: RSS host antes/después | — | |
| Notas | | |

## 8. Riesgos y preguntas abiertas

- **Objetivo sin especificar**: si Mario quiere una RAM/CPU concretas
  (p. ej. igualar la Uno Q: 4 núcleos/3,6 GiB, o un mínimo agresivo),
  los perfiles se ajustan; el diseño no depende de ello.
- Balloon y hotplug dependen de `CONFIG_` del kernel Alpine que aún no
  se han verificado; si faltan, toca recompilar kernel o cargar módulo
  desde el initramfs, con su coste de arranque.
- En TCG, más vCPU puede empeorar el arranque; en KVM/bare metal la
  conclusión puede invertirse. No extrapolar entre aceleradores.
- `noexec` en `/tmp` puede romper flujos no inventariados; verificar
  antes de fijarlo.
- En AEGIS-QEMU, crecer por acceso implícito puede enmascarar bugs del
  guest (un puntero corrupto "crece" en vez de fallar): por eso el
  techo `max` es del host y, para depuración, debe existir un modo
  estricto `max = initial` (el comportamiento actual).
