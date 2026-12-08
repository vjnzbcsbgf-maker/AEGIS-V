# 12 — Assembly tuneado: dónde ayuda en arranque/syscalls Linux y dónde no

> Rol 12/15. Inspeccionado: `AEGIS-OS/docs/assembly.md`,
> `AEGIS-OS/staging/crates/{aegis-init,aegis-shell}/src/asm_sys.rs` (idénticos),
> sus usos en `main.rs`, perfiles Cargo, y en `AEGIS-QEMU`:
> `src/asm_x86.rs`, `src/asm_aarch64.rs`, `src/jit_x86.rs`, `src/jit_aarch64.rs`.
> Conclusión corta: **el Assembly ya presente es correcto y barato de
> mantener, pero no acelera el arranque de forma medible. Lo que sí gana es
> hacer menos syscalls (agrupar), no hacer la misma syscall en Assembly.**

## 1. Qué hay hoy

Un solo primitivo, duplicado en init y shell: `write(2)` cruda con inline
asm de Rust, sin libc, sin lock de `std` y sin formateo:

- x86-64: `syscall`, `rax=1`, args `rdi/rsi/rdx`, clobbers `rcx`/`r11`
  declarados, sin `preserves_flags` (correcto: `syscall` destruye RFLAGS).
- AArch64: `svc #0`, `x8=64`, args `x0/x1/x2`, retorno en `x0`.
- Otras arquitecturas: fallback a `std::io::Write`.
- Usos: prompt `aegis# ` de la shell y log `[aegis-init] ...` del PID 1.
- El resto de syscalls del arranque (mount, mknod, sethostname, reboot,
  fork/exec vía `std::process::Command`) va por FFI a musl o por `std`, y
  está bien así: ver §3.

En `AEGIS-QEMU` el mismo patrón está más pulido (`raw_write`/`raw_write_all`
en `asm_x86.rs`/`asm_aarch64.rs`) y además hay Assembly con valor real fuera
del arranque Linux: `lfence; rdtsc` (x86) y `mrs cntvct_el0`/`cntfrq_el0`
(AArch64) para medir sin vDSO, `pause`/`yield` en spin-loops, y la secuencia
`dc cvau` → `dsb ish` → `ic ivau` → `dsb ish` → `isb` para publicar código
JIT en AArch64 (en x86 la icache es coherente y no hace falta flush). Eso es
corrección/medición, no velocidad de boot, y es el modelo a seguir: Assembly
solo donde la instrucción no tiene equivalente en Rust seguro.

## 2. La medición previa: 1–2 %, dentro del ruido

Host x86-64, `/dev/null`, 300.000 writes de 7 B, 5 trials
(`AEGIS-OS/docs/assembly.md`):

| Ruta | ns/op (mediana aprox.) |
|---|---:|
| Assembly `write` cruda | ~318–322 |
| Rust `std::io::Write::write_all` | ~324–327 |

Diferencia ~1–2 % (≈2–9 ns/op), **dentro del ruido**: el coste es el trap al
kernel y el trabajo del kernel, idénticos en ambas rutas; Rust optimizado
(LTO, `opt-level=z/s`, `panic=abort`, musl estático) ya genera casi el mismo
código, y el tamaño de binario no cambió (init 500.400 B, shell 520.952 B).

Puesto en contexto de arranque: el prompt es **1 write**. Ahorrar ~5 ns sobre
una mediana de boot de 4,022 s (QEMU x86-64 TCG) o 2,056 s (QEMU aarch64
TCG) es ~1e-9 del total. Harían falta ~200.000 writes para ahorrar 1 ms a
ese ritmo, y en consola serie real (115200 baudios ≈ 87 µs/byte) el cable
domina por 4 órdenes de magnitud sobre cualquier diferencia de userspace.

La segunda medición, en `asm_x86.rs` de AEGIS-QEMU (VM compartida, ruidosa),
confirma lo mismo y añade el dato clave: `raw_write` 1 B a `/dev/null`
~0,65–1,15 µs vs `File::write_all` ~0,96–1,05 µs (solapados), mientras que
`stdout().lock()` + `write_all`/`print!` de 1 B midieron ~60/141 ns **porque
el `LineWriter` bufferiza y no hace syscall por byte**. Es decir:
**bufferizar/agrupar gana ~10×; el Assembly gana ~1–2 %.** La optimización
es el número de traps, no quién emite la instrucción.

## 3. Dónde sí ayuda (o no cuesta) en un Linux mínimo

1. **Prompt y log del PID 1 (lo ya hecho).** No por velocidad: elimina lock
   y formateo de `std` en la ruta que debe funcionar siempre, también con
   la consola muerta o tras un fork. Conservar tal cual; coste ~0.
2. **Contextos donde `std`/libc no son seguros o no existen todavía:**
   handler de señal (solo async-signal-safe: `write` cruda sí, `println!`
   no), hijo entre `fork` y `exec` (`pre_exec`: sin alloc ni locks),
   mensajes de pánico/error antes de que `std` esté inicializado, y un
   hipotético binario `no_std` sin libc. Ahí la syscall cruda es
   corrección, no tuning.
3. **Medición de baja perturbación:** `rdtsc`/`cntvct_el0` para instrumentar
   fases del init sin pagar `clock_gettime`. Con cautelas ya documentadas
   en AEGIS-QEMU: `lfence` serializa (mide bien, perturba), `cntvct_el0` a
   19,2 MHz cuantiza a ~52 ns/tick (medir N repeticiones y dividir), y la
   frecuencia se lee de `cntfrq_el0`, nunca se asume.
4. **Hints y barreras sin equivalente seguro:** `pause`/`yield` en
   spin-loops (energía/contención SMT, no latencia), y la secuencia de
   limpieza de icache al publicar JIT en AArch64. Solo en fronteras
   (publicar código, abrir/cerrar medición), nunca por instrucción/byte.
5. **Bucles calientes de CPU pura, solo si un perfil lo demuestra:**
   checksum/CRC, escaneo de buffers (tipo `memchr`), descompresión en
   userspace. Hoy el arranque no tiene ninguno: la descompresión del
   initramfs la hace el kernel (ya con rutinas optimizadas) y el parser de
   la shell espera a la tty. Si algún día aparece uno, primero probar
   auto-vectorización/intrínsecos del compilador y las rutinas de musl;
   Assembly a mano solo con benchmark A/B que lo justifique.
6. **Reducir syscalls, usando la primitiva que sea:** es la única palanca
   real en esta capa. Ejemplos concretos encontrados al inspeccionar:
   - `log()` en `aegis-init` hace **3 `asm_write_all`** por línea (prefijo,
     mensaje, `\n`) = 3 traps. Un solo buffer en pila o un `writev` lo deja
     en 1: ahorra ~2×320 ns por línea, ~100× más que el Assembly en sí.
   - El banner de arranque usa ~9 `println!` seguidos; un único `write` del
     bloque completo hace lo mismo con 1 trap (y menos riesgo de entrelazado
     con printk en la misma consola).
   - Igual para la salida de builtins que hoy mezclan `println!` por línea.

## 4. Qué NO hacer

- **No reescribir en Assembly las syscalls de arranque** (mount, mknod,
  sethostname, reboot, execve…): se ejecutan una vez, su coste está en el
  kernel (crear el superbloque de proc/sysfs/tmpfs, cargar el ELF del
  shell), y la FFI a musl ya emite la misma instrucción. Ganancia esperada:
  nanosegundos sobre milisegundos; coste: duplicar ABI por arquitectura y
  perder el manejo de `errno` de libc.
- **No hacer syscall cruda donde hay vDSO:** `clock_gettime`,
  `gettimeofday`, `getcpu` y `time` vía vDSO no entran al kernel; un
  `syscall`/`svc` a mano para eso es **más lento** que libc, no menos.
  (Excepción: leer el contador hardware para medir, §3.3.)
- **No escribir `_start` propio ni quitar el runtime musl/Rust** para
  "arrancar antes": el `_start` de musl ya es mínimo; reescribirlo arriesga
  TLS, alineación de pila, `auxv`/args/env y relocalizaciones PIE por
  microsegundos no medibles frente a segundos de kernel. Si el objetivo
  fuera tamaño de initramfs, se mide tamaño y tiempo de descompresión/
  page-faults antes de tocar nada.
- **No Assembly decorativo en parser, lectura de línea, builtins ni
  utilidades:** el cuello es la tty/serie y las syscalls; Rust con LTO ya
  es equivalente. Cada bloque `asm!` es `unsafe`, específico de
  arquitectura y hay que mantenerlo en x86-64 **y** AArch64 con fallback.
- **No `write` por byte** en ninguna ruta (putc del guest, eco de la shell,
  logs): acumular y volcar en bloque. Es el error que la medición de
  AEGIS-QEMU ya cuantificó (~10×).
- **No barreras (`isb`/`dsb`/`lfence`) en rutas calientes** ni por
  instrucción: vacían/ordenan el pipeline; solo en fronteras de medición o
  publicación de código.
- **No desactivar mitigaciones (`mitigations=off`) ni tocar `pti`/`vsyscall`
  en nombre del Assembly:** eso abarata el trap a costa de seguridad y es
  una decisión de perfil de amenaza, no de tuning; fuera de VM desechable,
  no.
- **No optimizar sin medir en el objetivo:** cifras de host x86-64 a
  `/dev/null` no predicen consola serie en QEMU TCG ni el A53 del Uno Q
  (donde una syscall es del orden de microsegundos). Toda propuesta nueva
  entra con A/B en la máquina y consola reales, mediana y p95, o no entra.

## 5. Detalles de corrección detectados (baratos de arreglar)

- `asm_write_all` de AEGIS-OS **no reintenta ante `-EINTR`**: cualquier
  `n <= 0` corta y devuelve el error. En PID 1/shell con señales (SIGCHLD,
  SIGINT) un write interrumpido perdería el resto del mensaje. La versión
  de AEGIS-QEMU (`asm_aarch64::raw_write_all`) ya lo hace bien: reintenta
  `-EINTR`, trata `0` con buffer no vacío como `-EIO` y ataja buffer vacío
  sin trap. Portar ese comportamiento a ambos `asm_sys.rs` (o, mejor, un
  único módulo compartido en vez de dos copias idénticas que pueden
  divergir).
- Al agrupar el log en un solo write (§3.6) se mantiene la propiedad de no
  entrelazar líneas con otros escritores de la consola; con 3 writes no
  está garantizada.

## 6. Recomendación para AEGIS-LINUX

1. Mantener la `write` cruda actual para prompt/log/pánico (correcta, coste
   cero, ya medida), con el arreglo de `EINTR` y el log en 1 solo write.
2. Presupuesto de Assembly nuevo: solo instrucciones sin equivalente seguro
   (contadores, hints, barreras de icache) o un bucle caliente demostrado
   por perfil con A/B. Nada de syscalls de arranque en Assembly.
3. La palanca de arranque está en otra parte: menos trabajo del kernel
   (drivers `=y` mínimos, `quiet`, initramfs pequeño), menos syscalls en
   userspace (agrupar salida, cero `modprobe`/scripts antes del prompt) y
   no esperar red/servicios antes del prompt. El Assembly, como mucho,
   aporta el último 1–2 % de una ruta que ya es el 0,000001 % del boot.
