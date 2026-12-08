# Arquitectura de AEGIS-QEMU

Documento de diseño. La fuente de verdad del contrato entre módulos es
[`../SPEC.md`](../SPEC.md); si este documento y el código discrepan, manda
el código (y hay que corregir este documento).

## 1. Qué es esto

AEGIS-QEMU es una máquina virtual por software, escrita desde cero en Rust
sin dependencias externas, que ejecuta programas de la **ISA AEGIS**
(heredada de AEGIS-V). El nombre alude al concepto de QEMU —emular una
máquina completa por software—, no a su implementación:

- **100 % código nuestro.** Ningún archivo procede de QEMU ni de otro
  emulador; no hay crates externos en `Cargo.toml`.
- **Sin KVM** ni ninguna otra aceleración por hardware (ni Hypervisor
  Framework, ni WHPX). Todo el guest se ejecuta interpretado o mediante
  nuestro propio JIT.
- **No emula ninguna CPU real**: ni x86, ni ARM, ni RISC-V. Solo entiende
  bytecode AEGIS.
- **No corre Linux** ni ningún SO existente: no hay MMU, paginación, modos
  de privilegio, interrupciones, disco, red ni gráficos. El software guest
  es nuestro: la shell de `guest/shell.aegis` y los programas que escribas
  en ensamblador AEGIS o en AegisLang.

El objetivo es experimental: tener una máquina completa y comprensible de
principio a fin para nuestra arquitectura —verificador, dispositivos,
ensamblador, lenguaje y JIT incluidos— sin arrastrar la complejidad (ni el
código) de un emulador generalista.

## 2. Vista general

```
┌─────────────────────────────── host ───────────────────────────────┐
│                                                                    │
│  fuente asm ──► assembler.rs ─┐                                    │
│  fuente lang ─► lang.rs ──────┤                                    │
│  binario LE ──► loader.rs ────┴─► Vec<Word> ─► verifier.rs         │
│                                                    │               │
│                              ┌─────────────────────┼────────────┐  │
│                              ▼                     ▼            ▼  │
│                        interp.rs            threaded.rs   jit_*.rs│
│                     (VM de referencia)     (predecodificado) (nativo)│
│                              │                                     │
│                     devices.rs ─► uart.rs / timer.rs               │
│                     memory.rs (memoria guest)   caps.rs            │
└────────────────────────────────────────────────────────────────────┘
```

Principio rector: **un solo bytecode verificado, varios motores**. Todo
programa —venga del ensamblador, de AegisLang o de un binario— pasa por el
verificador antes de ejecutarse, y los tres motores deben dar el mismo
resultado observable para el subconjunto que cada uno soporta. El
intérprete de referencia define la semántica; los demás son optimizaciones.

## 3. La ISA AEGIS

Instrucciones de 32 bits con codificación fija:

```
 31      24 23    19 18    14 13     9 8                 0
┌──────────┬────────┬────────┬────────┬───────────────────┐
│  opcode  │   rd   │  rs1   │  rs2   │   imm9 (signo)    │
└──────────┴────────┴────────┴────────┴───────────────────┘
```

- 32 registros de 64 bits, `r0`..`r31`. **`r0` siempre vale 0**: las
  escrituras a `r0` se ignoran.
- `pc` cuenta en **instrucciones**, no en bytes.
- El inmediato es de 9 bits con signo (−256..255). Las constantes mayores
  se construyen con pseudo-instrucciones del ensamblador (`li`) o con
  secuencias que emite el compilador de AegisLang.

| Opcode | Nombre | Semántica |
|---|---|---|
| `0x00` | `nop` | nada |
| `0x01` | `add` | `rd = rs1 + rs2` |
| `0x02` | `sub` | `rd = rs1 − rs2` |
| `0x03` | `mul` | `rd = rs1 * rs2` |
| `0x04` | `divu` | `rd = rs1 / rs2` sin signo; divisor 0 = fault |
| `0x05` | `addi` | `rd = rs1 + imm` |
| `0x06` | `and` | `rd = rs1 & rs2` |
| `0x07` | `or` | `rd = rs1 \| rs2` |
| `0x08` | `xor` | `rd = rs1 ^ rs2` |
| `0x09` | `sll` | `rd = rs1 << (rs2 & 63)` |
| `0x0A` | `srl` | `rd = rs1 >> (rs2 & 63)` (lógico) |
| `0x0B` | `slt` | `rd = (rs1 < rs2) ? 1 : 0`, sin signo |
| `0x10` | `load64` | `rd = mem64[rs1 + imm]`, little-endian |
| `0x11` | `store64` | `mem64[rs1 + imm] = rd` (el campo `rd` lleva el registro valor) |
| `0x12` | `load8` | `rd = mem8[rs1 + imm]` |
| `0x13` | `store8` | `mem8[rs1 + imm] = rd & 0xFF` |
| `0x20` | `jmp` | `pc = pc + 1 + imm` |
| `0x21` | `jz` | si `rs1 == 0`, `pc = pc + 1 + imm` |
| `0x22` | `jnz` | si `rs1 != 0`, `pc = pc + 1 + imm` |
| `0x23` | `jal` | `rd = pc + 1`; `pc = pc + 1 + imm` |
| `0x24` | `jmpreg` | `pc = rs1` |
| `0x30` | `ecall` | llamada al sistema `imm` (ver §6) |
| `0xFF` | `halt` | detiene la VM |

Semántica de memoria: la dirección es `regs[rs1] + imm`, sin exigencia de
alineación; cualquier acceso fuera del rango de la memoria guest es un
**fault** que detiene la VM (no hay excepciones recuperables ni manejadores
guest). Lo mismo ocurre con la división por cero y con `ecall`
desconocidas.

Lo que la ISA **no** tiene, a propósito: coma flotante, división/resto con
signo, resto como opcode, instrucciones de sistema/privilegio, atómicas,
vectores. Es una ISA de juguete serio: suficiente para una shell, un
lenguaje y benchmarks, pequeña para verificarla y compilarla a JIT sin
perderse.

## 4. Verificación de bytecode

`verifier.rs` examina el programa completo antes de ejecutar la primera
instrucción y devuelve el programa ya decodificado (`Vec<Decoded>`) o un
error tipado:

- `Empty`: programa sin instrucciones.
- `Decode { index }`: opcode desconocido en esa posición.
- `UnusedFields { index }`: campos que la instrucción no usa deben venir a
  cero. Esto evita que un programa esconda datos en campos ignorados y que
  los motores discrepen sobre su significado.
- `BranchOutOfBounds { index, target }`: todo salto relativo debe caer
  dentro del programa.

La verificación es **estática y total** sobre los saltos relativos. Los
saltos por registro (`jmpreg`, usado por `ret`) no se pueden comprobar
estáticamente: se comprueban en tiempo de ejecución en cada motor.

Verificar antes de ejecutar es la herencia directa de AEGIS-V («authority
you can prove, not assume»): ningún motor ejecuta bytecode sin verificar,
ni siquiera el JIT, que compila a partir del programa ya aceptado.

## 5. Motores de ejecución

### 5.1 Intérprete de referencia (`interp.rs`)

La VM completa: registros, `pc`, memoria guest, dispositivos y contador de
pasos. Al crearla (`Vm::new`) verifica el programa y lo copia al principio
de la memoria guest (offset 0), de modo que el guest puede leer su propio
código como datos. `run(max_steps)` ejecuta hasta `halt`, `exit`, agotar el
presupuesto de pasos (`StepLimit`) o un fault; `step()` avanza una
instrucción para depuración y tests. Es el único motor con dispositivos y
`ecall`, y por tanto el que corre la shell y los programas de AegisLang
con E/S.

### 5.2 Intérprete predecodificado (`threaded.rs`)

`run_fast` decodifica el programa una sola vez a una representación interna
y ejecuta sobre ella, sin redecodificar en cada paso y sin pasar por los
dispositivos. A cambio, **`ecall` no está soportado** (se trata como
halt/fault documentado): sirve para medir el coste del bucle de ejecución
puro en benchmarks, no para programas con E/S.

### 5.3 JIT nativo (`jit_x86.rs`, `jit_aarch64.rs`)

Cada JIT traduce el bytecode verificado a código máquina del host
(x86_64 o aarch64 según la arquitectura) y lo coloca en memoria ejecutable
propia obtenida con la syscall `mmap` directamente, sin crates. `compile`
devuelve `None` si el programa usa algo no soportado —`ecall` incluido— y
`run` devuelve los pasos ejecutados o un error. La memoria guest se pasa
como slice mutable; los accesos guest siguen comprobando límites para que
un programa AEGIS no pueda leer ni escribir memoria del host a través del
JIT.

Limitaciones del JIT: sin `ecall`, sin dispositivos, y solo en las dos
arquitecturas con backend. Un programa que necesite E/S corre en el
intérprete; no hay conmutación automática entre motores a mitad de
ejecución.

### 5.4 Cifras

Pendientes de la integración; no se afirma ningún rendimiento hasta
medirlas en la máquina indicada.

| Medida | Intérprete | Predecodificado | JIT |
|---|---|---|---|
| Bucle de suma (instrucciones/segundo) | ver docs/resultados.md | ver docs/resultados.md | ver docs/resultados.md |
| Fibonacci (tiempo total) | ver docs/resultados.md | ver docs/resultados.md | ver docs/resultados.md |
| Arranque: crear VM + verificar + correr hasta `halt` | ver docs/resultados.md | — | ver docs/resultados.md |
| Compilación JIT (tiempo y tamaño de código generado) | — | — | ver docs/resultados.md |
| Tamaño del binario en release | ver docs/resultados.md | | |
| Tests en verde (`cargo test`) | ver docs/resultados.md | | |

Máquina de medida: `ver docs/resultados.md` (CPU, sistema operativo, versión de
`rustc`, fecha). Contexto honesto: sin KVM, esto es emulación por software;
las cifras sirven para comparar nuestros motores entre sí, no contra
virtualización por hardware.

## 6. Dispositivos y `ecall`

Solo hay dos dispositivos, deliberadamente mínimos:

- **UART** (`uart.rs`): cola de entrada y búfer de salida por bytes. Es la
  única vía de E/S de caracteres del guest.
- **Temporizador** (`timer.rs`): contador de ticks que el guest puede leer.
  No genera interrupciones; es solo un reloj consultable.

El guest los usa mediante `ecall` con el número de llamada en el inmediato:

| `imm` | Nombre | Convenio |
|---|---|---|
| 1 | `putc` | escribe el byte en `r11` en la UART |
| 2 | `getc` | deja en `r10` el byte leído, o `u64::MAX` (−1) si no hay entrada |
| 3 | `exit` | termina la VM con el código en `r11` |
| 4 | `ticks` | deja en `r10` el valor del temporizador |
| 5 | `puts` | escribe `r12` bytes desde la dirección guest en `r11` |

Cualquier otro número es un fault. `devices.rs` centraliza el despacho y
devuelve si la llamada era `exit`. No hay más superficie de host: el guest
no puede abrir ficheros, ni sockets, ni ejecutar nada fuera de la VM.

## 7. Memoria y capacidades

La memoria guest (`memory.rs`) es un vector de bytes plano de tamaño fijo,
elegido al crear la VM, con accesos de 8 y 64 bits little-endian que
devuelven `None`/`false` fuera de rango en lugar de panicar. El programa se
copia en el offset 0; código y datos comparten el mismo espacio, sin
protección de páginas: un guest puede sobrescribir su propio código en
memoria (aunque los motores ejecutan desde el programa verificado, no
releyendo la memoria, así que eso no cambia lo que se ejecuta; es una
decisión consciente, no un descuido).

`caps.rs` implementa el modelo de capacidades heredado de AEGIS-V: una
tabla que emite handles opacos (`issue`) sobre rangos de memoria con
permisos de lectura/escritura, comprueba accesos (`check`) y permite
revocar un handle o todos (`revoke`, `revoke_all`). Es el mecanismo con el
que AEGIS-V expresa «autoridad que se puede probar»: quien no tiene un
handle válido para un rango no debería poder tocarlo.

**Advertencia honesta:** la existencia de la tabla no equivale a un
aislamiento auditado. Qué rutas de ejecución comprueban capacidades en cada
acceso y cuáles se apoyan solo en los límites de la memoria guest debe
confirmarse contra el código integrado (`ver docs/resultados.md`: documentar aquí la
cobertura real tras la integración). Hasta entonces, AEGIS-QEMU debe
tratarse como un experimento, no como una frontera de seguridad para correr
código hostil.

## 8. Herramientas guest

### Ensamblador (`assembler.rs`)

Sintaxis: etiquetas `label:`, comentarios con `#` o `;`, registros
`r0`..`r31`, instrucciones en minúscula (`add rd, rs1, rs2`,
`addi rd, rs1, imm`, `load64 rd, imm(rs1)`, `store64 rsrc, imm(rbase)`,
`jmp label`, `jz rs1, label`, `jal rd, label`, `jmpreg rs1`, `ecall imm`,
`halt`, `nop`), pseudo-instrucciones (`li rd, imm32`, `mv rd, rs`,
`j label`, `ret` = `jmpreg r31`) y directivas de datos (`.asciz "texto"`,
`.ascii`, `.align`). La salida es el mismo `Vec<Word>` que consume el
verificador: ensamblar no exime de verificar.

### AegisLang (`lang.rs`)

Lenguaje imperativo mínimo que compila a bytecode AEGIS verificado y
termina en `halt`: `let x = expr;`, asignación, `while`, `if`/`else`,
`print(expr)` (entero decimal + salto de línea, vía rutina emitida que usa
`putc`), `putc(expr)`, `return expr`; expresiones con `+ - * /`,
comparaciones `< == !=` y enteros de 64 bits, con las variables asignadas
a registros. Sin funciones, sin arrays, sin cadenas como valores: es el
mínimo para escribir programas sin bajar al ensamblador, no un lenguaje
generalista.

### Cargador (`loader.rs`)

Convierte entre bytes y palabras en little-endian (`load_words`,
`words_to_bytes`) para guardar y cargar programas binarios. No hay formato
de ejecutable con cabeceras, secciones ni relocalizaciones: un binario es
simplemente la secuencia de instrucciones.

### Shell guest (`guest.rs`, `guest/shell.aegis`)

La shell está escrita en ensamblador AEGIS, se embebe en el binario con
`include_str!`, se ensambla y verifica al arrancar, y corre sobre el
intérprete de referencia hablando con la UART. Es un programa guest
ordinario: no tiene privilegios especiales ni acceso al host más allá de
las `ecall` de §6. No es un shell Unix: no hay procesos, ni tuberías, ni
sistema de ficheros que explorar.

### Benchmarks (`bench.rs`)

Programas generados por código (bucle de suma y Fibonacci) para comparar
los tres motores con la misma carga. Las cifras van en §5.4 cuando la
integración las mida.

## 9. Mapa de módulos

| Archivo | Responsabilidad |
|---|---|
| `src/isa.rs` | `Word`, `Opcode`, `Decoded`, `decode`/`encode` |
| `src/verifier.rs` | verificación estática del bytecode |
| `src/caps.rs` | tabla de capacidades y revocación |
| `src/memory.rs` | memoria guest plana con accesos seguros |
| `src/uart.rs` | UART emulada (entrada/salida por bytes) |
| `src/timer.rs` | temporizador de ticks |
| `src/devices.rs` | despacho de `ecall` a UART/timer/exit |
| `src/interp.rs` | VM e intérprete de referencia |
| `src/threaded.rs` | intérprete predecodificado para benchmarks |
| `src/jit_x86.rs` | JIT a x86_64 (memoria ejecutable vía `mmap`) |
| `src/jit_aarch64.rs` | JIT a aarch64 (memoria ejecutable vía `mmap`) |
| `src/loader.rs` | binarios: bytes LE ⇄ palabras |
| `src/assembler.rs` | ensamblador AEGIS |
| `src/lang.rs` | compilador de AegisLang |
| `src/guest.rs` | shell guest embebida |
| `src/bench.rs` | programas de benchmark |
| `src/lib.rs`, `src/main.rs` | integración y CLI (coordinador) |
| `guest/shell.aegis` | fuente de la shell en ensamblador AEGIS |

Sin dependencias externas: todo lo anterior es Rust estándar (y, en los
JIT, syscalls directas para la memoria ejecutable).

## 10. Limitaciones y no-objetivos

- **No emula hardware real ni corre SO existentes.** Sin x86/ARM/RISC-V,
  sin Linux, sin firmware, sin BIOS/UEFI.
- **Sin KVM** ni aceleración por hardware de ningún tipo.
- **Una CPU guest**, sin SMP, sin interrupciones ni excepciones
  recuperables: todo fault detiene la VM.
- **Sin MMU**: memoria plana, sin paginación ni protección entre código y
  datos, tamaño fijo al crear la VM.
- **Dispositivos mínimos**: UART y ticks. Sin disco, red, pantalla, audio
  ni reloj de pared.
- **ISA pequeña**: sin flotante, sin división con signo, inmediato de 9
  bits, sin atómicas ni vectores.
- **Motores rápidos sin E/S**: `threaded` y los JIT no soportan `ecall`;
  los programas con dispositivos corren en el intérprete de referencia.
- **JIT solo en x86_64 y aarch64**, y solo para el subconjunto de opcodes
  que cada backend implemente; fuera de ahí, intérprete.
- **Seguridad no auditada**: verificador y capacidades reducen la
  superficie, pero esto no es una sandbox certificada para código hostil.
- **Rendimiento sin medir todavía**: ver los `ver docs/resultados.md` de §5.4. La
  comparación válida es entre nuestros motores, no contra QEMU+KVM.

## 11. Cómo correr (resumen)

```sh
cargo test                    # tests unitarios de cada módulo
cargo run --release -- shell  # shell guest sobre el intérprete
cargo run --release -- bench  # comparativa de motores (bench.rs)
cargo run --release -- lang programa.aegislang   # compila y corre AegisLang
```

La CLI exacta la fija la integración en `src/main.rs`
(`ver docs/resultados.md`: confirmar subcomandos y flags finales y sincronizar este
resumen y el README).
