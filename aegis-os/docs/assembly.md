# Assembly en AEGIS-OS

Pedido de Mario: partes en Assembly hablando directo con el kernel,
tuneado para rendimiento máximo. Aplicado solo donde gana o no cuesta.

## Qué quedó en Assembly

`src/asm_sys.rs` en `aegis-shell` y `aegis-init` (mismo módulo):
syscall `write(2)` cruda con inline asm de Rust, sin libc, sin lock y
sin formateo de `std`:

- x86-64: instrucción `syscall`, `rax=1`, args en `rdi/rsi/rdx`,
  clobbers `rcx/r11` declarados.
- AArch64: instrucción `svc #0`, `x8=64`, args en `x0/x1/x2`.
- Otras arquitecturas: fallback a `std::io::Write`.

Usos en ruta caliente:
- Prompt `aegis# ` de la shell (antes `print!` + `flush()`, con lock y
  formateo de std en cada prompt).
- Log `[aegis-init] ...` del PID 1 (antes `writeln!` + `flush()`).

## Medición antes/después (host x86-64, /dev/null, 300,000 writes de 7 B, 5 trials)

| Ruta | ns/op (mediana aprox.) |
|---|---:|
| Assembly `write` cruda | ~318–322 |
| Rust `std::io::Write::write_all` | ~324–327 |

Diferencia ~1–2 %, **dentro del ruido**: la syscall domina y Rust
optimizado ya genera casi el mismo código. Honestidad: el Assembly no
acelera el arranque de forma medible (el prompt es 1 write; el arranque
lo domina el kernel). Se conserva porque elimina lock+formato del
prompt, no cuesta tamaño (binarios musl idénticos en bytes antes/después:
init 500,400 B, shell 520,952 B en x86-64) y habla directo con el kernel
como se pidió, en ambas arquitecturas.

## Qué NO se hizo en Assembly, y por qué

- `_start` propio sin runtime: Rust+musl ya entra por un `_start`
  mínimo; reescribirlo arriesga romper TLS/args/env por ahorrar
  microsegundos no medibles frente a segundos de kernel en TCG.
- Lectura de línea, parser, builtins: el cuello es la tty/serie y las
  syscalls, no el bucle; Rust optimizado con LTO ya es equivalente.
- Nada de Assembly decorativo: si no gana en medición o tamaño, no entra.
