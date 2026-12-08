# Comparación honesta: intérprete vs threaded vs JIT, y contra QEMU TCG

Sin humo: este documento deja la tabla y el método para las cifras internas
(las pone integración, cuando los tres motores compilen juntos) y mide lo
único comparable de forma simple contra QEMU. Donde no hay cifra, pone
**PENDIENTE**; donde la cifra es ruidosa, se dice cuánto.

## 1. Qué es cada cosa (el alcance manda)

| | AEGIS-QEMU | QEMU (TCG, sin KVM) |
|---|---|---|
| ISA guest | Propia, mínima: 23 opcodes, 32 registros `u64`, palabra de 32 bits (ver `SPEC.md`) | ISA real completa (x86-64, AArch64, …): modos privilegiados, MMU/TLB, excepciones, flags, SIMD, etc. |
| Memoria | Un `Vec<u8>` plano, chequeo de rango en load/store | RAM + MMIO + ROM, traducción de direcciones, dispositivos mapeados |
| Dispositivos | UART y timer vía `ecall` (5 syscalls) | Buses, disco, red, gráficos, controladores de interrupción, firmware, DTB/ACPI… |
| Software guest | Programas propios (shell AegisLang/ensamblador) | Sistemas operativos reales: p. ej. Linux Alpine sobre x86 |
| Verificación previa | Bytecode verificado antes de ejecutar (`verifier.rs`) | Ninguna: ejecuta código máquina arbitrario, con sus fallos en runtime |

Consecuencia directa: **AEGIS-QEMU no puede arrancar Alpine y QEMU no
ejecuta bytecode AEGIS**. No son sustitutos; cualquier "X veces más rápido
que QEMU" sin especificar programa, ISA y alcance es humo.

### Lo que NO es comparable

- **Arranque de Alpine en QEMU TCG (~4,0 s, medido antes; dato aportado
  por coordinación, no reproducido aquí)** contra arrancar un programa
  AEGIS. Esos ~4 s incluyen firmware, descompresión y arranque del kernel
  Linux, drivers, init y shell, emulando x86 completo con dispositivos.
  AEGIS carga unas palabras en un `Vec` y ejecuta. Compararlos sería como
  comparar arrancar un PC con llamar a una función: el número menor no
  significa "mejor emulador", significa "hace muchísimo menos". Y al revés:
  para correr Alpine, AEGIS no es lento, es que no puede.
- **Minstr/s entre ISAs distintas como ranking.** Una instrucción AEGIS
  (p. ej. `add` de 64 bits sin flags) no cuesta ni significa lo mismo que
  una AArch64 (`subs` actualiza flags, puede generar excepciones, pasa por
  la maquinaria de traducción de TCG con bloques, TLB y estado de CPU
  completo). El ritmo de bucle de la §3 es contexto de orden de magnitud,
  no una clasificación.
- **Coste fijo de proceso.** QEMU crea una máquina (aunque sea mínima);
  AEGIS-QEMU es una librería dentro de un proceso Rust. El baseline de la
  §3 no debe restarse ni compararse contra `Vm::new` como si fueran lo
  mismo.

## 2. Comparación interna: intérprete vs threaded vs JIT

Esto sí es comparable, porque los tres ejecutan **el mismo programa AEGIS**
con la misma semántica. Condiciones de justicia que integración debe
cumplir y declarar:

- Mismo programa de `bench.rs` (`loop_program(N)` y `fib_program(n)`),
  mismo `mem_bytes`, mismo `max_steps` sin alcanzarlo.
- **Resultado verificado antes de cronometrar**: registros finales (y suma
  esperada) idénticos en los tres motores. Un motor rápido que calcula
  otra cosa no cuenta.
- Programa de bench sin `ecall`: por `SPEC.md`, threaded no tiene UART
  (`Ecall` = Halt/fault documentado) y el JIT devuelve `None`/`Err` ante
  `Ecall`. Si el programa usara `ecall`, la comparación sería inválida.
- Tiempos separados: (a) preparación — verificación en `Vm::new`,
  predecodificación en threaded, `compile`+`mmap` en JIT — y (b) ejecución
  pura. También el total frío (a+b): para programas cortos el JIT puede
  perder contra el intérprete, y eso hay que publicarlo igual.
- Declarar si el conteo de pasos incluye el `halt` final en cada motor
  (`Vm.steps`, el `u64` de `run_fast` y el de `JitProgram::run` deben
  significar lo mismo o decirse la diferencia).
- Build `--release` (perfil del `Cargo.toml`: LTO fat, `opt-level=3`),
  calentamiento previo, ≥7 repeticiones, mediana **y** mínimo, reloj
  monótono, `N` bastante grande para que cada corrida dure ≳100 ms, sin
  salida por UART dentro de la zona cronometrada, y host/carga declarados
  (ver el ruido de la §3: en un host compartido y cargado, las medianas se
  mueven ×2).
- En este host (x86_64) solo aplica `jit_x86`; `jit_aarch64` requiere un
  host AArch64 real (que QEMU emule AArch64 no lo convierte en host).

### Tabla (cifras: integración)

Programa: `loop_program(N)`, N = PENDIENTE · pasos guest totales = PENDIENTE
· host = PENDIENTE · resultado verificado: PENDIENTE

| Motor | Preparación (mediana) | Ejecución mediana | Ejecución mín. | ns/paso guest | Mpasos/s | Speedup vs intérprete | Notas |
|---|---|---|---|---|---|---|---|
| Intérprete (`interp::Vm::run`) | PENDIENTE | PENDIENTE | PENDIENTE | PENDIENTE | PENDIENTE | 1,0× | Con dispositivos/`ecall` disponibles |
| Threaded (`threaded::run_fast`) | PENDIENTE | PENDIENTE | PENDIENTE | PENDIENTE | PENDIENTE | PENDIENTE | Predecodificado, sin UART |
| JIT x86-64 (`jit_x86`) | PENDIENTE | PENDIENTE | PENDIENTE | PENDIENTE | PENDIENTE | PENDIENTE | Sin `ecall`; `compile` aparte |
| JIT AArch64 (`jit_aarch64`) | N/A en host x86_64 | N/A | N/A | N/A | N/A | N/A | Medir en host AArch64 |

Repetir la tabla para `fib_program(n)` (n = PENDIENTE): un bucle de suma
favorece a quien mejor haga bucles apretados; fib ejercita llamadas/saltos
y da una segunda foto menos sesgada. Ninguna de las dos representa cargas
con mucha memoria: si se quiere eso, hace falta un tercer programa con
load/store, y decirlo.

## 3. Contra QEMU TCG: lo medido aquí

En esta máquina QEMU sí está instalado, pero solo la variante ARM:
`qemu-system-aarch64` 8.2.2 (Debian), **sin** `qemu-system-x86_64`, sin
`/dev/kvm` y con `tcg` como único acelerador. Por tanto el arranque de
Alpine x86 (~4,0 s) no se pudo ni se intentó reproducir aquí.

Lo comparable de forma simple que sí se midió, con
[`scripts/compare-qemu.sh`](../scripts/compare-qemu.sh): un guest
bare-metal AArch64 mínimo (sin firmware ni kernel; máquina `virt`,
`-cpu cortex-a72`, 128 MiB, `-nodefaults -nic none`, 1 vCPU) que ejecuta
`suma += n; n -= 1; b.ne` — 3 instrucciones guest por iteración, sin tocar
memoria en el bucle y con la MMU sin activar, lo cual **favorece** a QEMU
frente a una carga tipo Linux — y sale por semihosting. El script valida
código de salida 0 y la salida `done` en cada corrida.

Host: Linux x86_64, 4 vCPU AMD EPYC 9D25, **compartido y cargado durante
la medición** (load average ≈ 2,9; otros agentes compilando en paralelo).
El ruido no es un detalle: domina el resultado.

| Corrida | N=1 (coste fijo aprox.) | N=10⁷ | N=10⁸ | Ritmo incremental 10⁷→10⁸ |
|---|---|---|---|---|
| A (`REPS=7`) | mediana 96 ms, mín. 41 ms | mediana 191 ms, mín. 118 ms | mediana 1 194 ms, mín. 726 ms | 11,1 ns/iter · 90 Miter/s · 269 Minstr/s |
| B (`REPS=5`, minutos después) | mediana 271 ms, mín. 189 ms | mediana 566 ms, mín. 353 ms | mediana 1 110 ms, mín. 986 ms | 6,0 ns/iter · 165 Miter/s · 496 Minstr/s |
| Sonda previa (1 corrida/tamaño) | 40 ms | 70 ms | 291 ms | ≈2,4 ns/iter · ≈410 Miter/s · ≈1 220 Minstr/s |

Lectura honesta de esa tabla:

- El coste fijo de proceso + máquina `virt` mínima + TCG + semihosting es
  de **decenas a cientos de ms** según la carga del host (mínimo observado:
  41 ms). Es una cota baja: una máquina QEMU típica con firmware, disco y
  red cuesta más, y arrancar un SO, segundos (los ~4,0 s de Alpine).
- El ritmo del bucle entero bajo TCG en este host quedó entre
  **≈90 y ≈410 Miter/s** según la corrida y la carga. Publicar una sola
  cifra de ahí sería elegir la que conviene. Integración debería repetir
  `scripts/compare-qemu.sh` en un host tranquilo y publicar mediana,
  mínimo y carga.
- Ni siquiera la cifra buena es un ranking contra AEGIS: son ISAs,
  semánticas por instrucción y alcances distintos (§1). Sirve para saber
  en qué orden de magnitud vive un bucle simple en TCG y cuánto cuesta
  solo levantar la máquina, nada más.

## 4. Qué se puede afirmar y qué no

Sí, cuando integración ponga las cifras de la §2 con ese método:

- "En este host, para este programa AEGIS verificado, threaded/JIT ejecutan
  a X Mpasos/s frente a Y del intérprete (speedup Z×), con coste de
  preparación de W."
- "Levantar una máquina QEMU mínima y ejecutar un bucle bare-metal cuesta
  decenas de ms antes de la primera instrucción útil; un programa AEGIS
  no tiene ese coste de máquina porque no emula una máquina."

No:

- "AEGIS-QEMU es más rápido que QEMU" a secas, ni un factor derivado del
  arranque de Alpine o del bucle AArch64.
- Extrapolar el bucle de suma a cargas con memoria, `ecall`/UART o
  programas grandes sin medirlas.
- Cifras de JIT AArch64 medidas sobre QEMU: eso mediría QEMU, no el JIT.

## 5. Reproducir

```sh
scripts/compare-qemu.sh                  # REPS=5 por defecto
REPS=7 scripts/compare-qemu.sh
AEGIS_BENCH_CMD="<comando de bench de integración>" scripts/compare-qemu.sh
```

Si `qemu-system-aarch64` no está instalado, el script lo dice y sale con
código 1 sin inventar ninguna cifra.
