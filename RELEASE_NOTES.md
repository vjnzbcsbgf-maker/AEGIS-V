# AEGIS v0.2.0 — nueva estructura: AEGIS-V + AEGIS-OS + AEGIS-QEMU + AEGIS-LINUX

Release de notas para GitHub. Tag propuesto: `v0.2.0` sobre `main`.

## Nueva estructura del repositorio

```text
crates/          AEGIS-V64: ISA, capabilities, runtime MultiVM, frontera JIT
docs/            ISA, seguridad y modelo de amenazas de AEGIS-V
benchmarks/      Resultados consolidados con método y salvedades
aegis-os/        Sistema mínimo Alpine + init/shell/utilidades en Rust + Assembly
aegis-qemu/      Emulador propio sin KVM: ISA extendida, UART/timer,
                 shell y mini-OS invitados, AegisLang, JIT x86-64/AArch64
aegis-linux/     Raíz Alpine con apk, config de kernel micro,
                 compatibilidad de syscalls Linux en AEGIS-QEMU
```

## Qué trae esta versión

- **AEGIS-V**: benchmark de lanzamiento reproducible
  (`launch_bench`), `verify_only()` sin asignaciones con los mismos
  checks que `verify()`, perfil `dist` con LTO fat.
- **AEGIS-OS**: kernel oficial Alpine `linux-virt`, PID 1, shell y
  utilidades en Rust estático musl, Assembly directo a syscalls en las
  rutas calientes, initramfs de 1,4 MB e ISO híbrida BIOS+UEFI
  (artefactos binarios fuera de git; se construyen con los scripts).
- **AEGIS-QEMU**: emulador 100% propio sin KVM ni código de QEMU, ISA
  extendida de 23 opcodes, dispositivos virtuales UART/timer, shell y
  mini-OS invitados corriendo dentro de la VM, lenguaje propio
  AegisLang con compilador, ensamblador propio, JIT nativo x86-64 y
  AArch64, snapshot pre-verificado. 242 tests en verde.
- **AEGIS-LINUX**: raíz Alpine con `apk` funcional, CPU/RAM dinámicos,
  fragmentos de configuración de kernel micro y capa de syscalls Linux
  (números AArch64 vía ecall) con memoria validada por capabilities.

## Benchmarks destacados

Detalle completo en [`benchmarks/README.md`](benchmarks/README.md).

| Medida | Resultado |
|---|---:|
| Lanzamiento MicroVM AEGIS-V, 128 B, VM x86-64 | **341 ns** |
| Lanzamiento MicroVM AEGIS-V, 128 B, Uno Q (LTO) | 2.605 ns |
| Snapshot reset+run en Uno Q | **92–103 ns** |
| Snapshot clone+run en Uno Q | 413–423 ns |
| Prompt de shell invitada desde snapshot, Uno Q | ~3,4 µs |
| JIT propio, loop, VM x86-64 / Uno Q | ~1.850 / ~333 MIPS |
| Arranque AEGIS-OS a shell, QEMU x86-64 TCG sin KVM | 4,022 s |
| Arranque AEGIS-OS a shell, QEMU aarch64 TCG | 2,056 s |
| Arranque frío AEGIS-LINUX a shell, QEMU aarch64 TCG | 2,436 s |
| Shell Rust en Uno Q real, arranque de proceso | 1,90 ms |

## Limitaciones honestas

- AEGIS-QEMU emula nuestra ISA mínima: no emula x86 ni corre Linux
  Alpine ni binarios x86/ARM. En él corren programas recompilados a
  nuestra ISA, usando la capa de syscalls Linux si quieren.
- Un kernel Linux frío en menos de 1.000 ns es físicamente imposible
  en este hardware; los nanosegundos son del snapshot pre-verificado
  de la MicroVM.
- El kernel Linux propio micro no está recompilado aún: quedan los
  fragmentos de configuración; se usa el kernel oficial de Alpine.
- Sin MMU, interrupciones, disco ni red en AEGIS-QEMU; 1 CPU guest;
  shell sin pipes ni redirecciones.
- Prototipo de investigación: no es un hipervisor endurecido ni una
  frontera de seguridad de hardware.

## Licencia

MIT OR Apache-2.0, a elección de quien lo use. Los componentes de
Alpine Linux y BusyBox conservan sus licencias originales; no se
incluyen sus binarios en este repositorio.
