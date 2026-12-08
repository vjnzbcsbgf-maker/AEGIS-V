# AEGIS-QEMU — verificación final independiente

Documento del subagente 30/30 (verificación). No describe la implementación:
define cómo se comprueba, desde fuera, que el proyecto cumple `SPEC.md` y
los criterios de aceptación. El chequeo automático es `scripts/verify.sh`;
lo que el script no puede demostrar queda como chequeo manual explícito.

## Cómo correr

```sh
scripts/verify.sh          # completo: greps, fmt, tests, clippy, build, benches, sonda de shell
scripts/verify.sh --quick  # sin clippy ni benches
```

- Acumula `PASS/FAIL/SKIP/WARN` sin abortar al primer fallo; exit code
  `0` sin FAIL, `1` con algún FAIL, `2` sin toolchain.
- Busca cargo también en `~/.cargo/bin` (no siempre está en el `PATH`).
- No modifica fuentes; solo genera `target/` y logs en `/tmp/aegis-qemu-*.log`.
- `SKIP` no es un aprobado: significa «no comprobado aquí» (p. ej. clippy
  ausente, o bench/shell no detectables vía `--help`). Cada SKIP debe
  resolverse a mano o aceptarse explícitamente antes de dar por verificado.
- Nunca invoca el binario a ciegas: bench/shell solo si `--help` los
  anuncia, con stdin controlado y `timeout`, para no colgarse en un REPL.

## Checklist automática (scripts/verify.sh)

| # | Chequeo | Esperado |
|---|---------|----------|
| 1 | Toolchain | `cargo` y `rustc` presentes (edición 2021) |
| 2 | Dependencias | `Cargo.toml` sin entradas en ninguna sección `*dependencies*`; `Cargo.lock` con 1 solo paquete |
| 3 | Sin KVM | Sin `/dev/kvm`, `KVM_*`, `kvm_*` ni ioctl de KVM en el código |
| 4 | Sin código QEMU | Sin referencias a QEMU en `src/guest/tests/examples` una vez descontado el nombre del proyecto (`AEGIS-QEMU`/`aegis_qemu`); menciones en docs = WARN (concepto, no código) |
| 5 | Superficie host | Runtime (`src/guest`) sin `std::process::Command` ni sockets TCP/UDP; spawn en `examples/tests` = WARN (p. ej. bench de arranque); sin `extern crate` |
| 6 | `unsafe` auditado | Todo bloque `unsafe` de `src/` se lista (con resumen por archivo) como WARN para auditoría manual; ninguno pasa desapercibido |
| 7 | Módulos SPEC | Existen los 15 módulos de `SPEC.md` + `src/lib.rs`, `src/main.rs`, `guest/shell.aegis` |
| 8 | Formato | `cargo fmt --check` limpio (SKIP si no hay rustfmt) |
| 9 | Tests | `cargo test` en verde y >0 tests ejecutados (se reporta el total) |
| 10 | Clippy | `cargo clippy --all-targets -- -D warnings` limpio (SKIP si no hay clippy) |
| 11 | Build y tamaños | `cargo build --release` OK; se reportan bytes del binario, archivos/líneas de `src/` por módulo y tamaño del proyecto sin `target/` |
| 12 | Benches | Se ejecuta la ruta detectada (`benches/`, `examples/bench*.rs` o subcomando `bench` anunciado en `--help`) y se muestra la salida |
| 13 | Sonda de shell | Si `--help` anuncia `shell`: responde a `help`/`exit` por stdin/stdout y termina sola en <10 s |

## Criterios de aceptación

### 1. Shell dentro de la VM

«Dentro» significa que la shell es código guest, no una shell del host:

- [ ] La shell se ensambla desde `guest/shell.aegis` (`guest::shell_program()`,
      `include_str!`) y corre como bytecode AEGIS verificado en el intérprete.
- [ ] Toda su E/S pasa por la UART virtual vía ecall (`getc`/`putc`/`puts`);
      no hay acceso directo a stdin/stdout del host desde el guest.
- [ ] Muestra prompt, acepta al menos `help` y un comando con salida
      observable, y `exit` termina la VM limpiamente (sin matar el proceso
      host de forma abrupta ni quedarse colgada esperando entrada).
- [ ] Entrada inválida o comando desconocido no tumba la VM: responde con
      error y vuelve al prompt.
- [ ] Un fault del guest (acceso fuera de rango, división por cero, ecall
      desconocida) se reporta como `Outcome::Fault`, no como panic del host.
- [ ] La shell no puede leer/escribir fuera de la memoria guest ni invocar
      procesos, red o ficheros del host (ver Seguridad).

La sonda automática (13) solo demuestra arranque/respuesta/salida; el resto
es manual, tecleando en la shell real.

### 2. «<500 ns»: definiciones exactas

La cifra solo vale con su definición. Se aceptan dos métricas distintas y
no deben mezclarse en un titular:

- **Launch completo (<500 ns)**: tiempo de crear la VM, verificar el
  bytecode, copiar el programa a memoria guest y ejecutar hasta `Halt` un
  programa mínimo. Es la métrica comparable con el benchmark de AEGIS-V
  (mediana ≈341 ns a 128 B de memoria guest en la máquina cloud de Mole).
  - Se reporta la **mediana** de N≥1000 lanzamientos tras calentamiento,
    en build `--release`, indicando máquina, tamaño de memoria guest y
    tamaño del programa. Un mínimo suelto no cuenta.
  - No incluye: arranque del proceso host, compilación JIT, E/S de
    terminal ni carga desde disco.
  - Criterio: mediana <500 ns con memoria guest ≤4 KiB en la máquina de
    referencia. En hardware distinto (p. ej. Arduino Uno Q) se reporta la
    cifra medida sin exigir el mismo umbral.
- **Rendimiento de ejecución (ns/instrucción o ns/iteración)**: bucle de
  suma/fib de `bench.rs` en intérprete, `threaded::run_fast` y JIT, cada
  uno por separado, indicando instrucciones ejecutadas. Esta métrica **no**
  es el criterio <500 ns salvo que se defina así explícitamente; sirve para
  comparar motores entre sí.

- [ ] El bench imprime la métrica de launch con su definición (qué incluye,
      N, mediana, memoria guest) o el criterio queda «sin demostrar»
      (el script emite WARN en ese caso).
- [ ] Ningún documento del proyecto cita «<500 ns» sin decir de qué métrica
      y en qué máquina.

### 3. Seguridad

- [ ] **Sin KVM y sin código QEMU**: chequeos 3–4 en verde. 100% código
      propio, sin dependencias externas (chequeo 2): la superficie de
      auditoría es solo este repositorio.
- [ ] **Verificación antes de ejecutar**: ningún programa llega al
      intérprete/JIT sin pasar `verifier::verify` (opcode válido, campos no
      usados a cero, saltos dentro del programa). `Vm::new` verifica; el
      JIT rechaza (`None`/`Err`) opcodes no soportados, ecall incluida.
- [ ] **Memoria guest acotada**: `load64/store64/load8/store8` fuera de
      rango = fault, nunca acceso a memoria del host; aritmética de
      direcciones sin overflow explotable (`regs[rs1]+imm` comprobado).
- [ ] **Semántica cerrada**: `r0` siempre 0, `DivU` por cero = fault,
      desplazamientos enmascarados a 63, ecall fuera de 1–5 = fault.
- [ ] **Ecall como única puerta**: el guest solo puede `putc/getc/exit/
      ticks/puts` sobre la UART/timer virtuales; `puts(ptr,len)` valida el
      rango completo antes de leer memoria guest.
- [ ] **Capabilities**: `CapabilityTable::check` exige handle vivo, rango
      contenido y permiso correcto; `revoke`/`revoke_all` invalidan de
      inmediato (sin handles reutilizables tras revocar).
- [ ] **Límite de pasos**: `run(max_steps)`/`run_fast`/JIT respetan el
      límite; un bucle infinito guest devuelve `StepLimit`, no cuelga el host.
- [ ] **JIT**: memoria ejecutable propia vía mmap directo; idealmente
      W^X (escribir, luego pasar a RX antes de ejecutar; nunca RWX
      permanente). El código generado solo accede a `regs` y al slice de
      memoria guest recibidos, con los mismos chequeos de rango que el
      intérprete. Todo `unsafe` del proyecto (JIT/mmap, syscalls directas,
      `get_unchecked` en rutas calientes) está listado por el chequeo 6 y
      auditado bloque a bloque: cada `get_unchecked` debe ir precedido de
      su chequeo de rango en el mismo camino de código.
- [ ] **Sin fugas al host**: sin spawn de procesos, red ni acceso a
      ficheros desde el guest (chequeo 5); la entrada de la shell se trata
      como bytes no confiables (sin panics por UTF-8 inválido ni por
      líneas arbitrariamente largas).

### 4. Corrección funcional (manual, apoyada en tests)

- [ ] `cargo test` cubre, como mínimo: decode/encode ida y vuelta,
      verifier (vacío, opcode inválido, campos no usados, salto fuera),
      ALU y `r0`, loads/stores en el borde de memoria, faults (div/0,
      ecall desconocida), ecall 1–5, assembler (etiquetas, pseudo `li/mv/j/
      ret`, `.asciz`), AegisLang (let/while/if/print/return) y equivalencia
      intérprete ↔ `run_fast` ↔ JIT en el bucle de suma y fib.
- [ ] El mismo programa da el mismo resultado en intérprete, threaded y
      JIT (donde el JIT lo soporta); las divergencias son bugs, no «modos».

## Plantilla de resultado

Rellenar tras la integración (coordinador), pegando la salida del script:

```
Fecha / máquina / rustc:
scripts/verify.sh -> PASS= FAIL= SKIP= WARN=   (exit )
Tests totales:
Binario release: ___ bytes; src/: ___ archivos, ___ líneas
Launch mediano: ___ ns (N=___, memoria guest ___ B, programa ___ palabras)
Ejecución: intérprete ___ ns/instr · threaded ___ · JIT ___
Shell: prompt/help/exit comprobados a mano: sí/no
SKIP/WARN aceptados y por qué:
```

## Limitaciones de esta verificación

- Los greps detectan referencias literales; no prueban ausencia de código
  copiado con otros nombres. La garantía «100% nuestro» descansa también
  en revisión humana del código.
- La sonda de shell no sustituye probarla a mano (criterio 1).
- El criterio <500 ns depende de la máquina: comparar solo contra la
  referencia indicada, con la definición de arriba.
- Si clippy/rustfmt no están instalados, esos chequeos quedan SKIP y la
  verificación está incompleta hasta correrlos en un toolchain completo.
