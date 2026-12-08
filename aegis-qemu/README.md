# AEGIS-QEMU

Una máquina virtual pequeña, escrita desde cero en Rust, para ejecutar
programas de **nuestra propia arquitectura AEGIS** (ISA heredada de AEGIS-V).

> El nombre es una referencia al *concepto* de QEMU —emular una máquina por
> software—, no a su código. **AEGIS-QEMU no contiene código de QEMU, no es
> un fork de QEMU y no usa KVM.** Es 100 % código nuestro, sin dependencias
> externas de Rust (el `Cargo.toml` no declara ningún crate).

## Lo que es, y lo que no es (honesto)

**Es:**

- Un emulador/intérprete de la ISA AEGIS: 32 registros de 64 bits (`r0`
  siempre vale 0), instrucciones de 32 bits, memoria guest plana, una UART
  y un temporizador sencillos, y llamadas al sistema (`ecall`) mínimas:
  `putc`, `getc`, `exit`, `ticks` y `puts`.
- Tres motores de ejecución sobre la misma ISA verificada:
  1. **Intérprete de referencia** (`interp.rs`): el más completo; soporta
     dispositivos y `ecall`. Es la semántica de referencia.
  2. **Intérprete rápido predecodificado** (`threaded.rs`): pensado para
     benchmarks; sin UART (`ecall` no está soportado ahí).
  3. **JIT nativo** para x86_64 y aarch64 (`jit_x86.rs`, `jit_aarch64.rs`):
     traduce el bytecode AEGIS a código máquina del host en memoria
     ejecutable propia (vía `mmap` directo, sin crates). Tampoco soporta
     `ecall`: si un programa lo usa, el JIT lo rechaza y toca usar el
     intérprete.
- Un **verificador** de bytecode que se ejecuta antes de correr cualquier
  programa: rechaza programas vacíos, opcodes inválidos, campos no usados
  con basura y saltos fuera del programa.
- Un **ensamblador** (`assembler.rs`), un **lenguaje de alto nivel**
  mínimo, AegisLang (`lang.rs`), un cargador de binarios (`loader.rs`) y
  una **shell guest** escrita en ensamblador AEGIS (`guest/shell.aegis`).

**No es:**

- ❌ **No emula x86** (ni ARM, ni RISC-V, ni ninguna CPU real). Solo ejecuta
  programas compilados/ensamblados para la ISA AEGIS.
- ❌ **No corre Linux** ni ningún sistema operativo existente. No hay MMU,
  ni paginación, ni modos de privilegio, ni interrupciones, ni disco, ni
  red, ni gráficos, ni virtio. La shell incluida es un programa guest
  nuestro, no un shell Unix: no hay procesos ni sistema de ficheros.
- ❌ **No usa KVM** ni ninguna aceleración por hardware del host. Todo se
  ejecuta por software (interpretado o JIT propio).
- ❌ No es compatible con QEMU: ni formatos de imagen, ni línea de comandos,
  ni dispositivos. Si necesitas virtualizar un SO real, usa QEMU de verdad;
  esto es un proyecto experimental para nuestra arquitectura.

## Arquitectura en una frase

```
fuente (.aegis / AegisLang / binario) ──► verificador ──► intérprete ──► UART/timer
                                                      ├─► intérprete rápido
                                                      └─► JIT x86_64 / aarch64
```

Detalle completo, ISA, mapa de módulos y decisiones de diseño en
[`docs/architecture.md`](docs/architecture.md).

## Requisitos

- Rust (edición 2021). Sin dependencias externas: `cargo build` no descarga
  ningún crate.
- Para el JIT: host x86_64 o aarch64 (en otros hosts, el intérprete sigue
  funcionando).

## Cómo correr

> Nota: los comandos siguientes son la interfaz prevista del binario
> principal; la integración puede ajustar nombres de subcomando/flags.
> `ver docs/resultados.md`: confirmar la CLI final al integrar `src/main.rs`.

### Tests

```sh
cargo test
cargo test --release
```

Resultado: `ver docs/resultados.md` tests en verde.

### Shell guest

```sh
cargo run --release -- shell
```

Arranca la shell escrita en ensamblador AEGIS sobre el intérprete de
referencia: la entrada del teclado llega por la UART emulada (`getc`) y la
salida sale por `putc`/`puts`. Es un programa guest como cualquier otro,
verificado antes de ejecutarse; no tiene acceso al host más allá de esas
`ecall`.

### Benchmarks

```sh
cargo run --release -- bench
```

Corre los programas de `bench.rs` (bucle de suma y Fibonacci) en los
motores disponibles y compara: intérprete de referencia, intérprete
predecodificado y JIT (si el host lo soporta).

| Benchmark | Intérprete | Predecodificado | JIT |
|---|---|---|---|
| Bucle de suma | ver docs/resultados.md | ver docs/resultados.md | ver docs/resultados.md |
| Fibonacci | ver docs/resultados.md | ver docs/resultados.md | ver docs/resultados.md |
| Arranque de VM (crear+verificar+correr) | ver docs/resultados.md | — | ver docs/resultados.md |

Cifras medidas en: `ver docs/resultados.md` (máquina, CPU, sistema operativo y fecha).
Sin esas cifras no afirmamos ningún rendimiento concreto: un intérprete
propio sin KVM no compite con virtualización por hardware, y no pretendemos
que lo haga.

### AegisLang

```sh
cargo run --release -- lang programa.aegislang
# o, según la CLI final: cargo run --release -- run programa.aegislang
```

AegisLang es un lenguaje imperativo mínimo que compila a bytecode AEGIS
verificado y termina en `halt`:

```text
let suma = 0;
let i = 1;
while i < 11 {
    suma = suma + i;
    i = i + 1;
}
print(suma);   // imprime el entero en decimal y un salto de línea
return suma;
```

Soporta `let`, asignación, `while`, `if`/`else`, `print(expr)`,
`putc(expr)`, `return expr`, aritmética `+ - * /`, comparaciones
`< == !=` y enteros de 64 bits. Las variables viven en registros.

### Ensamblador

```asm
# suma 5+4+3+2+1 en r10
        li    r10, 0
        li    r11, 5
bucle:  add   r10, r10, r11
        addi  r11, r11, -1
        jnz   r11, bucle
        halt
```

Sintaxis: etiquetas `label:`, comentarios con `#` o `;`, registros
`r0`..`r31`, instrucciones en minúscula y pseudo-instrucciones `li`, `mv`,
`j`, `ret`, además de directivas `.asciz`, `.ascii` y `.align`.

## Limitaciones conocidas

- **Una sola CPU guest**, sin SMP, sin interrupciones ni excepciones
  asíncronas: los fallos (acceso fuera de memoria, división por cero,
  `ecall` desconocida) detienen la VM con un `Fault`.
- **Memoria plana** de tamaño fijo elegido al crear la VM; el programa se
  copia al inicio (offset 0) de la memoria guest. Sin MMU ni protección de
  páginas entre código y datos.
- **ISA pequeña a propósito**: sin coma flotante, sin división con signo
  (solo `DivU`), sin resto como opcode, inmediato de solo 9 bits con signo
  en la codificación base (las constantes grandes se construyen con
  pseudo-instrucciones).
- **Dispositivos mínimos**: UART (entrada/salida por bytes) y temporizador
  de ticks. Nada de disco, red, pantalla ni reloj de pared.
- **JIT y motor rápido sin `ecall`**: los programas con E/S corren en el
  intérprete de referencia. El JIT además depende de la arquitectura del
  host (x86_64/aarch64).
- **Capacidades**: existe una tabla de capacidades (`caps.rs`) con emisión,
  comprobación y revocación de handles con permisos de lectura/escritura
  por rango de memoria, heredada del modelo de AEGIS-V; su grado de
  aplicación en cada ruta de ejecución se documenta en
  `docs/architecture.md` y no debe asumirse como aislamiento completo
  frente a código guest hostil. Esto es un experimento, no una frontera de
  seguridad auditada.
- Rendimiento: `ver docs/resultados.md`. Hasta medirlo, la única afirmación honesta es
  que es emulación por software sin KVM.

## Estructura

```
src/
  isa.rs          codificación/decodificación de instrucciones
  verifier.rs     verificación de bytecode antes de ejecutar
  caps.rs         tabla de capacidades (handles, permisos, revocación)
  memory.rs       memoria guest
  uart.rs         UART emulada (entrada/salida)
  timer.rs        temporizador de ticks
  devices.rs      despacho de ecall a los dispositivos
  interp.rs       intérprete de referencia (VM completa)
  threaded.rs     intérprete predecodificado para benchmarks
  jit_x86.rs      JIT a x86_64
  jit_aarch64.rs  JIT a aarch64
  loader.rs       carga de binarios (palabras LE)
  assembler.rs    ensamblador AEGIS
  lang.rs         compilador de AegisLang
  guest.rs        shell guest embebida
  bench.rs        programas de benchmark
guest/
  shell.aegis     fuente de la shell guest
docs/
  architecture.md arquitectura en detalle
```

## Licencia

`ver docs/resultados.md`: pendiente de decidir por el autor (AEGIS-V se publica como
MIT OR Apache-2.0; confirmar si AEGIS-QEMU sigue la misma).
