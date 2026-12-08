# 11 — Snapshot a prompt < 1000 ns en Uno Q

Rol 11/15. Diseño, sin tocar la placa (prueba el coordinador).
Base inspeccionada: `AEGIS-QEMU/src/{snapshot,interp,devices,uart,threaded,jit_aarch64,guest}.rs`,
`guest/shell.aegis`, `src/main.rs::bench`, `docs/resultados.md`.

## 0. Punto de partida (medido, Uno Q)

| Ruta | ns |
|---|---:|
| Snapshot reset+run HALT, 128 B | 92–100 |
| Snapshot clone+run HALT, 128 B | 413–421 |
| Snapshot reset → prompt `aegis# ` | 3 590–3 710 |
| Frío → prompt | 10 900–11 200 |
| Threaded / JIT AArch64 (loop) | ~105 / ~333 MIPS |

Meta: reset → primer prompt **< 1000 ns**, misma definición honesta que hoy
(snapshot pre-verificado, proceso caliente, incluye reset + ejecución hasta que
el prompt está en la salida UART; excluye ensamblar/verificar/JIT-compilar y
arranque de proceso). No vale mover el trabajo fuera de la ventana sin declararlo
(ver §6, snapshot-en-prompt y pool pre-reseteado).

## 1. Por qué hoy son ~3,6 µs: anatomía de la ruta actual

La ruta medida en `main.rs::bench` es `tpl.reset_vm(&mut vm)` + bucle
`vm.step()` comprobando `output.ends_with(b"aegis# ")` tras cada paso, con
plantilla de **9216 B** de memoria guest. Cuatro costes dominan, y ninguno es
"la shell es grande":

### 1.1 Reset copia 9 KiB + el programa otra vez (~10,4 KiB por reset)

- `VmTemplate::reset_vm` hace `mem.data.copy_from_slice(&mem_image)`:
  9216 B, de los que ~7,7 KiB son ceros. La imagen real (código+strings) es
  ~1,45 KiB: ~300 palabras de código (199 líneas en `shell.aegis`, infladas por
  `li`, ver §1.3) ≈ 1,2 KiB + ~250 B de `.asciz`.
- Encima copia `vm.program.copy_from_slice(words)`: el código **dos veces**
  (en `mem_image` y en `program`), ~1,2 KiB más.
- ¿Por qué 9216 B? Solo porque el buffer de línea vive en `0x2000` (8192) y el
  scratch de `print_u64` termina en 8352 (`guest.rs`, `shell.aegis:26,240`).
  La memoria útil es imagen 1,45 KiB + buffer 128 B + scratch ~32 B.
- Estimación A53 (memcpy en L1, ~8–16 B/ciclo a ~2 GHz): 10,4 KiB ≈
  **0,35–1,3 µs**. Es el mayor sumando y es casi todo copiar ceros.

### 1.2 La UART se destruye y se re-asigna en cada reset

- `reset_vm` termina con `vm.devices = Devices::new()`: se liberan el `Vec` de
  salida y el `VecDeque` de entrada. El primer `putc`/`puts` del siguiente
  arranque vuelve a asignar, y como `puts` emite **byte a byte**
  (`devices.rs`: `for &b in bytes { uart.putc(b) }`, `Vec::push` con chequeo de
  capacidad), la salida de 28 B (banner 21 + prompt 7) pasa por varias
  re-asignaciones por crecimiento (4→8→16→32).
- Referencia interna: clone+run 128 B (2 mallocs) = 413–421 ns vs reset+run
  (0 mallocs) = 92–100 ns ⇒ un malloc caliente en la placa ≈ 150–300 ns.
  Estimación de este sumando: **0,3–0,8 µs**. Es el coste más tonto: la
  capacidad ya existía y se tira.

### 1.3 Ejecutar 25 pasos con `step()` + decode + escaneo de prompt

Hasta el prompt la shell ejecuta solo ~25 instrucciones, pero 20 son
expansiones de `li`: la ISA tiene imm9, así que `li r11, banner`
(dirección ~1,2 KiB) se expande a `addi` + 8×`add rd,rd,rd` + `addi`
(`assembler.rs::expand_li`). Boot real: `li banner`(10) `addi` `ecall 5`
`addi` `li prompt`(10) `addi` `ecall 5` = 25 pasos, 2 ecalls.

Por paso, `interp::step_inner` paga: llamada `step()` desde el bench,
`regs[0]=0`, bounds-check de `program.get(pc)`, `steps+=1`,
`timer.tick(1)` (RMW en memoria), `isa::decode` completo, match grande; y el
bench añade `ends_with` (comparar 7 B) tras cada paso. El intérprete
**re-decodifica siempre**: `VerifiedProgram` ya guarda `decoded` pero
`interp.rs` declara que no lo usa, y `threaded::run_fast` (pre-decodificado
SoA, 105 MIPS ≈ 9,5 ns/paso en placa) **no soporta ecall** salvo exit, y el
JIT AArch64 **rechaza programas con ecall** (`compile` → `None`). O sea: la
única ruta que puede ejecutar la shell es la más lenta.
Estimación: 25 pasos × ~25–40 ns + escaneo ≈ **0,6–1,0 µs**.

### 1.4 Resto

`regs = [0;32]` (256 B, ~10–20 ns), scrub de salida, drop de dispositivos,
generación/caps si se usa `reset_launched` (`revoke_all` + `fetch_add`
relajado: decenas de ns si la tabla está vacía). Y ruido de método: el bench
actual es media de lote de 500 repeticiones sin warmup separado del primer
reset; conviene mediana de lotes con ≥5000 reps (§5).

Descomposición estimada (a confirmar por ablación, §5; no es medición):
copia 10,4 KiB 0,7–1,3 µs + UART malloc/realloc 0,3–0,8 µs + ejecución
step/decode/escaneo 0,6–1,0 µs + puts byte a byte y resto 0,2–0,5 µs ≈ 3,6 µs.
La conclusión importante: **no hay un muro físico**; hay tres ineficiencias
concretas y atacables sin cambiar la semántica visible.

## 2. Diseño: cuatro cambios, en orden de impacto/riesgo

### 2.1 No copiar los 9 KiB: ROM compartida + RAM pequeña + dirty-tracking

Objetivo: reset O(bytes sucios), no O(memoria guest).

**Opción A (recomendada, genérica): dirty-tracking por páginas de 64 B.**
- La plantilla guarda la imagen completa; la VM guarda un bitmap de páginas
  sucias. `Store8/Store64` (y cualquier escritura host vía API) marcan la
  página. `reset_vm` restaura solo páginas sucias desde la plantilla y limpia
  el bitmap.
- En el boot a prompt el guest **no escribe memoria** (solo `ecall 5` ×2):
  páginas sucias = 0 ⇒ reset de memoria ≈ 0 ns. Tras una sesión interactiva,
  lo sucio es la página del buffer de línea (y scratch): restaurar 64–128 B.
- Riesgo/condición: `Vm` expone campos públicos (`mem`, `program`, `regs`):
  una escritura host directa no marcaría dirty y el reset dejaría bytes del
  inquilino anterior. Hay que sellar los campos (accesores) o declarar que la
  garantía de reset vale solo para escrituras vía VM. Para aislamiento entre
  inquilinos esto es obligatorio, no opcional. (CoW con `mmap`/protección de
  páginas queda fuera: unsafe + señales, innecesario aquí.)
- El programa deja de copiarse: `program` pasa a ser `Arc<[Word]>` compartido
  con la plantilla (o referencia con lifetime). Si un guest pudiera
  auto-modificarse vía stores a la región de código en memoria, eso afecta a
  `mem`, no a `program` (ya hoy son copias separadas: ejecutar lee `program`,
  loads leen `mem`). Compartir `program` no cambia semántica.

**Opción B (más simple, específica de shell): imagen menor.**
- Mover buffer de línea y scratch justo tras la imagen con etiquetas
  (`li r20, line_buf`, `li r14, scratch_end` en vez de 8192/8352) y bajar
  `mem_bytes` de 9216 a 2048 (imagen ~1,45 KiB + 128 + 32, con margen).
  Reset copia 2 KiB + programa 1,2 KiB ≈ 3,2 KiB: ahorra ~2/3 de la copia
  (~0,5–0,9 µs) con un cambio de 4 líneas. Pero sigue copiando ceros y código
  duplicado; sola no basta (§4).
- Combinable con A: con dirty-tracking el tamaño deja de importar para el
  reset, pero una imagen menor también ayuda al clone frío y a caché.

**Opción C (ROM/RAM partida):** código+strings como ROM compartida `Arc<[u8]>`
nunca copiada; RAM = solo buffer+scratch (~160 B) puesta a cero. Loads/puts
despachan por región manteniendo direcciones guest. Cambia semántica: store a
ROM pasa a fault (hoy escribe en `mem`). Declarable y probablemente deseable
(W^X), pero es un cambio de contrato mayor que A. Dejar como fase 2.

Recomendación: **A + B**. A es el mecanismo general (sirve para cualquier
guest Linux-like después), B reduce huella y direcciones.

### 2.2 UART: retener capacidad, `puts` en bloque

- Añadir `Uart::reset()` / `Devices::reset()`: `output.clear()` reteniendo
  capacidad (con scrub `fill(0)` previo solo si se exige aislamiento entre
  inquilinos: son ≤28 B en esta ruta), `input.clear()` reteniendo capacidad,
  `timer.ticks = 0`. `reset_vm` deja de hacer `Devices::new()`: cero
  malloc/free en régimen estacionario.
- Pre-reservar en el lanzamiento de plantilla: `output.reserve(256)`.
- `puts`: `output.extend_from_slice(bytes)` en vez de bucle `putc`.
  28 pushes con chequeo → 1 memcpy. `putc` queda para ecall 1.
- Nota de aislamiento: retener capacidad con bytes scrubbeados es equivalente
  a lo que `snapshot.rs` ya documenta (scrub lógico, no forense); la entrada
  UART hoy se descarta entera precisamente por no tener API de limpieza:
  `input.clear()` + scrub del buffer interno del `VecDeque` requiere método
  propio en `uart.rs` (acceso a `input.as_mut_slices()`), factible.

Ahorro estimado: **0,3–0,8 µs** (todo el sumando 1.2). Riesgo: bajo.

### 2.3 Ejecución: pre-decode con ecall + fusión de `li` + parada por evento

Tres sub-cambios, ninguno exige tocar la ISA:

1. **Ruta threaded con dispositivos.** Extender el ejecutor pre-decodificado
   SoA de `threaded.rs` para aceptar ecall 1/2/4/5 delegando en `Devices`
   (hoy faulta todo ecall ≠ 3). La plantilla ya tiene el programa verificado:
   la pre-decodificación SoA se hace **una vez** al construir la plantilla y
   se comparte (`Arc`), no por reset. Registros en array local, `pc/steps` en
   locales, sin decode ni bounds-check por paso.
2. **Fusión de superinstrucciones en la pre-decodificación.** Reconocer el
   patrón de `expand_li` (`addi rd,r0,k; add rd,rd,rd ×8; [addi rd,rd,b]`,
   y variantes de 2 bytes) y emitir una sola op pre-decodificada
   `Li rd, imm32`. Es seguro porque el patrón es sintáctico sobre el programa
   verificado y el destino es el mismo registro en toda la secuencia; hay que
   cuidar que ningún salto caiga en mitad del patrón (si un destino de salto
   apunta al interior, no fusionar esa instancia: el verificador ya conoce los
   destinos). Boot: 25 pasos → **9 ops** (`li,addi,ecall,addi,li,addi,ecall`
   son 7; con margen, ≤9). También fusionables después: `addi+ecall` no,
   mantener simple.
   Alternativa a largo plazo: opcode `Li` con imm19 en la ISA (1 palabra,
   código −~400 B), pero exige tocar verifier/threaded/JIT/assembler y rompe
   compatibilidad de bytecode; la fusión logra lo mismo en esta ruta sin eso.
3. **Parada por evento, no por escaneo.** El ejecutor devuelve
   `PromptReady`/`BlockedOnGetc` cuando el guest hace `ecall 2` (getc) con la
   entrada vacía — que es exactamente el estado "prompt impreso, esperando
   línea" — o breakpoint en el `pc` de `read_loop`. El bench deja de hacer
   `step()`+`ends_with` por instrucción y hace una sola llamada
   `run_until_blocked()`. Definición equivalente y más precisa que buscar el
   string: hay que verificar una vez que la salida al bloquear es
   `banner+prompt` (28 B) y declararlo.
4. **Timer plegado:** no `tick(1)` por paso; al salir, `timer.ticks += steps`
   (con la semántica actual de tick-antes-de-ejecutar, el ecall 4 debe leer
   `base + pasos hasta él inclusive`: se calcula en el propio ecall desde el
   contador local de pasos). Elimina un RMW por paso.

Coste estimado de ejecución resultante: 7–9 ops threaded a ~9,5 ns/op
(105 MIPS medidos en placa, y eso es loop aritmético; con 2 ecalls y 2
`extend_from_slice` de 21+7 B) ≈ **100–200 ns** incluyendo entrada/salida de
la función. El JIT (333 MIPS) no compensa aquí: habría que añadirle salida a
host por ecall y su overhead de entrada/salida se come la ganancia en 9 ops;
JIT es para cómputo largo, no para boot. Pre-decode gana.

### 2.4 Registros y estado escalar: ya es barato, no tocar de más

- `regs = [0;32]` = 256 B de stores; en A53 con `stp` son ~16 stores,
  ~10–20 ns. No merece snapshot parcial de registros (solo r20/r21/r22 son
  no-cero al llegar al prompt, pero el reset debe limpiar un estado arbitrario
  del inquilino anterior: cero completo es lo correcto y es barato).
- `pc/steps/timer/generación`: escalares, decenas de ns en total.
  `revoke_all` con tabla vacía es un barrido de slots: si la tabla crece,
  mantener contador de activas y saltar el barrido si es 0.
- Lo que sí: que el ejecutor mantenga regs en locales y solo escriba de vuelta
  al bloquear/terminar (ya lo hace `threaded`), evitando tráfico a memoria
  por paso.

## 3. Presupuesto estimado tras la optimización

Ruta: `reset_vm` (dirty=0) + `run_until_blocked` pre-decodificado con fusión.

| Fase | Estimación ns | Base |
|---|---:|---|
| Reset memoria (0 páginas sucias) + bitmap | 0–10 | §2.1A |
| Regs a cero (256 B) + pc/steps/timer | 15–30 | §2.4 |
| UART reset reteniendo capacidad | 5–15 | §2.2 |
| Caps/generación (si `reset_launched`) | 10–30 | §2.4 |
| Ejecución 7–9 ops + 2 ecall puts en bloque | 100–200 | 105 MIPS placa |
| Entrada/salida ejecutor, write-back regs | 20–50 | — |
| **Total** | **~150–335** | |

Conservador (ejecución al doble de lo estimado, reset con 1 página sucia tras
sesión real): **250–600 ns**. Margen amplio bajo 1000 ns incluso si cada
estimación yerra por 2×. El piso físico de esta definición está en
**~150–350 ns**: lo fijan cero de registros, ~9 ops con 2 ecalls y el
write-back; bajar de ahí exigiría snapshot-en-prompt (§6), que es otra
definición.

Escenarios parciales (para priorizar si hay que recortar):
- Solo §2.2 (UART) + §2.1B (imagen 2 KiB): 3,6 µs − ~0,5 − ~0,7 ≈ **2,2–2,6 µs**. Insuficiente.
- §2.1A+§2.2 sin tocar ejecución (sigue `step()`+decode+escaneo):
  ≈ 0,7–1,2 µs. Fronterizo, no fiable.
- §2.1A+§2.2+§2.3 (diseño completo): **0,15–0,6 µs**. Es el que hay que hacer;
  la ejecución pre-decodificada no es opcional para bajar de 1000 con margen.

## 4. Orden de implementación sugerido

1. §2.2 UART (bajo riesgo, ganancia inmediata, beneficia a toda ruta).
2. §2.1B imagen menor (4 líneas en shell + `mem_bytes` 2048; actualizar
   `guest.rs` y tests que asumen `0x2000`).
3. §2.3 ejecutor pre-decodificado con ecall en la plantilla + parada por
   bloqueo; fusión `li` como paso siguiente dentro del mismo ejecutor.
4. §2.1A dirty-tracking + `program: Arc<[Word]>` + sellado de campos de `Vm`.
   Es el cambio con más superficie (aislamiento); hacerlo con tests de
   "inquilino anterior no deja bytes" antes de medir.

Cada paso es medible por separado (§5) y ninguno cambia la salida observable
de la shell: banner+prompt idénticos, mismos comandos.

## 5. Cómo debe medir el coordinador en la placa (ablación)

Para convertir las estimaciones de §1 en números y verificar §3:

- Variantes acumulativas: (0) actual, (1) +UART, (2) +imagen 2 KiB,
  (3) +pre-decode/ecall sin fusión, (4) +fusión `li`, (5) +dirty-tracking.
  La diferencia entre variantes consecutivas atribuye cada sumando.
- Método: release, warmup ≥1000, mediana de ≥21 lotes de ≥1000 reps
  (el bench actual: media de 500, sin warmup: insuficiente a esta escala),
  `black_box` de salida y pasos, verificar en cada lote que la salida es
  exactamente los 28 B esperados y que el estado al bloquear es getc.
- Medir también reset **tras sesión** (con línea tecleada y comando ejecutado,
  páginas sucias reales), no solo reset tras boot: es el caso honesto de
  reutilización. Y `reset_launched` (con caps) además de `reset_vm`.
- Reportar mediana y p95; en A53 compartido con Debian, la media esconde
  interrupciones. Si se puede, fijar frecuencia/gobernador y anotarlo.

## 6. Lo que NO cuenta (o cuenta solo declarado)

- **Snapshot en el prompt**: guardar el estado ya bloqueado en getc
  (pc en `read_loop`, r20/r21/r22 puestos, salida con banner+prompt) y
  "restaurar a prompt" = copiar regs + reponer 28 B de salida ≈ 50–150 ns.
  Es legítimo como snapshot-restore (estilo Firecracker) pero **no es
  arranque**: el prompt ya estaba impreso en la foto. Si se ofrece, con ese
  nombre y sin compararlo con el boot de QEMU/Linux.
- **Pool pre-reseteado**: preparar la siguiente VM mientras corre la actual
  hace `acquire` ≈ 0, pero el trabajo total es el mismo; lo honesto es
  `acquire+release` (como ya documenta `snapshot.rs`).
- **No imprimir el banner**: recortar salida para ganar ns cambia el producto;
  fuera.
- **Clone en vez de reset**: clone+run ya es 413–421 ns con 128 B, pero con
  imagen de shell serían 2 mallocs + copia de imagen: peor que reset y no
  escala. La ruta es reset sobre buffers reutilizados.

## 7. Riesgos y límites honestos

- Dirty-tracking exige sellar escrituras host directas a `vm.mem` (§2.1A);
  sin eso, el reset rápido puede filtrar estado entre inquilinos. Es el
  riesgo principal y es de corrección/seguridad, no de rendimiento.
- La fusión de `li` debe respetar destinos de salto al interior del patrón y
  la semántica de `steps`/timer: si se fusionan 10 pasos en 1 op, ¿`uptime`
  cuenta 1 o 10? Para no cambiar lo observable, la op fusionada debe sumar
  los pasos originales al contador (y el timer plegado lo hace gratis).
- Parada por bloqueo en getc ≠ "prompt en pantalla" si algún día la shell
  bloquea antes de imprimir; el test de los 28 B lo cubre.
- Todas las cifras de §1/§3 son estimaciones ancladas en mediciones de placa
  existentes (reset 92–100 ns, clone 413–421 ns, threaded 105 MIPS), no
  mediciones nuevas. La ablación de §5 manda.
