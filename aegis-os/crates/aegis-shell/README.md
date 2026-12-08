# aegis-shell

Shell principal de AEGIS-OS: Rust **sin dependencias** (solo `std`), pensada
para consola serie y binario estático musl sobre Alpine mínimo bare metal.
BusyBox queda como respaldo para comandos externos.

Prompt `aegis# `, builtins `help echo pwd cd ls cat uname uptime clear exit
poweroff reboot env export true false history`, ejecución externa vía
fork/exec (`std::process`) buscando en `$PATH` (defecto `/bin:/usr/bin`),
comillas simples/dobles, `;`, `$VAR`/`${VAR}`/`$?`/`~`, Ctrl-C básico.

```sh
cargo check
cargo test
printf 'echo hola aegis\n' | cargo run --quiet

# Build estático musl (target no instalado en el host de desarrollo):
rustup target add x86_64-unknown-linux-musl
RUSTFLAGS='-C target-feature=+crt-static' \
  cargo build --release --target x86_64-unknown-linux-musl
file target/x86_64-unknown-linux-musl/release/aegis-shell  # debe decir "statically linked"
```

Diseño, integración en Alpine, limitaciones y verificación:
`docs/research/05-shell-rust.md` en la raíz del proyecto AEGIS-OS.
