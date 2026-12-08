# 08 — Cargador ELF y compatibilidad de programas

**Rol 8/15. Fecha de inspección: 2026-12-07. Alcance: solo este documento.**
Fuentes inspeccionadas: `AEGIS-QEMU/src/loader.rs`, `isa.rs`, `verifier.rs`,
`devices.rs`, `interp.rs`, `assembler.rs`, `SPEC.md`, `guest/shell.aegis`,
`guest/os.aegis` y `docs/guest-os.md`.

## Veredicto en una frase

**Un cargador ELF es la parte fácil y casi irrelevante del problema: sin un
compilador que genere código AEGIS-V, una ABI definida y una libc/syscalls
compatibles, cargar un ELF no ejecuta ningún programa real de Alpine/Linux —
ni recompilado, porque hoy no existe con qué recompilarlo.**

Hay que separar cuatro cosas que suelen confundirse:

| Capa | Qué es | Estado en AEGIS-V |
|---|---|---|
| **ISA** | Instrucciones que la CPU/VM entiende | Propia: 23 opcodes, palabra de 32 bits, 32 registros u64 (`isa.rs`). Incompatible con x86-64 y AArch64. |
| **Formato de archivo** | Contenedor: ELF, raw, PE… | Raw sin cabecera (`loader.rs`). ELF no aportaría instrucciones nuevas. |
| **ABI** | Convención de llamada, pila, paso de argumentos, syscalls, layout de proceso | No definida como ABI de proceso: solo convenciones internas (r31 = retorno, r10/r11/r12 en ecalls). Sin pila definida, sin `argc/argv/envp`. |
| **libc + kernel** | `printf`, `malloc`, archivos, procesos, señales… | No existe. Hay 5 ecalls: `putc`, `getc`, `exit`, `ticks`, `puts`. |

Un binario Alpine x86-64/ARM falla en la **primera** capa y en todas las
demás. Cambiar el contenedor a ELF no arregla ninguna.

## 1. Estado actual del cargador (inspeccionado)

`src/loader.rs` (174 líneas, la mayoría tests) hace exactamente dos cosas:

- `load_words(bytes)`: interpreta el archivo como palabras `u32`
  little-endian consecutivas. Sin magic, sin cabecera, sin metadatos.
  La primera palabra es la instrucción en `pc = 0`. Solo valida que el
  tamaño sea múltiplo de 4.
- `words_to_bytes(words)`: la inversa exacta.

La carga real ocurre en `interp.rs`:

- `Vm::new(program, mem_bytes)`: verifica todo el programa con
  `verifier::verify_only` y lo copia a memoria guest en offset 0.
  Registros a cero, `pc = 0`. No hay entry point configurable.
- `Vm::new_image(program, code_len, mem_bytes)`: variante con datos tras el
  código; solo se verifican las primeras `code_len` palabras, pero toda la
  imagen se copia contigua a offset 0. Es lo que usa la shell
  (`guest/shell.aegis`, imagen de 9216 bytes en `main.rs`).

Lo que **no** existe en el cargador actual:

- Segmentos/secciones con permisos (R/W/X separados): código y datos viven
  en la misma memoria plana; la ejecución lee de `program: Vec<Word>`
  (separado de `mem`), así que un store guest no puede modificar el código
  en ejecución, pero tampoco hay W^X declarado ni protección entre zonas.
- `.bss` (memoria a cero sin ocupar archivo), entry point ≠ 0, relocalización,
  símbolos, información de depuración, TLS, constructor/destructores.
- Pila inicial, `argc/argv/envp`, auxv, heap/`brk`. Los programas actuales
  usan direcciones fijas (la shell pone su buffer de línea en `0x2000`).
- Detección de formato: un ELF de Alpine pasado a `load_words` se
  "cargaría" como palabras si su tamaño es múltiplo de 4, y el verificador
  lo rechazaría casi seguro por opcode desconocido o campos no canónicos.
  No hay un error claro de "esto es un ELF x86-64, ISA incompatible".

El verificador (`verifier.rs`) exige encoding canónico (campos sin uso a
cero), opcodes conocidos y saltos relativos dentro del programa. Eso es una
ventaja de seguridad real que cualquier formato futuro debe conservar:
**todo código cargado, venga de ELF o de formato propio, debe pasar por el
verificador antes de ejecutarse.**

## 2. Por qué "recompilar a AEGIS-V" hoy no es posible para programas reales

Recompilar un programa en C/Rust exige un backend de compilador para la ISA.
Hoy no hay backend de LLVM ni de GCC para AEGIS-V, ni target de rustc.
Lo que hay es: ensamblador propio, AegisLang (lenguaje mínimo: enteros,
`while/if`, `print`; sin punteros, sin structs, sin strings reales, división
y comparación solo sin signo según `docs/language.md`) y traducción manual.

Además, la ISA actual tiene carencias que un backend necesitaría resolver
con secuencias de emulación o con cambios de ISA:

- **Inmediato de 9 bits con signo** (`imm9`, −256..255) y **saltos relativos
  de ±256 instrucciones** (~1 KiB). Una función grande o una llamada lejana
  necesita trampolines: el guest OS ya los usa a mano (`relay_1_…`,
  `relay_2_…` en `guest/os.aegis`). Un linker tendría que insertarlos
  automáticamente (relajación), algo que ELF por sí solo no hace.
- **Sin `lui/auipc`-equivalente**: cargar una constante de 32 bits o la
  dirección de un dato requiere la expansión de `li` del ensamblador
  (varias instrucciones). Sin direccionamiento relativo a PC, el código
  independiente de posición (PIE) es incómodo: las direcciones de datos
  son absolutas desde offset 0.
- **`pc` es índice de instrucción, no dirección de byte**, mientras que los
  punteros a datos son direcciones de byte. `Jal` guarda `pc+1` (índice) en
  el registro de retorno y `JmpReg` salta a un índice. En C, un puntero a
  función y un puntero a dato viven en el mismo espacio de direcciones;
  aquí son dos espacios distintos con unidades distintas. Esto rompe
  supuestos de C (p. ej. guardar una dirección de retorno en la pila junto
  a datos es posible, pero `dlsym`, callbacks genéricos, `setjmp/longjmp`,
  tablas de vtables y cualquier aritmética sobre punteros a función quedan
  fuera o exigen una convención especial documentada).
- **Aritmética incompleta para C**: solo `DivU` (sin signo), sin resto
  (`%`), sin división con signo, sin `Slt` con signo, sin multiplicación
  alta (`mulh`), sin desplazamientos aritméticos a la derecha. Todo
  emulable por software, pero el backend/libc debe aportar rutinas
  (`__divdi3`, `__moddi3`, …) como hace un target sin esas instrucciones.
- **Memoria**: solo `Load64/Store64/Load8/Store8`. Sin cargas de 16/32 bits
  ni extensión de signo: leer un `int` o un `short` exige cargar 64 bits y
  enmascarar/extender a mano, y un store de 32 bits exige
  leer-modificar-escribir. Viable, pero el backend debe saberlo y la ABI
  debe fijar tamaños/alineación de tipos.
- **Sin coma flotante, sin SIMD, sin atómicos**: cualquier programa que use
  `double` (muchos), hilos o locks atómicos queda fuera o necesita
  emulación soft-float completa.
- **Syscalls**: `Ecall` lleva el número en `imm9`. Los números de syscall
  de Linux llegan a ~450 y no caben en el rango útil si se quiere copiar
  la numeración de alguna arquitectura; además solo hay 5 ecalls definidos
  y cualquier otro es fault (`devices.rs`). Una ABI tipo Linux necesita
  rediseñar esto (número en registro, argumentos en registros, retorno de
  error estilo `-errno`), y decidirlo **antes** de escribir libc.

Nada de esto es imposible; es el trabajo normal de crear una arquitectura
nueva. Pero es trabajo de compilador + ABI + libc, medido en meses, no de
cargador ELF medido en días.

## 3. Formato propio vs ELF

### Opción A — Formato propio con cabecera (recomendada a corto plazo)

Evolución natural del raw actual: una cabecera pequeña y explícita.

```text
magic "AEGX" | version u16 | flags u16
entry_pc     u32   ; índice de instrucción inicial
code_words   u32   ; palabras verificables
data_offset  u32   ; dónde empieza .data/.rodata en memoria guest
data_len     u32   ; bytes en el archivo
bss_len      u32   ; bytes a cero tras data
stack_len    u32   ; pila a reservar (cuando exista convención)
heap_len     u32   ; o 0 = sin heap
caps_manifest …    ; qué ecalls/capabilities pide el programa
[código][datos]
```

Ventajas: trivial de parsear sin dependencias (coherente con el proyecto),
el verificador sigue siendo la puerta, el manifiesto de capabilities encaja
con el modelo AEGIS (un programa declara que solo necesita `puts`/`exit`),
y no se finge compatibilidad que no existe. Inconvenientes: ninguna
herramienta externa lo entiende; hay que escribir las propias
(`readelf`-equivalente mínimo, desensamblador ya casi existe vía `isa.rs`).

### Opción B — ELF64 estático como contenedor

Un subconjunto estricto: `ET_EXEC`, sin `PT_INTERP` (nada de enlazado
dinámico), solo segmentos `PT_LOAD`, entry point, y un `e_machine` propio
(no hay número oficial asignado para AEGIS-V; habría que usar un valor
experimental y documentarlo — ningún `readelf` del sistema lo nombraría
bien sin parchear binutils).

Ventajas: si algún día existe un backend LLVM, LLVM ya emite ELF y sus
herramientas (lld, objdump) funcionarían; secciones, símbolos y DWARF
vendrían "gratis". Inconvenientes hoy: parsear ELF bien (validar offsets,
tamaños, solapes, overflow, permisos) son unas 300–600 líneas de Rust
cuidadoso con superficie de ataque, para cargar programas que **nadie puede
producir** porque no hay compilador que emita ELF AEGIS-V. Sería un
contenedor vacío.

### Recomendación

1. **Ahora**: formato propio v1 con cabecera (opción A), manteniendo el raw
   actual para benchmarks/shell. El cargador detecta magic y da errores
   claros: si ve `\x7fELF`, decir "ELF de otra ISA: no ejecutable en
   AEGIS-V" en vez de un error de verificador críptico.
2. **Si se construye un backend LLVM** (la única vía realista a recompilar
   C/Rust de verdad): adoptar ELF64 estático en ese momento, reutilizando
   el mismo verificador y el mismo modelo de segmentos. El cargador dual
   (propio + ELF) es barato una vez definida la ABI.
3. Nunca prometer "compatibilidad ELF" como si implicara compatibilidad
   Linux: el contenedor es lo de menos.

## 4. Ejemplo: programa Linux estático simple y su equivalente

El clásico `hello` estático en C:

```c
#include <unistd.h>
int main(void) {
    write(1, "hola\n", 5);
    return 0;
}
```

Compilado estático para x86-64, el binario contiene código máquina x86-64,
un `_start` de musl/glibc que lee `argc/argv/envp` de la pila, inicializa
TLS y llama a `main`, que llama a `write` = syscall 1 con argumentos en
`rdi/rsi/rdx`, y al salir `exit_group` (231). **Nada** de eso existe en
AEGIS-V: ni las instrucciones, ni la pila inicial, ni los números de
syscall, ni la libc.

El equivalente honesto hoy, en el ensamblador propio y con los ecalls
existentes (esto sí corre, vía `Vm::new_image`):

```asm
_start:
    li   r11, msg        ; ptr al texto (dirección de byte en memoria guest)
    addi r12, r0, 5      ; longitud
    ecall 5              ; puts(ptr=r11, len=r12)
    addi r11, r0, 0      ; código de salida
    ecall 3              ; exit(código=r11)
msg:
    .asciz "hola\n"
```

Si se quisiera una capa de compatibilidad "tipo Linux" para programas
recompilados en el futuro, el mapeo mínimo de syscalls sería algo así
(números ilustrativos de una numeración propia, no de x86-64):

| Syscall tipo Linux | Hoy | Qué falta |
|---|---|---|
| `write(1, buf, len)` | `ecall 5` puts, pero sin fd ni retorno de bytes escritos | fds, retorno, errores `-errno` |
| `read(0, buf, len)` | `ecall 2` getc, byte a byte, sin bloqueo definido | buffer, fds, EOF/bloqueo |
| `exit/exit_group` | `ecall 3` | — (suficiente) |
| `brk`/`mmap` (malloc) | nada | heap, memoria virtual o arena fija |
| `openat/close/lseek/stat` | nada | filesystem entero |
| `clock_gettime` | `ecall 4` ticks (contador de instrucciones, no reloj) | reloj real |
| `fork/execve/wait4` | nada | procesos: el salto más grande |
| `rt_sigaction`, `ioctl` (termios) | nada | señales y terminal |

Incluso el `hello` de arriba, recompilado con una libc real, arrastraría
`_start`, inicialización de libc y probablemente `set_tid_address`,
`set_robust_list`, `rseq`, `mprotect`, `arch_prctl` (glibc) o equivalentes
menores en musl. Por eso las libc serias exigen decenas de syscalls aunque
el programa sea trivial; una mini-libc propia puede recortar eso a
`write/read/exit/brk`, pero entonces ya no es "recompilar programas de
Alpine", es "portar programas a una plataforma nueva pequeña".

## 5. ¿Qué programas reales podrían recompilarse?

Por niveles, de lo que hay a lo que costaría:

**Hoy (sin trabajo nuevo): ninguno.** Solo programas escritos a mano en el
ensamblador propio o en AegisLang: la shell guest, el guest OS, benchmarks.
Reimplementaciones, no recompilaciones.

**Con formato propio v1 + ABI de proceso + mini-libc propia** (pila,
`argc/argv`, heap arena, `write/read/exit`, unas rutinas de división/resto):
utilidades tipo `true`, `false`, `echo`, `cat`, `wc`, `head`, `yes`
reescritas o portadas a mano en C-subconjunto/AegisLang ampliado. Es el
nivel "BusyBox de juguete hecho por nosotros", útil y alcanzable.

**Con un compilador C de verdad** (backend LLVM propio: es el proyecto
grande, meses de trabajo de una persona experta, o un transpilador
C→AegisLang muy limitado): programas C portables y pequeños sin coma
flotante, sin hilos, sin señales: applets individuales de BusyBox en modo
nofork/noexec, herramientas de sbase, un intérprete tipo Lua sin
`double`… (Lua usa `double` por defecto: no sin soft-float), parsers,
compresores pequeños. Cada uno necesitaría además las syscalls que use.

**Fuera de alcance realista en este proyecto**: musl/glibc completas,
coreutils completas, Python/Node, SQLite (coma flotante, mmap, locks),
cualquier cosa con hilos, red, TLS o enlazado dinámico, y por supuesto
**cualquier binario ya compilado de Alpine**, que requeriría emular
x86-64/AArch64 completo (eso es otro proyecto: un emulador de otra ISA
dentro de AEGIS-V, o usar QEMU de verdad en el host, que es justo lo que
AEGIS-QEMU decidió no ser).

La alternativa pragmática si el objetivo es "correr software Linux real en
la Uno Q" sigue siendo la que ya funciona: Linux (Debian/Alpine) en el
hardware ARM real, con AEGIS-V como VM invitada para programas propios.
AEGIS-V no sustituye a Linux; puede convivir con él.

## 6. Ruta sugerida (si se decide avanzar)

1. **Formato propio v1 + errores claros** ante ELF ajeno. Días.
2. **ABI de proceso escrita**: registro de pila, convención de llamada
   (argumentos, retorno, callee-saved), layout de memoria
   (código/datos/bss/heap/pila), `argc/argv`, y rediseño de ecall con
   número en registro y retorno `-errno`. Decisión previa a todo lo demás.
3. **Mini-libc + runtime** en ensamblador/AegisLang ampliado y 5–10
   utilidades portadas a mano. Semanas.
4. **Solo si hay ambición de C real**: evaluar backend LLVM (o adaptar la
   ISA: saltos largos, `lui/auipc`, cargas 16/32, resto/división con signo
   abaratarían mucho el backend). Meses. Entonces, y solo entonces, ELF64
   estático como contenedor.
5. En cada paso: el verificador sigue siendo obligatorio antes de ejecutar,
   y el manifiesto de capabilities decide qué ecalls puede usar cada
   programa.

## Conclusión honesta

Pedir "cargador ELF" es pedir la cerradura antes que la puerta: el
contenedor se escribe en días, pero no hay compilador que produzca
programas AEGIS-V desde código real, ni ABI, ni libc, ni syscalls tipo
Linux. Lo valioso y alcanzable es un formato propio con cabecera y
capabilities, una ABI de proceso pequeña y bien escrita, y utilidades
propias; la recompilación de programas reales es un proyecto de compilador
de meses que debe decidirse como tal, no disfrazarse de tarea de cargador.
