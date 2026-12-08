# 10 — CPU dinámica: vCPU configurables, hotplug y scheduler

> Alcance: qué permite QEMU real **sin KVM** (TCG), qué limitaciones tiene el
> hotplug de vCPU, cuál es el estado real de **AEGIS-QEMU** (1 CPU guest) y una
> ruta honesta hacia multicore. Investigación del 2026-12-07. No se modificó
> código; la única prueba ejecutada fue contra el QEMU instalado en esta
> máquina (ver §7).

## Veredicto en corto

| Pregunta | Respuesta honesta |
|---|---|
| ¿QEMU sin KVM permite elegir nº de vCPU al arrancar? | **Sí.** `-smp N` funciona igual con TCG que con KVM; KVM no es requisito para SMP, solo para aceleración por hardware. |
| ¿Se pueden añadir vCPU en caliente sin KVM? | **Depende de la máquina guest, no del acelerador.** En x86 (`pc`/`q35`) el hotplug está maduro. En ARM `virt`, en el QEMU 8.2 probado aquí, **no**: `query-hotpluggable-cpus` devuelve `machine does not support hot-plugging CPUs` aunque `-smp 1,maxcpus=2` se acepta. |
| ¿Añadir vCPU crea capacidad de cómputo? | **No.** Una vCPU es un hilo más que el scheduler del host reparte entre los cores físicos que ya existen. Más vCPU que cores del host = contención, no velocidad. |
| ¿AEGIS-QEMU soporta multicore hoy? | **No.** Una sola CPU guest, sin SMP, sin atómicas, sin interrupciones ni IPI, sin flag de CPU en la CLI. Está declarado así en su README y se confirma en el código (§5). |
| ¿Ruta recomendada? | Primero SMP **estático y determinista** en un hilo (semántica correcta, sin speedup), después atómicas/fence/IPI en la ISA, y solo al final hilos host por vCPU. El hotplug, si llega, es la última fase y exige cooperación del guest. |

---

## 1. vCPU configurables en QEMU sin KVM

### 1.1 La opción `-smp`

Sintaxis (documentación de invocación de QEMU):

```
-smp [[cpus=]n][,maxcpus=max][,sockets=S][,dies=D][,clusters=C][,cores=K][,threads=T]
```

Reglas que importan:

- `cpus=n` (o el `n` a secas): vCPU **presentes al arrancar**.
- `maxcpus=max`: techo de vCPU que la máquina podrá tener **alguna vez**,
  incluidas las que se añadan por hotplug. Es una reserva hecha en el
  arranque: los slots, la topología y las tablas que ve el guest (ACPI/DT)
  se dimensionan con ese máximo. **No se puede ampliar después.**
- Si se omite uno de los dos, toma el valor del otro: `-smp 4` equivale a
  `cpus=4,maxcpus=4`, es decir, **sin margen para hotplug**.
- El producto de la topología debe ser igual a `maxcpus`:
  `sockets × dies × clusters × cores × threads = maxcpus`. Los valores
  omitidos se calculan; cada máquina soporta solo un subconjunto de niveles.
- Ambos valores tienen un límite superior que fija el tipo de máquina
  (p. ej. el PC x86 clásico documenta hasta 255 CPU). No es un límite de KVM.
- `-cpu modelo` es otra cosa: elige el modelo/features de cada vCPU, no la
  cantidad. Sin KVM el modelo es puramente emulado por TCG.

Ejemplos:

```sh
# ARM64, máquina virt, 2 vCPU fijas, sin KVM (relevante para Uno Q / A53)
qemu-system-aarch64 -machine virt -accel tcg,thread=multi \
  -cpu cortex-a53 -smp 2 -m 512

# x86_64, arranca con 2 y deja margen hasta 4 para hotplug
qemu-system-x86_64 -machine q35 -accel tcg,thread=multi \
  -smp cpus=2,maxcpus=4,sockets=1,cores=4,threads=1 -m 2048
```

### 1.2 Qué significa "sin KVM" para el SMP

Con `-accel tcg`, cada vCPU es código guest **traducido por software**
(TCG) y ejecutado en un hilo del proceso QEMU. No hay entrada/salida a un
hipervisor del kernel. Consecuencias:

- El coste por instrucción guest es mucho mayor que con KVM (traducción +
  emulación de dispositivos), así que el techo útil de vCPU lo pone antes el
  host: cada vCPU activa consume ~1 core físico de host haciendo emulación.
- La corrección del SMP (coherencia, atómicas guest, IPI emuladas) la
  garantiza TCG igual que con KVM; lo que cambia es la velocidad, no la
  semántica. Por eso `-smp` no exige KVM.
- En un host de 4 cores como la Uno Q, `-smp 4` en TCG ya satura la placa
  si el guest trabaja en paralelo de verdad, y deja sin aire al propio host
  (red, shell, el proceso QEMU). `-smp 2` es el punto sensato de partida
  para Linux guest emulado; 4 solo para cargas paralelas medidas.

### 1.3 Overcommit: permitido, no gratis

QEMU acepta más vCPU que cores físicos del host (incluso topologías
absurdas, p. ej. 16 sockets en un host de 2). Funcionalmente es válido:
cada vCPU es un hilo y el scheduler del host lo trata como tal. Pero si
varias vCPU quieren correr a la vez, se reparten los cores reales y cada
una avanza a fracción de velocidad. Peor: el guest no lo sabe, su scheduler
cree tener N procesadores plenos, y aparecen los clásicos problemas de
doble planificación — spinlocks guest cuyo dueño está desplanificado en el
host, IPI/TLB shootdowns que esperan a vCPU que no están corriendo,
latencias erráticas. La literatura de virtualización lo documenta como
degradación real de aplicaciones paralelas cuando las vCPU superan a las
pCPU disponibles, no como detalle teórico.

Regla práctica: **vCPU ≤ cores físicos que estés dispuesto a ceder**, y
reservar algo para el host. En TCG, además, cada vCPU "cuesta" más host
que en KVM, así que el margen debe ser mayor.

---

## 2. Scheduler: quién decide qué corre dónde

Hay tres planificadores en juego y conviene no confundirlos:

1. **Scheduler del host** (Linux): planifica los hilos del proceso QEMU
   sobre los cores físicos. Es el que manda en última instancia.
2. **Modelo de hilos de QEMU/TCG**: cómo se reparten las vCPU entre hilos.
3. **Scheduler del guest** (p. ej. Linux dentro de la VM): reparte sus
   procesos entre las vCPU que cree tener. No ve al host.

### 2.1 MTTCG: un hilo por vCPU (defecto cuando se puede)

TCG moderno es *multi-threaded* (MTTCG): **cada vCPU corre en su propio
hilo** de usuario, en paralelo real sobre cores distintos del host. Está
activado por defecto en las combinaciones guest/host cuyo modelo de memoria
lo permite y cuyo frontend ha hecho el trabajo de soporte. Se controla con:

```sh
-accel tcg,thread=multi   # un hilo por vCPU (defecto si el target lo soporta)
-accel tcg,thread=single  # un solo hilo para todas las vCPU
```

Detalles que importan:

- Incluso en modo multi, el acceso a dispositivos emulados se serializa en
  gran parte con el mutex global de QEMU (el histórico *Big QEMU Lock*,
  BQL): el código guest puro corre en paralelo, la E/S emulada se turna.
  Un guest con mucha E/S no escala linealmente con las vCPU.
- La sincronización entre vCPU (atómicas, barreras, invalidaciones de TLB)
  la emula TCG con mecanismos propios (p. ej. trabajo asíncrono sobre la
  vCPU destino para que vea un estado coherente). Es correcta, pero no
  gratuita, y en TCG cuesta más que en hardware.

### 2.2 Round-robin de un hilo: `thread=single` e `icount`

El modelo original de TCG era **un solo hilo** que ejecutaba las vCPU por
turnos (round-robin). Sigue existiendo como *fallback*:

- forzado con `-accel tcg,thread=single`,
- automáticamente con `-icount` (modo determinista por conteo de
  instrucciones, usado para depuración reproducible y record/replay),
- en combinaciones guest/host no soportadas por MTTCG.

En este modo **no hay paralelismo real**: N vCPU se reparten un core de
host. Es útil para determinismo y para depurar, y es exactamente el modelo
que AEGIS-QEMU debería copiar en su primera fase multicore (§6), porque
hace la semántica SMP comprobable sin carreras del host.

### 2.3 Afinidad, pinning y cuotas: fuera de QEMU

QEMU por sí solo no fija vCPU a cores físicos; eso lo hacen capas externas:
`taskset`/afinidad del proceso, cgroups (cuotas de CPU), o libvirt
(`vcpupin`, `cputune`). El pinning puede reducir jitter y migración entre
cores, pero con overcommit **empeora** las cosas (impide al scheduler del
host balancear) y en una placa de 4 cores compartida con el host es más
probable que estorbe que ayude. Recomendación: no fijar nada hasta tener
una medición que lo justifique.

---

## 3. Hotplug de vCPU: cómo funciona y dónde se rompe

### 3.1 Tres estados que no hay que mezclar

- **Posibles** (`maxcpus`): el máximo que la VM podrá tener jamás. Fijado
  al arrancar; dimensiona topología y tablas.
- **Presentes**: dispositivos CPU que QEMU ha creado en la máquina.
- **Online**: las que el guest ha activado y su scheduler usa. Una CPU
  presente puede estar offline en el guest, y ponerla online/offline desde
  el guest (`/sys/devices/system/cpu/cpuN/online`) **no** es hotplug: no
  crea ni destruye el dispositivo en QEMU.

### 3.2 El flujo en x86 (donde está maduro)

1. Arrancar con margen: `-smp 1,maxcpus=2` (el `maxcpus` es obligatorio
   para poder añadir después).
2. Preguntar qué slots libres hay y con qué propiedades:
   QMP `query-hotpluggable-cpus`.
3. Añadir: QMP `device_add id=cpu-2 driver=<modelo>-x86_64-cpu
   socket-id=1 core-id=0 thread-id=0`. QEMU crea el dispositivo, lanza su
   hilo vCPU y notifica al guest vía ACPI (SCI).
4. El guest detecta el procesador, lo inicializa y —según su política— lo
   pone online. Que `device_add` responda OK **no** prueba que el guest lo
   esté usando; hay que verificar dentro del guest.
5. Retirar: QMP `device_del id=cpu-2` es solo una **petición**. Requiere
   cooperación del guest: ACPI avisa, el kernel guest pone la CPU offline
   (migra procesos e interrupciones) y entonces QEMU completa la retirada.
   Si el guest no coopera o no puede (p. ej. es la CPU de arranque), la
   CPU se queda.

### 3.3 Limitaciones duras

- **Sin reserva no hay hotplug.** Si arrancaste con `cpus = maxcpus`, no
  existen slots que añadir. Cambiar el techo exige reiniciar la VM.
- **La topología manda.** Solo se pueden poblar los slots que la topología
  declarada al arrancar define (socket/core/thread concretos), con el
  mismo modelo de CPU. No se puede inventar una topología nueva en caliente.
- **Depende de la máquina y la arquitectura, no solo de QEMU.** El soporte
  es por tipo de máquina: x86 `pc`/`q35` lo tiene desde hace años; otras
  máquinas no. El acelerador (TCG vs KVM) no es el factor decisivo en x86,
  pero tampoco convierte en hotpluggable una máquina que no lo es.
- **ARM es el caso débil.** La arquitectura ARMv8 no contempla hotplug
  físico de CPU: el número de vCPU y sus redistribuidores del GIC quedan
  fijos al arrancar, y el kernel no tolera que aparezcan/desaparezcan
  objetos CPU tras el boot. Lo que se está desarrollando (series RFC en
  QEMU, con cambios en el kernel guest desde Linux 6.11) es un mecanismo
  *parecido* al hotplug: todas las vCPU existen desde el boot y se
  habilitan/deshabilitan vía ACPI `_STA.Enabled` + control de PSCI
  `CPU_ON`/`CPU_OFF` desde QEMU. Es trabajo reciente, con interfaces nuevas
  (`device_set`), y **no debe asumirse disponible** en un QEMU dado sin
  comprobarlo. En el QEMU 8.2 de esta máquina, directamente no está (§7).
- **El guest pone sus propios límites.** Linux necesita
  `CONFIG_HOTPLUG_CPU`; su `cpu_possible_mask` se fija en el boot y no
  crece (las variables per-CPU se dimensionan con él), así que un
  `nr_cpus=` pequeño en la línea de comandos del kernel puede impedir
  onlinear CPU añadidas después. La CPU0 no se puede apagar salvo opción
  específica en x86 (`cpu0_hotplug`). Y hay drivers/IRQ que no migran
  limpiamente: el hot-unplug real es la operación frágil, no el hot-add.
- **No crea capacidad.** Añadir una vCPU a un host saturado solo añade un
  hilo compitiendo; puede empeorar la latencia de todo lo demás (§1.3).
- **Migración y snapshots** deben conocer el estado de las CPU añadidas;
  es otra superficie de compatibilidad que hay que probar, no asumir.

### 3.4 Conclusión práctica para AEGIS-LINUX

Si el guest es Linux sobre QEMU real en ARM (`virt`, TCG): **configurar
las vCPU al arrancar (`-smp 2` o `4`) y no prometer hotplug**. Si algún día
se necesita escalar en caliente en ARM, la vía realista es arrancar con el
máximo de vCPU y usar online/offline del propio guest, aceptando el coste
de boot y de estructuras per-CPU dimensionadas al máximo. En x86 el hotplug
clásico sí es viable, con `maxcpus` reservado y verificación dentro del
guest.

---

## 4. Scheduler del guest Linux (lo que ve desde dentro)

- Linux planifica procesos sobre las CPU **online**; las presentes pero
  offline no reciben trabajo. Añadir vCPU solo ayuda si la carga es
  paralela: un proceso monohilo no va más rápido con 4 vCPU que con 1, y
  en TCG cada vCPU extra es además coste de emulación en el host.
- El guest no conoce la contención del host: si sus vCPU están
  desplanificadas, verá latencias y *steal time* (en KVM se expone; en TCG
  ni siquiera hay esa señal limpia). Spinlocks y sincronización del kernel
  guest sufren especialmente con overcommit.
- Por eso el dimensionado honesto es: medir la carga, dar las vCPU que la
  carga puede usar en paralelo, y no más. "Dinámico" no sustituye a
  "bien dimensionado".

---

## 5. AEGIS-QEMU hoy: 1 CPU guest, confirmado en código

Estado verificado leyendo `~/workspace/projects/AEGIS-QEMU` (no de memoria):

- El README lo declara: «**Una sola CPU guest**, sin SMP, sin
  interrupciones ni excepciones asíncronas». `docs/architecture.md` repite
  «Una CPU guest, sin SMP…» y `docs/guest-os.md` aclara que la shell guest
  no tiene procesos ni scheduler.
- La estructura central es una única máquina con un único estado de CPU
  (`src/interp.rs`):

  ```rust
  pub struct Vm {
      pub regs: [u64; 32],   // un solo banco de registros
      pub pc: usize,         // un solo contador de programa
      pub mem: GuestMemory,  // Vec<u8> plano, acceso &mut
      pub devices: Devices,  // una UART + un timer, &mut
      pub program: Vec<Word>,
      pub steps: u64,
  }
  ```

  No hay `Vec<Cpu>`, ni id de CPU, ni estado por núcleo. `run(max_steps)`
  ejecuta instrucciones de esa única CPU hasta halt/exit/fault.
- La ISA tiene 23 opcodes (`src/isa.rs`, `SPEC.md`): aritmética, saltos,
  `Load64/Store64/Load8/Store8`, `Ecall`, `Halt`. **No hay** atómicas
  (ni CAS ni LR/SC), ni fence/barrera, ni load-acquire/store-release, ni
  IPI, ni instrucción de "quién soy" (cpuid), ni espera (WFI). Sin atómicas
  no se puede construir ni un spinlock correcto entre dos CPU que
  compartan memoria.
- La memoria guest es un `Vec<u8>` con accesos `&mut` y chequeo de rango
  (`src/memory.rs`): pensada para un solo ejecutor. Compartirla entre hilos
  host exigiría rediseñar el acceso (atómicas/`UnsafeCell`/mmap) y definir
  el modelo de memoria guest.
- Los dispositivos son únicos y con estado mutable compartido sin
  sincronizar: una UART y un timer de ticks que avanza 1 por instrucción
  ejecutada (`src/devices.rs`, `src/timer.rs`). Con N CPU, "1 tick por
  instrucción" deja de tener un significado único, y dos CPU escribiendo en
  la UART se entrelazarían sin una política definida.
- Los tres motores (intérprete de referencia, `threaded.rs`
  predecodificado y JIT x86_64/aarch64) ejecutan **un** flujo de
  instrucciones. Ojo con el nombre: `threaded` es *threaded code*
  (predecodificación), **no** usa hilos del host. El JIT recibe
  `regs: &mut [u64; 32]` y `mem: &mut [u8]`: un solo contexto.
- La CLI (`src/main.rs`) no tiene flag de CPU/SMP: subcomandos tipo
  `shell`, `bench`, `lang`, `run`. No hay nada configurable que activar.
- Rendimiento medido (1 CPU, `docs/resultados.md`): en la Uno Q real,
  `threaded` ~105 MIPS y JIT AArch64 ~333-334 MIPS. Multiplicar esas
  cifras por N núcleos sería deshonesto: hoy no existe el mecanismo, y
  cuando exista habrá sincronización, contención de memoria y el límite de
  4 cores físicos de la placa compartidos con su Debian.

En resumen: AEGIS-QEMU no está "a un flag" del multicore. Le faltan, en
orden, la semántica SMP, las primitivas de sincronización en la ISA y el
paralelismo host. La buena noticia: la estructura es pequeña (~9.800 líneas
de Rust sin dependencias) y el intérprete de referencia es el sitio
correcto para introducir la semántica antes que la velocidad.

---

## 6. Ruta multicore propuesta para AEGIS-QEMU

Fases en orden; cada una es entregable y comprobable por separado. La idea
central es copiar la lección de QEMU: **primero semántica determinista en
un hilo (su modo round-robin/icount), después paralelismo real (su
MTTCG)**.

### Fase 0 — Configuración estática (sin ejecutar aún en paralelo)

- Añadir configuración `--smp N` (y reserva `--smp-max M` si se quiere
  dejar la puerta al hotplug propio de la Fase 5), validando `1 ≤ N ≤ M`
  y un techo razonable según host (en Uno Q, `N ≤ 4`, y 2 por defecto
  sensato). Nace la distinción posibles/presentes/online aunque al
  principio coincidan.
- Definir la topología guest de forma simple y honesta: 1 socket, N cores,
  1 hilo por core. Sin inventar SMT que no existe.

### Fase 1 — SMP cooperativo determinista en un hilo host

- Refactor: separar `CpuState { regs, pc, estado }` de `Machine { cpus:
  Vec<CpuState>, mem, devices }`. La CPU 0 arranca en el punto de entrada;
  las secundarias nacen *parked* (detenidas) hasta que el guest las
  despierte — el patrón PSCI `CPU_ON` de ARM, simplificado vía `ecall`.
- Scheduler interno round-robin con **quantum** de instrucciones por CPU
  (p. ej. 1.000–10.000): determinista, reproducible, ideal para tests.
  Sin speedup real (un core de host), y hay que decirlo así: esta fase
  compra **semántica**, no velocidad.
- Nuevas `ecall` mínimas: `cpu_id`, `ncpu`, `cpu_on(id, pc)`, `yield`,
  `wfi`/park. Semántica de fin: que una CPU haga `halt` no apaga la VM;
  definir qué pasa con `exit` y con un fault en una secundaria (propuesta:
  fault = VM se detiene con diagnóstico que incluye el id de CPU; es lo
  más simple y lo más depurable).
- Timer: pasar de "ticks = instrucciones de la única CPU" a un reloj
  global de la máquina que avanza con el trabajo total o con tiempo de
  host; documentar el cambio porque el guest actual lee `ticks`.
- Tests: dos CPU sumando en memoria compartida con resultado exacto y
  repetible; arranque de secundaria; quantum que no altera el resultado
  final de programas sin carreras.

### Fase 2 — Primitivas de sincronización en la ISA

Sin esto, dos CPU compartiendo memoria no pueden ni hacerse un lock:

- Añadir atómicas: la opción más simple de especificar y verificar es
  **CAS de 64 bits** (compare-and-swap) más carga/almacenamiento atómicos;
  LR/SC es la alternativa estilo ARM/RISC-V pero exige estado de reserva
  por CPU y reglas de fallo espurio. Recomendación: CAS primero.
- Añadir `fence` y definir el **modelo de memoria guest** por escrito.
  Empezar con consistencia secuencial (seq-cst) para las atómicas: es lo
  más fácil de razonar y de testear; relajar después solo con medición.
- Exigir alineación natural en atómicas (fault si no), a diferencia de
  los load/store normales actuales que no la exigen.
- Paridad en los tres motores y en el verificador: un opcode que solo
  funciona en el intérprete rompe la promesa de equivalencia que los tests
  actuales comprueban. El JIT puede rechazar programas con atómicas al
  principio (como ya hace con `ecall`), pero debe rechazarlos
  explícitamente, no ejecutarlos mal.

### Fase 3 — Interrupciones, IPI y dispositivos compartidos

- Entrega de interrupciones por CPU (al menos: timer por CPU e IPI entre
  CPU), con estado pendiente/enmascarado por núcleo y punto de entrega
  definido entre instrucciones. Esto también es requisito previo si algún
  día se quiere un kernel guest de verdad, no solo programas.
- UART compartida con política explícita (cola con lock interno, escritura
  por líneas o por bytes con entrelazado documentado) y entrada dirigida a
  una CPU o a la que la pida. Es el equivalente a nuestro propio "BQL":
  serializar dispositivos, paralelizar cómputo.
- `wfi` de verdad: CPU idle no consume quantum ni quema host; la despierta
  una IPI o el timer.

### Fase 4 — Paralelismo real: un hilo host por vCPU

- Solo ahora: cada vCPU en un hilo `std::thread`, memoria guest compartida
  con accesos atómicos seguros (o `UnsafeCell` con justificación escrita y
  tests de estrés), dispositivos tras `Mutex`. En Rust esto obliga a
  rediseñar `GuestMemory` y las firmas de los motores; es la fase con más
  riesgo de carreras sutiles, especialmente en aarch64 cuyo modelo de
  memoria del host es más débil que x86.
- Mantener el modo determinista de la Fase 1 como opción (`--smp-mode
  rr|parallel` o similar), igual que QEMU conserva `thread=single` e
  `icount`. Sin él, depurar una carrera guest será una pesadilla.
- Techo de vCPU según cores del host y medición en la Uno Q real antes de
  afirmar cualquier speedup: con 4 cores compartidos con Debian, el
  escalado 1→2→4 hay que medirlo, no prometerlo. Afinidad/pinning solo si
  la medición lo pide.
- JIT y `threaded` por CPU: código compilado compartible entre hilos,
  estado por CPU separado; las atómicas guest deben bajar a atómicas del
  host con el ordenamiento prometido en la Fase 2.

### Fase 5 — Hotplug propio (opcional, el último)

- Con slots reservados desde el arranque (`--smp-max`), API de control
  (equivalente a nuestro QMP): `add_cpu` crea/activa una secundaria
  *parked* y notifica al guest (interrupción o flag consultable por
  `ecall`); el guest la inicializa y la pone online.
- `remove_cpu` como **petición** con cooperación del guest, copiando la
  lección de QEMU: el guest migra su trabajo, aparca la CPU y confirma;
  forzar la destrucción de un hilo a mitad de instrucción corrompe el
  estado. La CPU 0 no se retira.
- Snapshot/reset deben incluir el estado de todas las CPU presentes y
  cuáles están online; si no, el hotplug rompe la reproducibilidad que hoy
  dan los snapshots.

### Scheduler: decisiones concretas

- **Interno (Fase 1):** round-robin con quantum fijo en instrucciones;
  CPU idle (`wfi`/parked) fuera de la rotación. Nada de prioridades hasta
  que un guest las necesite de verdad.
- **Paralelo (Fase 4):** el scheduler del host manda; nuestro trabajo es
  no estorbar: nada de busy-wait en idle (aparcar con `Condvar`), nada de
  locks globales en el camino caliente de cómputo, y vCPU ≤ cores
  disponibles. Cuotas y afinidad, si hacen falta, se hacen fuera
  (cgroups/`taskset`), como en QEMU.
- **Guest:** si el guest es un programa AEGIS, su "scheduler" es suyo; si
  algún día es un kernel, necesitará timer por CPU e IPI (Fase 3) antes
  que cualquier política sofisticada.

---

## 7. Prueba local ejecutada (evidencia)

En esta máquina (x86_64, 4 vCPU de host) hay `qemu-system-aarch64` 8.2.2
(Debian `1:8.2.2+ds-0ubuntu1.20`), solo con acelerador `tcg` — es decir,
exactamente el escenario "sin KVM". Se probó:

```sh
qemu-system-aarch64 -machine virt -accel tcg,thread=multi -cpu cortex-a53 \
  -smp 1,maxcpus=2 -m 128 -nodefaults -display none -serial none \
  -qmp unix:/tmp/qmp10.sock,server,nowait
```

Resultados por QMP:

- La VM arranca con la reserva `maxcpus=2` sin error (y con `-smp
  2,maxcpus=4` también corre; se detuvo por timeout).
- `query-cpus-fast` → 1 vCPU presente (`cpu-index 0`, socket/core/thread 0).
- `query-hotpluggable-cpus` → **error**: `machine does not support
  hot-plugging CPUs`.

Es decir: en ARM `virt` con QEMU 8.2/TCG, `maxcpus` se acepta como
reserva de topología pero **no hay hotplug de CPU disponible**. No se probó
x86 porque no hay binario `qemu-system-x86_64` instalado aquí; lo afirmado
sobre x86 viene de la documentación de QEMU citada abajo, no de una prueba
local. Tampoco se tocó la Uno Q para esta investigación.

---

## 8. Recomendaciones finales

1. **Para Linux guest sobre QEMU real (TCG):** `-smp` estático al arrancar
   (2 en la Uno Q como punto de partida, 4 solo con carga paralela
   medida), `thread=multi`, sin pinning, y **sin prometer hotplug en ARM**.
   Si se necesita variar CPU en caliente, arrancar con el máximo y usar
   online/offline del guest, conociendo sus costes.
2. **Para AEGIS-QEMU:** no vender multicore hasta completar al menos las
   Fases 1–2 (semántica SMP determinista + atómicas). El orden importa más
   que la prisa: un multicore con carreras no reproducibles es peor que
   una CPU correcta.
3. **Honestidad de cifras:** cualquier speedup multicore se afirma solo
   tras medir en la Uno Q real, con el host haciendo su vida normal, y
   declarando cuántas vCPU contra cuántos cores físicos.
4. El hotplug es un extra de operabilidad, no de rendimiento: va el último
   y nunca debe bloquear el SMP estático, que es donde está el valor.

## Fuentes

- QEMU, documentación de invocación (`-smp`, topología, `maxcpus`):
  https://qemu-stsquad.readthedocs.io/en/latest/system/invocation.html
- QEMU, guía de hotplug de vCPU (QMP `device_add`/`device_del`,
  cooperación del guest en el unplug; espejo del `docs/cpu-hotplug.rst`):
  https://gitlab.uni-freiburg.de/opensourcevdi/qemu/-/blob/736cf607e40674776d752acc201f565723e86045/docs/cpu-hotplug.rst
- QEMU, diseño de TCG multi-hilo (MTTCG, round-robin, `thread=single`,
  `icount`; espejo de `docs/devel/multi-thread-tcg.rst`):
  https://github.com/ispras/qemu/blob/HEAD/docs/devel/multi-thread-tcg.rst
- Kernel Linux, CPU hotplug (`cpu_possible_mask`, `nr_cpus`,
  `possible_cpus`, `cpu0_hotplug`, `CONFIG_HOTPLUG_CPU`):
  https://www.kernel.org/doc/html/v5.13/core-api/cpu_hotplug.html
- Serie RFC de hotplug virtual de CPU en ARMv8 (restricciones de
  arquitectura/GIC, modelo enable/disable con ACPI+PSCI):
  https://www.mail-archive.com/qemu-devel@nongnu.org/msg1141196.html
- Overcommit de vCPU y scheduler del host (hilo por vCPU, contención):
  https://lists.nongnu.org/archive/html/qemu-discuss/2022-05/msg00020.html
- Código y docs locales revisados: `~/workspace/projects/AEGIS-QEMU/README.md`,
  `SPEC.md`, `src/interp.rs`, `src/isa.rs`, `src/memory.rs`,
  `src/devices.rs`, `src/timer.rs`, `src/main.rs`,
  `docs/architecture.md`, `docs/guest-os.md`, `docs/resultados.md`.
