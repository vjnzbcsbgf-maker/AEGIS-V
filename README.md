# AEGIS-V

**AEGIS** es un ecosistema experimental de virtualización y sistemas
mínimos, construido alrededor de **AEGIS-V64**: una arquitectura virtual
de 64 bits con runtime MultiVM en Rust, acceso a recursos mediado por
capabilities y espacios de memoria aislados por VM.

> **Estado de seguridad:** prototipo de investigación. No es un
> hipervisor endurecido, no ofrece una frontera de seguridad de
> hardware y no debe usarse para proteger cargas sensibles. Los checks
> de capabilities son mecanismos de software dentro de un proceso host.

## Nueva estructura del repositorio

```text
crates/          AEGIS-V64 (núcleo)
  aegis-isa/       Formato de instrucción, decodificador y verificador
  aegis-cap/       Tabla de capabilities con revocación en cascada
  aegis-runtime/   Ciclo de vida MultiVM, memoria guest e intérprete
  aegis-jit/       Frontera del pipeline JIT (verificación obligatoria)
docs/            ISA.md, SECURITY.md, THREAT_MODEL.md
benchmarks/      Resultados consolidados con método y salvedades
aegis-os/        Sistema mínimo sobre Alpine Linux
  crates/          aegis-init (PID 1), aegis-shell, aegis-utils en Rust
  scripts/         Build, initramfs, ISO y medición de arranque
  docs/            Pruebas, Assembly e investigación por rol
aegis-qemu/      Emulador propio estilo QEMU, sin KVM
  src/             ISA extendida, intérprete, threaded, JIT x86-64 y
                   AArch64, UART/timer, snapshot, AegisLang, ensamblador
  guest/           Shell y mini-OS invitados en bytecode propio
  examples/        Programas AegisLang (hello, fib, sum) y benchmarks
  docs/            Arquitectura, lenguaje, resultados, Uno Q, comparación
aegis-linux/     Raíz Alpine con apk y compatibilidad Linux
  config/          Fragmentos de configuración de kernel micro
  compat/          Programa de ejemplo con syscalls Linux
  scripts/         Plan de rootfs y arranque en QEMU (CPU/RAM dinámicos)
  docs/research/   Investigación y piso físico medido
RELEASE_NOTES.md Notas del release v0.2.0
```

Los artefactos binarios (ISO, kernel, initramfs, binarios compilados,
`target/`, descargas y logs pesados) **no van en git**: se construyen
con los scripts de cada pieza o se descargan de Alpine oficial.

## Las piezas

### AEGIS-V (núcleo, raíz del repo)

ISA compacta de 32 bits para una VM de 64 bits, verificador de bytecode
que rechaza programas vacíos, opcodes desconocidos, campos sin uso no
cero y saltos fuera de rango; intérprete de referencia; capabilities
con derivación monótona y revocación en cascada; LOAD64/STORE64
comprobados contra la capability de memoria de cada VM. El backend JIT
nativo del núcleo sigue pendiente a propósito (ver `docs/SECURITY.md`);
el JIT funcional vive en `aegis-qemu/`.

### AEGIS-OS (`aegis-os/`)

Sistema mínimo bare metal sobre Alpine Linux: kernel oficial
`linux-virt`, PID 1, shell y utilidades en Rust estático musl, Assembly
directo a syscalls en el prompt y el log del init, BusyBox solo como
rescate fuera de la ruta de arranque. Initramfs completo de 1,4 MB e
ISO híbrida BIOS+UEFI construibles con sus scripts.

### AEGIS-QEMU (`aegis-qemu/`)

Emulador propio, sin KVM y sin código de QEMU, para nuestra ISA
extendida de 23 opcodes: UART y timer virtuales, shell y mini-OS
invitados corriendo dentro de la VM, lenguaje propio **AegisLang** con
compilador, ensamblador propio, intérprete threaded y JIT nativo
x86-64 y AArch64 escritos por nosotros, y snapshot pre-verificado para
lanzamientos en nanosegundos. 242 tests en verde.

No emula x86 ni corre Linux Alpine: es nuestra máquina mínima, y por
eso arranca en nanosegundos/microsegundos.

### AEGIS-LINUX (`aegis-linux/`)

Raíz Alpine con `apk` funcional (repos y claves oficiales), init y
shell en Rust, CPU/RAM dinámicos sin tamaño fijo, fragmentos de
configuración para un kernel micro propio (aún no recompilado; se usa
el kernel oficial de Alpine) y capa de compatibilidad de syscalls
Linux en AEGIS-QEMU, con memoria validada por capabilities. Los
programas Alpine x86/ARM corren en el sistema Linux, no en la ISA
AEGIS-V; en AEGIS-QEMU corren programas recompilados a nuestra ISA.

## Benchmarks

Detalle, método y salvedades en
[`benchmarks/README.md`](benchmarks/README.md).

| Medida | Resultado |
|---|---:|
| Lanzamiento MicroVM AEGIS-V, 128 B, VM x86-64 | **341 ns** |
| Lanzamiento MicroVM AEGIS-V, 128 B, Arduino Uno Q (LTO) | 2.605 ns |
| Snapshot reset+run en Uno Q | **92–103 ns** |
| Snapshot clone+run en Uno Q | 413–423 ns |
| Prompt de shell invitada desde snapshot, Uno Q | ~3,4 µs |
| JIT propio, loop, VM x86-64 / Uno Q | ~1.850 / ~333 MIPS |
| Arranque AEGIS-OS a shell, QEMU x86-64 TCG sin KVM | 4,022 s |
| Arranque AEGIS-OS a shell, QEMU aarch64 TCG | 2,056 s |
| Arranque frío AEGIS-LINUX a shell, QEMU aarch64 TCG | 2,436 s |
| Shell Rust en Uno Q real, arranque de proceso | 1,90 ms |

Salvedades: las cifras de snapshot son con imagen pre-verificada (la
verificación se hace una vez al cargar, declarado); las de QEMU son
TCG sin KVM en una VM compartida; un kernel Linux frío en menos de
1.000 ns es físicamente imposible en este hardware y no se afirma.

## Construir y probar

Requiere Rust estable (edition 2021).

```sh
# Núcleo AEGIS-V: tests, demo y benchmark de lanzamiento
cargo test --workspace
cargo run -p aegis-runtime --example demo
cargo run --release -p aegis-runtime --example launch_bench
cargo run --profile dist -p aegis-runtime --example launch_bench

# AEGIS-QEMU: emulador, shell invitada, AegisLang y benchmarks
cd aegis-qemu && cargo test --release
cargo run --release -- shell
cargo run --release -- lang examples/fib.lang
cargo run --release -- bench

# AEGIS-OS y AEGIS-LINUX: ver el README de cada subdirectorio
# (scripts de build, initramfs/ISO y arranque en QEMU sin KVM)
```

## Limitaciones

- Prototipo de investigación, sin auditoría de seguridad ni
  verificación formal.
- AEGIS-QEMU: 1 CPU guest, sin MMU, interrupciones, disco ni red;
  shell sin pipes ni redirecciones; el JIT cae a intérprete para ecall.
- Kernel Linux micro propio aún no recompilado; sin red por defecto en
  las imágenes Alpine; lo instalado con `apk` en initramfs se pierde
  al reiniciar sin disco persistente.
- Sin backend de compilador C para la ISA AEGIS-V todavía.

## Licencia

Licenciado bajo cualquiera de estas dos, a tu elección:

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

Salvo que digas explícitamente lo contrario, toda contribución que
envíes intencionalmente para su inclusión, según la licencia Apache-2.0,
quedará dual-licenciada como arriba, sin términos adicionales. Los
componentes de Alpine Linux y BusyBox conservan sus licencias
originales y sus binarios no se incluyen en este repositorio.
