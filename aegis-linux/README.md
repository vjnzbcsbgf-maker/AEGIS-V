# AEGIS-LINUX

Sistema raíz Alpine Linux adaptado a AEGIS: kernel oficial Alpine
`linux-virt` (x86-64 7.3.7-1 / aarch64 7.3.8-r0, sin recompilar en esta
entrega; config micro propuesta en `config/`), initramfs con init/shell/
utilidades Rust de AEGIS-OS, BusyBox de rescate y **apk** funcional
(`apk.static` 3.0.11-r0, claves Alpine, repos v3.25 main+community,
CA bundle). CPU/RAM dinámicos: `MEM=`/`SMP=` en `scripts/run-qemu.sh`
(sin KVM, TCG), probado 256M/1vCPU y 1G/4vCPU en aarch64.

## Artefactos
- `artifacts/x86_64/{vmlinuz-virt,initramfs.cpio.gz}` kernel 13,505,024 B, initramfs 3,760,790 B
- `artifacts/aarch64/{vmlinuz-virt,initramfs.cpio.gz}` kernel 11,076,096 B, initramfs 4,067,945 B
- `compat/linux-hello.aegis` programa estilo Linux (syscalls AArch64 vía ecall 6)
- `docs/research/01..15` investigación de los 15 subagentes

## Medido
- QEMU aarch64 TCG, spawn→prompt `aegis#`, 1 warmup+3 runs, mediana:
  256M/1vCPU **2.436 s**, 1G/4vCPU **2.556 s**. `apk --version` OK en guest.
- apk offline en rootfs copia: instalar `.apk` local OK con
  `--force-non-repository`; rol apk probó además repo local firmado en
  QEMU aarch64 (`apk add tree` sin red, firmas verificadas).
- Compat Linux en AEGIS-QEMU (ecall 6: read/write/openat/close/fstat/
  uname/getpid/clock_gettime/brk/mmap/exit, números AArch64, rangos de
  memoria validados): `linux-hello` imprime y sale 0 en host y Uno Q.
- Uno Q real: snapshot reset+run **99–103 ns**, clone+run **423 ns**
  (<1,000 ns, definición snapshot pre-verificado); prompt snapshot
  **3,406–3,408 ns**; lanzamiento frío completo 1,653–2,067 ns;
  JIT AArch64 331–334 MIPS. Binarios en `~/aegis-qemu-test` de la placa.

## Honestidad
- Kernel Linux frío en <1,000 ns: **imposible** (ver
  `docs/research/15-piso-fisico.md`: copiar 13.5 MB en RAM ya cuesta
  ~700,172 ns en servidor; cero de 4 KiB en Uno Q ~1,214 ns).
- Binarios Alpine x86/ARM corren en el sistema Linux (QEMU/Uno Q Debian),
  **no** en la ISA AEGIS-V; en AEGIS-QEMU corren programas recompilados
  a nuestra ISA usando la capa de syscalls Linux.
- Initramfs en RAM: lo instalado con apk se pierde al reiniciar sin
  disco persistente. Sin red por defecto en la imagen entregada.
- Kernel propio micro (tinyconfig, 2.5–4.5 MB estimado) queda como
  siguiente paso documentado, no compilado en esta entrega.
