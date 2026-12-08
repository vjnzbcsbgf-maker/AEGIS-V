# AEGIS-QEMU en la Arduino Uno Q real

Prueba en hardware real de Mario: Uno Q en su Tailnet como `uno-q-marioo`
(aarch64, 4 núcleos, 3,6 GiB RAM, Debian 13, usuario `arduino`; SSH por
clave ya verificado el 2026-12-07). Objetivo de Mario: **arranque
< 500 ns** en la placa (referencia previa: AEGIS-V, 2.605 ns con LTO).

> **Estado al escribir esto (2026-12-07):** `src/` aún está vacío (el
> coordinador no ha integrado `lib.rs`/`main.rs`), así que **no existe
> binario y el script NO se ha ejecutado contra la placa**. Queda listo
> para correr en cuanto haya binario. El target
> `aarch64-unknown-linux-musl` ya está instalado en esta máquina.

## Cómo correrlo

```bash
cd ~/workspace/projects/AEGIS-QEMU
scripts/test-unoq.sh --dry-run   # solo cross-compila y chequea, sin ssh
scripts/test-unoq.sh             # build + scp + bench_boot/bench_exec + shell
```

El script es **no destructivo**: sube binarios estáticos musl solo a
`~/aegis-qemu-test/` en la placa, sin sudo, sin flashear, sin tocar
governor ni paquetes. Guarda logs con timestamp en `bench/unoq-<fecha>/`
(contexto de la placa, sha256 local/remoto, `--help`, cada bench, la
shell con su input, y el coste de proceso como referencia).

Contrato que espera del binario (cualquiera de las dos formas):
subcomandos `aegis-qemu bench_boot|bench_exec|shell` (acepta también
`bench-boot`/`bench-exec`), o ejemplos Cargo
`examples/bench_boot.rs` / `examples/bench_exec.rs`. La shell recibe por
stdin `help\nexit\n` (cambiable con `SHELL_INPUT=...`).

## Las cuatro definiciones de "arranque" (no mezclarlas)

El titular "< 500 ns" solo tiene sentido si se dice **cuál** de estas se
midió. Son cosas distintas y difieren en órdenes de magnitud:

| Definición | Empieza en | Termina en | Incluye | ¿<500 ns plausible? |
|---|---|---|---|---|
| **1. Lanzamiento frío completo** | llamada en proceso a crear la VM | invitado en `Halt` o listo | alloc + cero de memoria, emisión de capacidades, **verificación** del bytecode, decodificación, copia del programa, reset de regs/dispositivos, ejecución | Solo con memoria pequeña y programa corto; es la definición honesta de "crear y arrancar una VM nueva" |
| **2. Snapshot pre-verificado** | restaurar un estado ya preparado | invitado en `Halt` o listo | reset de regs/pc y de la memoria sucia desde una plantilla ya verificada/decodificada (o JIT ya compilado) | **Sí, es la vía realista** al objetivo: verificación y JIT se pagan una vez, fuera de la medición |
| **3. Arranque invitado a prompt** | VM ya creada, `run()` de la shell | primer prompt emitido por UART (listo para `getc`) | solo las instrucciones del invitado hasta el prompt (+ ecall `putc`/`puts`) | Depende de cuántas instrucciones ejecute la shell al arrancar; mide al invitado, no al host |
| **4. Proceso** | `fork`/`execve` del binario | `main` listo (o `--help` impreso) | loader del kernel, runtime de Rust, parseo de args | **No.** En Linux son decenas de µs como mínimo; jamás <500 ns. Se mide solo como referencia para no atribuírselo a la VM |

Regla de reporte: todo número que se publique lleva su definición, el
tamaño de memoria guest, el nº de palabras del programa y los pasos
ejecutados. "Arranca en X ns" sin eso no significa nada.

## Descomposición por fases

Dónde se va el tiempo en un lanzamiento frío completo (definición 1),
en orden, y qué palanca tiene cada fase:

1. **Proceso** (solo definición 4): `execve` + runtime. Fuera de la VM;
   si el bench corre dentro de un proceso ya vivo, esta fase es 0 y hay
   que decirlo.
2. **Alloc + cero de memoria guest**: coste ∝ tamaño. 128 B y 64 KiB no
   son comparables; reportar siempre el tamaño. Palanca: pool de
   memorias pre-asignadas reutilizadas (snapshot).
3. **Capacidades**: emitir handle(s) en la tabla. Barato si es un push a
   un Vec pre-asignado; caro si asigna.
4. **Verificación del bytecode**: recorre todo el programa (decode +
   campos sin uso + destinos de salto). ∝ nº de palabras. Palanca:
   pre-verificar una vez (definición 2) — pero entonces ya no es frío.
5. **Decodificación / pre-decodificación** (threaded) o **compilación
   JIT** (`mmap` + `mprotect` + emisión de código aarch64): el JIT es
   con diferencia la fase más cara del frío; nunca cabe en 500 ns.
   En snapshot va fuera de la medición, declarado.
6. **Carga del programa** a memoria guest (copia en offset 0): ∝ tamaño.
7. **Reset**: regs a cero, `pc=0`, UART/timer limpios. Barato si no asigna.
8. **Ejecución del invitado** hasta `Halt`/prompt: ∝ pasos. Para
   "arranque" debe ser el programa mínimo (o la shell hasta el prompt,
   definición 3), no un bucle de benchmark — eso es `bench_exec`.
9. **E/S y transporte**: flush de salida, ssh/scp. Nunca dentro de la
   medición en ns; el bench mide con reloj dentro del proceso en la
   placa y el script solo captura el resultado.

`bench_boot` debería reportar, si puede, el desglose 2–8 por separado
(mediana de cada fase) además del total frío y del total snapshot.
`bench_exec` mide otra cosa: rendimiento de ejecución (pasos/s o
ns/paso) con el bucle suma/fib de `bench.rs`, ya arrancado.

## Metodología en la placa

- Medir **dentro del proceso** en la Uno Q (`Instant`/`clock_gettime`
  monotónico), nunca desde el ssh: la latencia de red es ms.
- Calentamiento previo + muchas iteraciones; reportar **mediana y p95**
  (y mínimo solo como suelo), no una sola corrida.
- Repetir el script 3 veces y quedarse con la mediana de medianas; la
  placa puede tener ruido térmico/de fondo y el script no cambia el
  governor (no destructivo), así que el ruido se documenta, no se oculta.
- Anotar siempre: definición (1–4), memoria guest, palabras del
  programa, pasos, y el contexto de placa que captura el script
  (`uname`, `nproc`, `lscpu`) en `00-placa.txt`.
- Comparación válida con los 2.605 ns de AEGIS-V solo si es la misma
  definición, mismo tamaño de memoria y mismo programa; si no, decir en
  qué difiere.

## Lectura esperada del objetivo

<500 ns en la Uno Q es creíble para la **definición 2** (snapshot
pre-verificado, memoria pequeña, reset sin asignaciones) y quizá para
un frío completo mínimo (definición 1 con programa de pocas palabras y
memoria de cientos de bytes). No es creíble incluyendo JIT, memoria
grande que haya que poner a cero, ni —desde luego— el arranque del
proceso Linux. Si el número sale, el titular honesto es del tipo:
"relanzamiento desde snapshot pre-verificado: X ns mediana en Uno Q
(memoria N B, programa M palabras)".
