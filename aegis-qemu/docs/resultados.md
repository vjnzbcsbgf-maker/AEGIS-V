# Resultados medidos (2026-12-07/08)
Método: release, mediana/media de lote según bench; host x86-64 AMD EPYC compartido y Uno Q real (Cortex-A53, aarch64, Debian 13). Sin KVM.

## Esta VM x86-64
- Lanzamiento completo HALT 4KiB (crear+verificar+cargar+run): ~165-183 ns
- Snapshot pool acquire+run+release: ~167-203 ns; reset+run 128B: ~18-25 ns; clone+run 128B: ~42-45 ns
- Arranque invitado a prompt frío (imagen pre-ensamblada, 9KiB): ~5.8 µs; snapshot reset a prompt: ~0.72 µs; frío de proceso spawn+shell: ~1.52 ms
- Ejecución loop: interp ~66 MIPS, threaded ~354-492 MIPS, JIT x86-64 ~1,834-1,883 MIPS; fib JIT ~1,869 MIPS
- Tests: 242 en verde (165 unit + 47 corrección + 24 seguridad + 6 fuzz)

## Uno Q real (3 corridas, rango)
- (a) Lanzamiento completo HALT 4KiB, 1 instrucción: 1,664-1,794 ns. No comparable directo con AEGIS-V demo 8 instr/20 pasos: 2,605 ns LTO.
- Snapshot pool: 665-679 ns; reset+run 128B: 92-100 ns; clone+run 128B: 413-421 ns. **Meta <500 ns cumplida solo en definiciones snapshot pre-verificado (reset/clone), no en frío completo ni pool con capabilities.**
- (b) Proceso AEGIS-QEMU: ~3.2 ms por arranque (50× help).
- (c) Arranque invitado a prompt: frío ~10.9-11.2 µs; snapshot reset ~3.59-3.71 µs.
- Fases: verificar 1 instr ~163-165 ns; memoria cero 4KiB ~1,214-1,234 ns; 128B ~458-475 ns. La asignación/cero de memoria domina el frío en A53.
- Ejecución loop: threaded ~105 MIPS, JIT AArch64 ~333-334 MIPS.
- Shell invitada y AegisLang fib=55 verificados en la placa, en ~/aegis-qemu-test, sin tocar su OS.
