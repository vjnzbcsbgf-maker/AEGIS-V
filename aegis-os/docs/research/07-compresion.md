# 07 — Compresión del initramfs (AEGIS-OS)

Subagente 7/20. Alcance: initramfs pequeño (~1–3 MB sin comprimir) con binarios
Rust musl estáticos, Alpine mínimo, arranque rápido. Sin push, sin apt.

## TL;DR / recomendación

Para un initramfs de ~2 MB, **la descompresión manda y xz queda descartado**:
ahorra solo 70 KB frente a gzip-9 pero tarda 53 ms en descomprimir frente a
10 ms de gzip y 0,7 ms de lz4 (medido abajo).

1. **Objetivo arranque rápido: `lz4 -9 -l`** (formato legacy, ver §1).
   Tamaño casi de gzip-6 (653 KB vs 631 KB en el dummy de 2 MiB) y
   descompresión ~15× más rápida que gzip. Gana en el modelo
   carga+descompresión a cualquier ancho de banda > ~4 MiB/s.
2. **Por defecto hoy / fallback: `gzip -9 -n`.** Es lo que el host puede
   generar ya (stdlib de Python, determinista, sin dependencias; coincide con
   la decisión v0 de `02-initramfs.md`). Cuesta ~10 ms de descompresión:
   aceptable, y es el formato que cualquier kernel/bootloader entiende.
3. **Variante medio lento / imagen mínima: `zstd -3`** (estimado ~0,53–0,60 MB
   y ~2–5 ms; no medido: el host no tiene `zstd`). Solo gana a lz4-9 si el
   medio baja de ~15–50 MiB/s (USB 2.0, SD lenta, red) o si el tamaño de
   imagen es el criterio.
4. **Sin comprimir: solo iteración en QEMU** (carga desde page cache del
   host; ahorra el paso de comprimir al desarrollar, pero en disco real
   pierde contra todo: 2 MiB a leer).
5. **xz: no** para arranque rápido. Solo si el tamaño manda sobre todo lo
   demás y el medio es lentísimo (< ~2 MiB/s, donde ya gana zstd igualmente).

Matiz frente a `02-initramfs.md` §7: zstd **no** es «la más rápida»
descomprimiendo — lz4 (y no comprimir) descomprimen más rápido; zstd es el
mejor *equilibrio* tamaño/velocidad. Y frente a `12-optimizacion.md`: sin
comprimir no gana ni en QEMU si lz4-9 está disponible (1,3 ms vs 2,3 ms a
1 GiB/s en el modelo), aunque la diferencia es ~1 ms y para desarrollar da
igual.

## 1. Soporte en el kernel Alpine `virt` (verificado)

Config oficial publicado en netboot de Alpine v3.25,
`config-7.3.7-1-virt` (Linux/x86_64 7.3.7, GCC Alpine 15.2.0), líneas de
«General setup»:

```
CONFIG_BLK_DEV_INITRD=y
CONFIG_RD_GZIP=y
CONFIG_RD_BZIP2=y
CONFIG_RD_LZMA=y
CONFIG_RD_XZ=y
CONFIG_RD_LZO=y
CONFIG_RD_LZ4=y
CONFIG_RD_ZSTD=y
```

Es decir: **sin comprimir, gzip, xz, lz4 y zstd están todos soportados** por el
kernel `virt` (y también bzip2/lzma/lzo, fuera de esta comparativa). El kernel
en sí va comprimido con gzip (`CONFIG_KERNEL_GZIP=y`), pero eso es
independiente del formato del initramfs: el kernel detecta el formato del
initramfs por los magic bytes.

Fuente: https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/x86_64/netboot/config-7.3.7-1-virt
(consultado 2026-12-08; el repo v3.25 ya publica linux-virt 7.3.8-r0 según
`01-kernel.md`, así que antes de fijar el build hay que re-verificar con
`grep CONFIG_RD_ /boot/config-*-virt` del paquete exacto que se consuma).

La herramienta de Alpine lo confirma por el otro lado: `mkinitfs -C` acepta
`gzip` (default), `xz`, `zstd`, `lz4` o `none`.

### Trampas de formato (importantes)

- **LZ4: el kernel solo entiende el formato *legacy*** (`lz4 -l`, magic
  `0x184C2102`), no el frame estándar moderno (`0x184D2204`) que emite `lz4`
  por defecto. `lib/decompress_unlz4` es el único descompresor LZ4 del kernel
  y solo habla legacy; un initramfs en frame estándar no arranca.
  `mkinitfs -C lz4` ya lo hace bien; si comprimimos a mano, hay que pasar `-l`.
- **XZ: check CRC32** (`xz --check=crc32`). El descompresor XZ del kernel no
  acepta CRC64/SHA-256. Además el diccionario manda en RAM de descompresión:
  preset 6 = 8 MiB, preset 9 = 64 MiB (absurdo para un initramfs de 2 MB);
  si se usa xz, preset bajo o `--dict=` pequeño.
- **ZSTD: memoria ∝ ventana** usada al comprimir (modo streaming en el
  kernel). Con niveles altos la ventana crece (hasta >8 MB); para 1–3 MB de
  initramfs basta nivel 3–7 y ventana ≤ tamaño del archivo. Descomprime a la
  misma velocidad sea cual sea el nivel: el nivel solo cuesta tiempo de build.
- **gzip**: ventana de 32 KiB, memoria despreciable, `gzip -n` (sin
  timestamp) para builds reproducibles. El nivel (1/6/9) apenas cambia la
  velocidad de *des*compresión; solo tamaño y tiempo de build.

## 2. Microbenchmark local

Método (2026-12-08, en `/tmp`, sin cargar RAM: un solo buffer de 2 MiB):

- Dummy determinista de **2.097.152 B** (2 MiB) que imita un cpio con
  binarios Rust musl + BusyBox: ~42 % patrones de código x86_64 con jitter,
  ~23 % strings/rodata, ~17 % ceros (padding/bss), ~18 % entropía alta
  (tablas/datos densos). Semilla fija; sha256 verificable regenerándolo.
- Herramientas disponibles en el host: `gzip` 1.12 y `xz` 5.4.5 (CLI y
  stdlib de Python 3.12, tamaños idénticos entre ambos: gzip-9 615.575 B por
  CLI vs 615.519 B por Python, diferencia de cabecera), módulo Python `lz4`
  (sin CLI `lz4`). **`zstd` no está en el host** (ni CLI ni módulo): su fila
  es estimación de literatura, marcada como tal.
- LZ4 medido en **formato legacy** (magic `0x184C2102` + bloque crudo con
  prefijo de tamaño), que es el que descomprime el kernel; no frame estándar.
- Descompresión: mediana de 3 tandas (20–50 iteraciones/tanda), round-trip
  verificado byte a byte en todos. Compresión: 1 pasada (solo orientativa,
  CPU compartida con el resto de subagentes: los tiempos absolutos son cota
  alta; el orden relativo es lo robusto). El descompresor del kernel es
  código distinto (inflate/xz/lz4/zstd de `lib/decompress_*`, un hilo, sin
  SIMD en algunos casos), así que estos ms son proxy, no el tiempo exacto en
  boot; hay que confirmarlo midiendo en QEMU (doc 11).

| Formato | Tamaño (B) | Ratio | Comprimir (ms, 1 pasada) | Descomprimir (ms) | Descomp. (MiB/s) |
|---|---:|---:|---:|---:|---:|
| sin comprimir | 2.097.152 | 1,000 | 0 | ~0,09 (copia) | ~23.500 |
| gzip -1 | 727.265 | 0,347 | 35 | 13,1 | 153 |
| gzip -6 | 630.683 | 0,301 | 108 | 10,6 | 189 |
| gzip -9 | 615.519 | 0,294 | 500 | 10,3 | 195 |
| xz -0, CRC32 | 663.484 | 0,316 | 161 | 71,8 | 28 |
| xz -6, CRC32 | 545.496 | 0,260 | 1.026 | 52,8 | 38 |
| xz -9e, CRC32 | 545.584 | 0,260 | 1.182 | 54,1 | 37 |
| lz4 legacy rápido | 910.225 | 0,434 | 6 | 1,02 | 1.955 |
| **lz4 legacy -9** | **652.553** | **0,311** | 254 | **0,68** | **2.933** |
| zstd -3 *(estimado, no medido)* | ~530.000–600.000 | ~0,26–0,29 | — | ~2–5 | ~400–1.000 |

Lecturas:

- **lz4-9 es el punto dulce para boot**: solo 37 KB (6 %) mayor que gzip-9 y
  descomprime 15× más rápido. Comprimir a nivel 9 cuesta 254 ms en build:
  irrelevante.
- **xz apenas gana tamaño aquí** (11 % menos que gzip-9; en la tabla del
  kernel de la serie zstd era 24 % menos: el dummy tiene más entropía que un
  kernel) y paga 5× la descompresión de gzip. xz -9e no mejora ni el tamaño
  sobre xz -6 en 2 MiB (el diccionario gigante no tiene qué aprovechar) y
  encima pediría 64 MiB de diccionario en RAM.
- **gzip**: subir de -6 a -9 ahorra 15 KB sin coste en descompresión (10,3 vs
  10,6 ms, ruido); en build son 0,5 s. Si gzip, que sea -9.
- **zstd estimado**: escalando la tabla de la serie que lo metió en el kernel
  (zstd = 0,87 × gzip en tamaño) salen ~534 KB; como en este dummy xz/gzip
  da 0,89 en vez del 0,76 de aquella tabla, el rango honesto es
  0,53–0,60 MB, entre xz y gzip. Descompresión: la ayuda de Kconfig lo pone
  ~como LZO y por debajo de lz4; Facebook midió xz→zstd de 12 s a 3 s en un
  initramfs grande. Para 2 MiB eso es unos pocos ms. **Pendiente medirlo**
  cuando el build tenga `zstd` (p. ej. dentro del entorno Alpine de build,
  `apk add zstd lz4`, no en este host).
- Escala 1–3 MB: todo es aproximadamente lineal; a 1 MiB las diferencias de
  descompresión se parten por la mitad (gzip ~5 ms, xz ~26 ms, lz4 ~0,3 ms)
  y a 3 MiB se multiplican por 1,5. El orden no cambia.
- Caveat del dummy: un binario Rust musl real (strip, `panic=abort`,
  `opt-level=z` o `s`) comprime algo peor que este dummy (ratio gzip
  probablemente 0,35–0,45 en vez de 0,29). Las conclusiones relativas
  (lz4-9 ≈ gzip en tamaño y ≫ en velocidad; xz lento) se mantienen en la
  literatura y en la tabla del kernel.

## 3. Modelo de arranque: cargar + descomprimir

El tiempo que importa no es solo descomprimir:

```
t_boot_initramfs ≈ tamaño_comprimido / ancho_de_banda_medio + t_descompresión
                   (+ desempaquetar el cpio a rootfs, igual para todos)
```

Con las cifras de §2 (zstd en su estimación central: 560 KB, 3 ms):

| Medio (ancho de banda) | none | gzip-9 | xz-6 | lz4 rápido | lz4-9 | zstd-3 (est.) |
|---|---:|---:|---:|---:|---:|---:|
| 5 MiB/s (red/SD muy lenta) | 400 ms | 128 ms | 157 ms | 175 ms | 125 ms | **110 ms** |
| 20 MiB/s (USB 2.0 / SD) | 100 ms | 40 ms | 79 ms | 44 ms | **32 ms** | 30 ms |
| 50 MiB/s (USB 3 lento / SATA viejo) | 40 ms | 22 ms | 63 ms | 18 ms | **13 ms** | 14 ms |
| 200 MiB/s (virtio / NVMe / SATA) | 10 ms | 13 ms | 55 ms | 5,4 ms | **3,8 ms** | 5,7 ms |
| 1 GiB/s (QEMU, page cache del host) | 2,3 ms | 11 ms | 53 ms | 1,9 ms | **1,3 ms** | 3,5 ms |

Puntos de cruce: lz4-9 supera a gzip-9 a todo ancho de banda > ~3,7 MiB/s;
xz-6 solo superaría a gzip-9 por debajo de ~1,6 MiB/s (y ahí zstd gana a
ambos). Es decir, **para cualquier medio realista, xz nunca es la opción
rápida**, y la elección real es lz4-9 (rápido) vs zstd-3 (pequeño y casi
rápido) vs gzip-9 (disponible ya, universal).

Contexto: el kernel `virt` de Alpine pesa 12,9 MiB comprimido en gzip y su
initramfs de serie 9,6 MB (doc 01); nuestro initramfs de ~0,6 MB comprimido
es ruido al lado de cargar el kernel. La compresión del initramfs mueve el
boot en **decenas de ms como mucho**; no es donde se gana el arranque (eso es
qué módulos se cargan y qué espera el init, doc 01/12). Aun así, lz4-9 es
gratis: mismo tamaño práctico que gzip y ~10 ms menos por boot.

## 4. Decisión

1. **Build v0 (host actual): `gzip -9 -n`** vía stdlib de Python, como ya
   hace `scripts/make-initramfs.py`. Determinista, sin dependencias nuevas.
2. **Objetivo en cuanto el build corra en entorno Alpine** (donde
   `apk add lz4 zstd` es trivial): generar **`lz4 -9 -l`** como imagen de
   arranque rápido y verificar en QEMU que el kernel lo desempaqueta
   (formato legacy; si se olvida `-l`, `Initramfs unpacking failed`).
   Mantener gzip-9 como artefacto fallback.
3. **Variante pequeña/medio lento: `zstd -3`** (ventana ≤ tamaño del
   archivo), a medir de verdad cuando exista el binario; no usar niveles
   altos (ventana grande = RAM en el kernel, sin ganancia de descompresión).
4. **xz descartado** para boot rápido; **sin comprimir** solo para iterar en
   QEMU.
5. Antes de fijar: re-verificar `CONFIG_RD_*` en el config del paquete
   `linux-virt` exacto que consuma el build (el verificado aquí es el
   7.3.7-1 de netboot v3.25) y medir el tiempo real de desempaquetado en
   QEMU con cada formato (doc 11), porque el descompresor del kernel no es
   el de userspace medido en §2.

## Fuentes

- Config oficial Alpine virt 7.3.7-1 (URL arriba).
- `mkinitfs(1)`: `-C gzip|xz|zstd|lz4|none`, gzip por defecto.
- Kernel `usr/Kconfig`: `RD_GZIP/RD_XZ/RD_LZ4/RD_ZSTD` con `default y`;
  ayuda de `INITRAMFS_COMPRESSION_*` (lz4 = descompresión más rápida y peor
  ratio, ~15 % mayor que gzip; xz ~30 % menor que gzip y descompresión peor
  que gzip; zstd comprime mejor que gzip y descomprime ~como LZO, más lento
  que lz4).
- Serie que añadió zstd al kernel/initramfs (2020): kernel x86_64 de
  32.565.672 B → xz 6.509.792, zstd 7.399.157, gzip 8.522.527,
  lz4 10.705.570; en Facebook, pasar un initramfs de xz a zstd bajó la
  descompresión de 12 s a 3 s (initramfs grande; aquí hablamos de ms).
- LZ4 legacy en kernel: `cmd_lz4` pasa `-l`; `lib/decompress_unlz4` solo
  entiende legacy (magic `0x184C2102`), no frame estándar (`0x184D2204`).
