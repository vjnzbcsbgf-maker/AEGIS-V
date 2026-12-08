# 15 — Piso físico: por qué un kernel Linux frío no arranca en < 1000 ns

Verificación independiente (rol 15/15), 2026-12-07. Conclusión primero:

> **Un arranque frío de Linux en < 1000 ns (1 µs) es físicamente imposible
> en el hardware disponible (Cortex-A53 de la Uno Q o x86-64 de escritorio/
> servidor), por tres órdenes de magnitud o más.** No es un problema de
> optimización de código: solo *mover* los bytes del kernel ya cuesta
> cientos de microsegundos. Lo que sí puede bajar de 1000 ns es otra cosa
> con otro nombre: reanudar un snapshot ya cargado, verificado e
> inicializado (ver §7). Llamar a eso "arranque frío de Linux" sería falso.

Todas las cifras salen de artefactos locales del proyecto o de mediciones
hechas en esta sesión; cada afirmación lleva su fuente.

## 1. Definición: qué cuenta como "frío"

"Frío" = el kernel no está en RAM listo para ejecutar. Hay que, como mínimo:

1. Leer la imagen del kernel desde almacenamiento (o desde donde resida).
2. Descomprimirla (el `vmlinuz` es una imagen comprimida con un stub).
3. Colocarla en RAM, poner a cero su BSS, construir tablas de páginas.
4. Ejecutar la inicialización: CPU, memoria, interrupciones, timers,
   drivers, scheduler, montar rootfs/initramfs, lanzar PID 1 y llegar a
   una shell/prompt.

Si se elimina cualquiera de los pasos 1–3 porque "ya estaba hecho", ya no
es frío: es un snapshot/resume. Esa distinción es la que ya usa el proyecto
en `~/workspace/projects/AEGIS-QEMU/docs/unoq.md` (definiciones 1–4) y es la
única forma honesta de hablar de nanosegundos.

Presupuesto total disponible: **1000 ns = 1 µs**.

## 2. El tamaño del problema: artefactos reales

Medido con `stat` sobre los artefactos locales de AEGIS-OS:

| Artefacto | Bytes | MiB | Ruta |
|---|---:|---:|---|
| Kernel x86-64 `vmlinuz-virt` (Alpine, bzImage) | 13.505.024 | 12,88 | `~/workspace/projects/AEGIS-OS/artifacts/x86_64/vmlinuz-virt` |
| Kernel aarch64 `vmlinuz-virt` (PE/EFI) | 11.076.096 | 10,56 | `~/workspace/projects/AEGIS-OS/artifacts/aarch64/vmlinuz-virt` |
| Initramfs x86-64 (gzip) | 1.423.949 | 1,36 | `~/workspace/projects/AEGIS-OS/artifacts/x86_64/initramfs.cpio.gz` |
| Initramfs aarch64 (gzip) | 1.411.982 | 1,35 | `~/workspace/projects/AEGIS-OS/artifacts/aarch64/initramfs.cpio.gz` |
| ISO completa x86-64 | 26.806.272 | 25,56 | `~/workspace/projects/AEGIS-OS/artifacts/x86_64/aegis-os.iso` |

El tamaño del kernel x86-64 coincide con el documentado en
`~/workspace/projects/AEGIS-OS/docs/research/01-kernel.md` (13.505.024 B,
12,9 MiB, sabor `virt` de Alpine; el sabor `lts` es aún mayor: 15.345.152 B).
Es decir: **~13 MB comprimidos**, y el kernel descomprimido en RAM es mayor
que eso. Kernel + initramfs x86-64 suman 14.928.973 B antes de descomprimir
nada. En páginas de 4 KiB son 3.297 páginas; en líneas de caché de 64 B,
211.016 líneas solo para el kernel x86-64.

## 3. Prueba 1 — Solo copiar el kernel a RAM ya rompe el presupuesto

Supongamos lo imposible a nuestro favor: nada de disco, nada de
descompresión, nada de inicialización. El kernel ya está en RAM en un sitio
y solo hay que copiarlo a otro (o, equivalentemente, leerlo una vez).

Ancho de banda necesario para mover 13.505.024 B en 1000 ns:

```
13.505.024 B / 1 µs = 13,5 TB/s
```

(11,1 TB/s para el kernel aarch64; 14,9 TB/s si se incluye el initramfs.)
Ninguna memoria de CPU se acerca: DDR de escritorio/servidor da decenas de
GB/s por socket, y ni siquiera la HBM de una GPU (varios TB/s agregados)
llega a 13,5 TB/s. Tiempo de copia según ancho de banda:

| Ancho de banda | Copiar kernel x86-64 (13,5 MB) | Veces el presupuesto |
|---:|---:|---:|
| 10 GB/s (A53 / memoria modesta) | 1.351 µs | 1.351× |
| 20 GB/s | 675 µs | 675× |
| 50 GB/s (DDR5 doble canal, generoso) | 270 µs | 270× |
| 100 GB/s (muy generoso) | 135 µs | 135× |
| 1 TB/s (HBM, no existe en estas CPU) | 13,5 µs | 13,5× |
| 8 TB/s (GPU de gama alta, agregado) | 1,69 µs | 1,69× |

En 1000 ns, a 20 GB/s se mueven 20.000 B: el 0,15 % del kernel. A
100 GB/s, 100.000 B: el 0,74 %.

### Medición local de copia en RAM

Medido en esta sesión en el host x86-64 (AMD EPYC 9D25, compartido;
`/proc/cpuinfo` marcaba ~1.498 MHz en el momento de la medición), copia de
buffer a buffer en RAM con Python (`bytearray`, mediana de 20 corridas tras
calentamiento). Python aquí solo llama al `memcpy` del sistema; el cuello
es la memoria, no el lenguaje:

| Buffer | Mediana | Ancho de banda efectivo | × presupuesto |
|---|---:|---:|---:|
| 13.505.024 B (kernel x86-64) | 700.172 ns | 19,3 GB/s | 700× |
| 11.076.096 B (kernel aarch64) | 494.582 ns | 22,4 GB/s | 495× |
| 1.423.949 B (initramfs) | 48.919 ns | 29,1 GB/s | 49× |

Incluso el initramfs solo, copiado en RAM caliente, cuesta **49 veces**
todo el presupuesto. Y esto es en un servidor x86-64; el A53 de la Uno Q
tiene mucha menos banda de memoria.

### Ni siquiera dentro de la caché L1

Concedamos otro imposible: que el kernel entero estuviera ya en caché L1
(no cabe: L1 es de decenas de KiB y el kernel es de 12,9 MiB). El ancho de
carga de L1 en un x86 moderno es del orden de 64–128 B/ciclo; a 5 GHz y
128 B/ciclo serían 640 GB/s, y leer 13,5 MB llevaría ~21 µs: 21 veces el
presupuesto, con el kernel mágicamente dentro de L1. En el A53 (in-order,
cargas NEON de 16 B/ciclo) a unos generosos 1,8 GHz: mover 11,1 MB a
16 B/ciclo son ~385 µs solo en instrucciones de carga, sin contar nada más.

El paralelismo no salva esto: 4 núcleos A53 comparten el mismo bus de
memoria, y el límite de §3 es de ancho de banda, no de núcleos.

## 4. Prueba 2 — El presupuesto en ciclos e instrucciones

1000 ns en ciclos de reloj:

| CPU | Frecuencia | Ciclos en 1000 ns | Bytes del kernel por ciclo necesarios |
|---|---:|---:|---:|
| Cortex-A53 (Uno Q) | 1,8 GHz (generoso) | 1.800 | 6.153 B/ciclo (kernel aarch64) |
| Cortex-A53 | 2,0 GHz (techo optimista) | 2.000 | 5.538 B/ciclo |
| AMD EPYC (host, medido) | ~1,5 GHz | ~1.498 | 9.017 B/ciclo |
| x86-64 rápido | 3 GHz | 3.000 | 4.502 B/ciclo |
| x86-64 extremo | 5 GHz | 5.000 | 2.701 B/ciclo |

Un núcleo ejecuta como mucho unas pocas instrucciones por ciclo (el A53 es
in-order, ~2 por ciclo en el mejor caso; un x86 ancho, ~4–6). El
presupuesto entero son, en el mejor caso imaginable, **~3.600 instrucciones
en el A53 o ~20.000–30.000 en un x86 a 5 GHz**. La inicialización de Linux
ejecuta millones de instrucciones antes del prompt (parseo de ACPI/DT,
asignador de memoria, scheduler, subsistemas, drivers, desempaquetado del
initramfs, exec de PID 1...). Solo escribir una entrada de tabla de páginas
por cada página de 4 KiB del kernel son 3.297 escrituras: más que todos los
ciclos disponibles en el A53, sin hacer absolutamente nada más. (Usar
páginas enormes de 2 MiB reduce eso a ~7 entradas, pero no toca los límites
de copia y descompresión, que son los que mandan.)

Además, la latencia de DRAM (~80–100 ns por acceso dependiente) permite
solo ~10 accesos dependientes a memoria en todo el presupuesto. Un arranque
frío, con cachés frías, hace miles de fallos de caché inevitables.

### Dato local que lo clava: poner a cero 4 KiB ya cuesta > 1000 ns en la Uno Q

Medido en la Uno Q real (`~/workspace/projects/AEGIS-QEMU/docs/resultados.md`):
asignar/poner a cero 4 KiB de memoria guest cuesta **1.214–1.234 ns**, y
128 B cuesta 458–475 ns. Es decir, en el hardware objetivo, *una sola
página* a cero ya se pasa del presupuesto entero para arrancar Linux.
Extrapolando la pendiente entre ambos puntos (~0,19 ns/B), poner a cero
13,5 MB costaría ~2,6 ms. El BSS del kernel por sí solo ya es de ese orden.

## 5. Prueba 3 — Descompresión

El `vmlinuz` está comprimido; hay que producir el kernel descomprimido
(mayor que 13,5 MB) en RAM, en un solo hilo, en el stub de arranque.

Cifras locales de descompresión
(`~/workspace/projects/AEGIS-OS/docs/research/07-compresion.md`, dummy de
2 MiB en el host x86-64): gzip ~195 MiB/s, xz ~38 MiB/s, y el formato más
rápido medido, lz4-9 legacy, ~2.933 MiB/s. Cota inferior deliberadamente
absurda a nuestro favor: suponer que la salida descomprimida es solo
12,88 MiB (en realidad es mayor) y que se descomprime a la velocidad del
lz4 más rápido medido en un servidor:

```
12,88 MiB / 2.933 MiB/s ≈ 4,4 ms   (4.400× el presupuesto)
12,88 MiB /   195 MiB/s ≈ 66 ms    (gzip, el formato real de Alpine)
```

En el A53, varias veces más lento que el EPYC en este trabajo, sería peor.
Y esto excluye leer la imagen comprimida, que a 1 GiB/s (page cache de
QEMU) ya son 12,6 ms, y a 3 GB/s (NVMe rápido) 4,5 ms, solo para el kernel.

Medición local adicional de esta sesión: descomprimir con gzip el
initramfs real de AEGIS-OS (1.423.949 B → 2.578.432 B) en el host tardó una
mediana de **25.250.006 ns ≈ 25,3 ms**. Solo el initramfs, solo
descomprimirlo, en un servidor: 25.250 veces el presupuesto.

## 6. Lo que se ha medido de verdad arrancando este Linux

Para anclar la teoría en los números del proyecto
(`~/workspace/projects/AEGIS-OS/docs/pruebas.md`, 2026-12-07):

| Medición | Resultado | × 1000 ns |
|---|---:|---:|
| QEMU x86-64 TCG (sin KVM), kernel directo → shell | mediana 4,022 s | 4.022.000× |
| QEMU aarch64 TCG, kernel directo → shell | mediana 2,056 s | 2.056.000× |
| ISO híbrida BIOS / UEFI → prompt | ~12,22 s / ~11,03 s | ~10⁷× |
| Uno Q real: proceso shell ya con Linux corriendo (`shell -c echo`) | 1,90 ms | 1.900× |
| Uno Q real: `init --check` / `utils uname` | 2,09 ms / 2,22 ms | ~2.000× |

QEMU TCG emula la CPU y exagera el tiempo; nadie debe citar 4 s como "el
tiempo de arranque de Linux". Pero la fila importante es la de la Uno Q:
con Linux **ya arrancado e inicializado**, solo hacer `exec` de una shell
pequeña cuesta 1,90 ms, es decir 1.900 veces el presupuesto de arranque
frío completo. Si ni el último paso cabe, el todo no cabe.

Como referencia de escala, lo que el proyecto sí ha logrado en
nanosegundos es de otro tamaño de problema: lanzamiento completo de una VM
AEGIS-V de 128 B de memoria guest en 2.605 ns en la Uno Q (341 ns en x86-64),
y en AEGIS-QEMU, reset desde snapshot pre-verificado de 128 B en 92–100 ns
en la Uno Q (`resultados.md`). La diferencia no es de ingenio: es que ahí
el "invitado" son 128 B y unas pocas instrucciones, no 13,5 MB de kernel
comprimido más un initramfs.

## 7. Qué tendría que ser verdad para < 1000 ns, y qué sí es alcanzable

Para que un arranque frío cupiera en 1000 ns haría falta al menos una de
estas cosas, todas falsas en el hardware disponible:

- Un ancho de banda de memoria ≥ 13,5 TB/s hacia un solo núcleo
  (hoy: decenas de GB/s; la HBM de GPU no está en estas CPU).
- Un kernel de ≤ 10–100 KB en total (lo que se mueve en 1 µs a
  10–100 GB/s), es decir, ~100–1.000 veces más pequeño que el `vmlinuz`
  real, sin initramfs y sin inicialización apreciable. Eso ya no es Linux:
  es un microkernel/VM de juguete como AEGIS-V con memoria pequeña.
- Que "frío" deje de significar frío.

Lo que **sí** puede estar por debajo de 1000 ns, y es la vía honesta que ya
sigue el proyecto, es cambiar la definición y decirlo en voz alta:

- **Snapshot pre-cargado y pre-verificado**: kernel/imagen ya en RAM, ya
  descomprimido, ya inicializado; el coste medido es restaurar estado
  sucio y saltar. En AEGIS-QEMU eso ya da 92–100 ns (reset, 128 B) y
  413–421 ns (clone, 128 B) en la Uno Q. Para un Linux real, un snapshot
  tipo CRIU/firecracker-snapshot restaura en milisegundos, no en
  nanosegundos, porque el estado a restaurar sigue siendo de megabytes:
  restaurar aunque sea 1 MB a 20 GB/s son 50 µs.
- **Despertar/reanudar** un vCPU ya creado (unpause, salto a una entrada ya
  mapeada con cachés calientes): el primer salto puede ser sub-µs, pero el
  kernel no ha arrancado en ese tiempo; arrancó antes, fuera de la ventana
  medida.
- **Invitado mínimo propio** (AEGIS-V/AEGIS-QEMU): 128 B–4 KiB de memoria,
  programa corto pre-verificado. Ahí los ns son reales y ya están medidos.

Cualquier cifra "< 1000 ns" asociada a Linux debe declarar cuál de estas
definiciones usa; si dice "frío" o "desde cero", es incorrecta por los
cálculos de §3–§5, sin necesidad de medir nada más.

## 8. Resumen en una tabla

| Paso mínimo del arranque frío | Cota inferior | Fuente |
|---|---:|---|
| Leer kernel desde medio a 3 GB/s (NVMe) | 4,5 ms | §5, tamaño §2 |
| Copiar kernel en RAM (medido, servidor) | 0,70 ms | §3, medición local |
| Copiar kernel a 100 GB/s (irreal) | 135 µs | §3 |
| Descomprimir a velocidad lz4 récord local | 4,4 ms | §5, doc 07 |
| Descomprimir initramfs real con gzip (medido) | 25,3 ms | §5, medición local |
| Poner a cero 4 KiB en la Uno Q (medido) | 1,21–1,23 µs | `resultados.md` |
| `exec` de la shell con Linux ya corriendo (Uno Q) | 1,90 ms | `pruebas.md` |
| **Presupuesto pedido** | **1 µs** | — |

Cada fila por separado supera el presupuesto; el arranque frío es la suma
de todas (más la inicialización completa del kernel). El piso físico
realista para un Linux frío hasta shell en este hardware está en el orden
de **decenas a cientos de milisegundos** en nativo bien optimizado
(kernel recortado, initramfs mínimo, sin esperas de dispositivos), y en
segundos bajo emulación TCG como la medida. El objetivo < 1000 ns solo es
defendible para snapshot/resume de un invitado mínimo pre-verificado, que
es exactamente lo que AEGIS-V/AEGIS-QEMU ya miden y documentan.

## Referencias locales

- `~/workspace/projects/AEGIS-OS/artifacts/x86_64/vmlinuz-virt` (13.505.024 B)
- `~/workspace/projects/AEGIS-OS/artifacts/aarch64/vmlinuz-virt` (11.076.096 B)
- `~/workspace/projects/AEGIS-OS/artifacts/x86_64/initramfs.cpio.gz` (1.423.949 B)
- `~/workspace/projects/AEGIS-OS/docs/research/01-kernel.md` — tamaños virt/lts
- `~/workspace/projects/AEGIS-OS/docs/research/07-compresion.md` — tasas de descompresión
- `~/workspace/projects/AEGIS-OS/docs/pruebas.md` — arranques QEMU y Uno Q medidos
- `~/workspace/projects/AEGIS-QEMU/docs/resultados.md` — ns en Uno Q, cero de memoria
- `~/workspace/projects/AEGIS-QEMU/docs/unoq.md` — definiciones de arranque 1–4
