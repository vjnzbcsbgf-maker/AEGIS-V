# Benchmarks — AEGIS

Resultados medidos el 2026-12-07/08. Cada cifra dice qué incluye y dónde
se midió; el detalle y el método están en los documentos de cada pieza:
[`aegis-os/docs/pruebas.md`](../aegis-os/docs/pruebas.md),
[`aegis-qemu/docs/resultados.md`](../aegis-qemu/docs/resultados.md),
[`aegis-qemu/docs/unoq.md`](../aegis-qemu/docs/unoq.md) y
[`aegis-linux/docs/research/14-pruebas.md`](../aegis-linux/docs/research/14-pruebas.md).

## AEGIS-V — lanzamiento de MicroVM

Lanzamiento completo: crear la VM, memoria guest a cero, capability de
memoria emitida, verificación completa del bytecode, cargar el programa
y correr hasta HALT (demo de 8 instrucciones, 20 pasos). Mediana de
20.000 lanzamientos individuales con reloj monotónico, más lotes de
1.000. Reproducible con
`cargo run --release -p aegis-runtime --example launch_bench`
(y `--profile dist` para LTO fat).

| Memoria guest | VM x86-64 (release) | Arduino Uno Q, Cortex-A53 (LTO) |
|---|---:|---:|
| 128 B | **341 ns** | **2.605 ns** |
| 4 KiB | 410 ns | 2.761 ns |
| 64 KiB | 1.182 ns | 29.951 ns |

Es el prototipo dentro del mismo proceso: sin arranque de proceso, sin
E/S y sin aislamiento de kernel/hipervisor. La verificación procesa todo
el bytecode en cada lanzamiento, sin caché; el programa demo tiene solo
8 instrucciones, así que ese costo crece con el tamaño del programa.

## AEGIS-QEMU — emulador propio, sin KVM

| Medida | VM x86-64 | Arduino Uno Q (aarch64) |
|---|---:|---:|
| Lanzamiento completo a HALT (4 KiB) | ~165–183 ns | 1.664–1.794 ns |
| Snapshot reset+run (128 B) | ~18–25 ns | **92–103 ns** |
| Snapshot clone+run (128 B) | ~42–45 ns | 413–423 ns |
| Arranque invitado a prompt `aegis#` (snapshot) | ~0,72 µs | ~3,4–3,7 µs |
| Arranque invitado a prompt (frío) | ~5,8 µs | ~10,9–11,2 µs |
| Ejecución loop, intérprete | ~66 MIPS | — |
| Ejecución loop, threaded | ~354–492 MIPS | ~105 MIPS |
| Ejecución loop, JIT nativo propio | ~1.834–1.883 MIPS | ~331–334 MIPS |

Las cifras de snapshot son con imagen **pre-verificada**: la
verificación se hace una vez al cargar la imagen, no en cada
lanzamiento. Es un cambio de modelo declarado, no un atajo silencioso.
242 tests en verde (165 unitarios + 47 de corrección + 24 de seguridad
+ 6 de fuzz ligero).

## AEGIS-OS — Alpine + init/shell en Rust

Arranque hasta la shell en QEMU **TCG, sin KVM** (emulación completa;
con KVM o hardware real será mucho más rápido, pero no se midió aquí):

| Medida | Resultado |
|---|---:|
| QEMU x86-64, kernel directo, spawn→prompt (mediana, 5 corridas) | 4,022 s |
| QEMU aarch64, spawn→prompt (mediana, 3 corridas) | 2,056 s |
| ISO híbrida BIOS / UEFI (incluye firmware + GRUB) | ~12,22 s / ~11,03 s |
| Shell Rust en Uno Q real, arranque de proceso (mediana, 30 corridas) | 1,90 ms |
| Init Rust en Uno Q real, arranque de proceso | 2,09 ms |

Comandos en la shell invitada: 7/7 OK en QEMU x86-64.

## AEGIS-LINUX — raíz Alpine con apk y compat Linux

| Medida | Resultado |
|---|---:|
| Arranque frío Linux hasta shell, QEMU aarch64 TCG, 256M/1 vCPU (mediana) | 2,436 s |
| Arranque frío Linux hasta shell, QEMU aarch64 TCG, 1G/4 vCPU (mediana) | 2,556 s |
| Snapshot reset+run en Uno Q | 99–103 ns |
| Snapshot clone+run en Uno Q | 423 ns |
| Prompt de shell desde snapshot en Uno Q | 3.406–3.408 ns |

`apk --version` funciona dentro del guest y se probó instalar un paquete
con firmas verificadas sin red. La capa de compatibilidad de syscalls
Linux en AEGIS-QEMU ejecutó el programa de ejemplo en el host y en la
Uno Q.

## Salvedades honestas

- Un kernel Linux completo arrancando desde cero en menos de 1.000 ns
  es físicamente imposible en este hardware: copiar los 13,5 MB del
  kernel en RAM ya cuesta ~700.172 ns medidos en servidor, y poner a
  cero solo 4 KiB en la Uno Q cuesta ~1.214 ns. Los nanosegundos reales
  son del snapshot pre-verificado de la MicroVM, no del arranque frío
  de Linux. Detalle en
  [`aegis-linux/docs/research/15-piso-fisico.md`](../aegis-linux/docs/research/15-piso-fisico.md).
- AEGIS-QEMU emula nuestra ISA mínima, no x86: no corre Linux Alpine ni
  binarios x86/ARM. Su ventaja de arranque viene de que el invitado es
  nuestro y mínimo, no de reemplazar a QEMU.
- Las mediciones en QEMU son TCG sin KVM, en una VM compartida; las
  medianas son estables, pero el host puede meter pausas ajenas al
  sistema medido.
- En la Uno Q no se flasheó nada: los binarios corrieron en un
  directorio temporal sobre su Debian instalado.
