#!/usr/bin/env bash
# verify.sh — verificación final independiente de AEGIS-QEMU.
#
# Uso:  scripts/verify.sh [--quick]
#   --quick  omite clippy y benches (tests + greps + tamaños).
#
# Acumula resultados PASS/FAIL/SKIP/WARN y no aborta al primer fallo.
# Exit code: 0 si no hay FAIL, 1 si hay algún FAIL, 2 si falta el toolchain.
# No modifica código fuente. Solo genera artefactos en target/.
set -u

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT" || exit 2
export PATH="$HOME/.cargo/bin:$PATH"

QUICK=0
[ "${1:-}" = "--quick" ] && QUICK=1

PASS=0; FAIL=0; SKIP=0; WARN=0
pass() { PASS=$((PASS+1)); printf 'PASS  %s\n' "$*"; }
fail() { FAIL=$((FAIL+1)); printf 'FAIL  %s\n' "$*"; }
skip() { SKIP=$((SKIP+1)); printf 'SKIP  %s\n' "$*"; }
warn() { WARN=$((WARN+1)); printf 'WARN  %s\n' "$*"; }
info() { printf '      %s\n' "$*"; }
section() { printf '\n== %s ==\n' "$*"; }

# ---------------------------------------------------------------- toolchain
section "Toolchain"
if command -v cargo >/dev/null 2>&1 && command -v rustc >/dev/null 2>&1; then
    pass "cargo/rustc presentes"
    info "$(cargo --version)"
    info "$(rustc --version)"
else
    fail "cargo/rustc no encontrados (buscado también en ~/.cargo/bin)"
    printf '\nResumen: PASS=%d FAIL=%d SKIP=%d WARN=%d\n' "$PASS" "$FAIL" "$SKIP" "$WARN"
    exit 2
fi

# ------------------------------------------------- sin dependencias externas
section "Sin dependencias externas"
if [ -f Cargo.toml ]; then
    # Entradas reales bajo [dependencies]/[dev-dependencies]/[build-dependencies]
    # (incl. variantes [target.*.dependencies]). Líneas de comentario ignoradas.
    deps="$(awk '
        /^\[/ { in_deps = ($0 ~ /dependencies\]/) }
        in_deps && /=/ && $0 !~ /^[[:space:]]*#/ { print }
    ' Cargo.toml)"
    if [ -z "$deps" ]; then
        pass "Cargo.toml sin dependencias externas"
    else
        fail "Cargo.toml declara dependencias:"
        printf '%s\n' "$deps" | sed 's/^/      /'
    fi
    if [ -f Cargo.lock ] && grep -q '^\[\[package\]\]' Cargo.lock; then
        pkgs="$(grep -c '^\[\[package\]\]' Cargo.lock)"
        if [ "$pkgs" -le 1 ]; then
            pass "Cargo.lock con un solo paquete (el propio)"
        else
            fail "Cargo.lock con $pkgs paquetes (esperado 1: solo el propio)"
        fi
    else
        skip "Cargo.lock ausente o sin paquetes (se genera al compilar)"
    fi
else
    fail "Cargo.toml ausente"
fi

# ------------------------------------------- sin KVM, sin código QEMU, etc.
section "Sin KVM / sin código QEMU / superficie host"
# Se excluyen SPEC.md, este script y docs/verification.md: mencionan KVM/QEMU
# precisamente para prohibirlos. El nombre del paquete (aegis-qemu) también
# se excluye: es el nombre del proyecto, no código de QEMU.
scan() { # scan <patrón> [dirs...] -> coincidencias (por defecto todo el proyecto)
    local pat="$1"; shift
    grep -RInE --exclude-dir=target --exclude-dir=.git \
        --exclude=SPEC.md --exclude=verify.sh --exclude=verification.md \
        --exclude=Cargo.lock \
        "$pat" "${@:-.}" 2>/dev/null
}
check_absent() { # check_absent <etiqueta> <patrón> <fail|warn> [dirs...]
    local label="$1" pat="$2" level="$3"; shift 3
    local hits
    hits="$(scan "$pat" "$@")"
    if [ -z "$hits" ]; then
        pass "$label"
    elif [ "$level" = warn ]; then
        warn "$label — revisar manualmente:"
        printf '%s\n' "$hits" | head -20 | sed 's/^/      /'
    else
        fail "$label:"
        printf '%s\n' "$hits" | head -20 | sed 's/^/      /'
    fi
}
check_absent "sin referencias a KVM (/dev/kvm, ioctl KVM, kvm_*)" \
    '/dev/kvm|KVM_|kvm_|ioctl.*[Kk]vm' fail
# QEMU: se descuenta el nombre del proyecto (AEGIS-QEMU / aegis-qemu /
# aegis_qemu) línea a línea; lo que quede en código es FAIL, en docs WARN
# (mencionar el concepto no es usar su código).
qemu_code="$(scan '[Qq][Ee][Mm][Uu]' src guest tests examples 2>/dev/null \
    | sed -E 's/AEGIS-QEMU|aegis-qemu|aegis_qemu//g' | grep -iE 'qemu' || true)"
if [ -z "$qemu_code" ]; then
    pass "sin código/referencias QEMU en src/guest/tests/examples (salvo el nombre del proyecto)"
else
    fail "referencias QEMU en código:"
    printf '%s\n' "$qemu_code" | head -20 | sed 's/^/      /'
fi
qemu_docs="$(scan '[Qq][Ee][Mm][Uu]' docs README.md 2>/dev/null \
    | sed -E 's/AEGIS-QEMU|aegis-qemu|aegis_qemu//g' | grep -iE 'qemu' || true)"
[ -z "$qemu_docs" ] || warn "docs mencionan QEMU como concepto (no es código; verificar que no se cite como dependencia)"
# Procesos/red: prohibidos en el runtime (src/guest). En examples/tests
# puede ser legítimo (p. ej. bench que mide arranque de proceso): WARN.
check_absent "runtime sin spawn de procesos (std::process::Command en src/guest)" \
    'process::Command|Command::new' fail src guest
check_absent "spawn de procesos fuera del runtime (examples/tests)" \
    'process::Command|Command::new' warn examples tests
check_absent "runtime sin red (TcpListener/TcpStream/UdpSocket en src/guest)" \
    'TcpListener|TcpStream|UdpSocket' fail src guest
check_absent "sin crates externos (extern crate)" \
    '^[[:space:]]*extern[[:space:]]+crate' fail src
# unsafe: esperado en JIT/mmap y posible en rutas calientes (get_unchecked)
# o syscalls directas. No se prohíbe, pero se lista TODO para auditoría;
# cada bloque debe tener su chequeo de rango/justificación al lado.
unsafe_hits="$(grep -RInE --exclude-dir=target '\bunsafe\b' src 2>/dev/null \
    | grep -vE ':[0-9]+:[[:space:]]*(//|///|//!)' || true)"
if [ -n "$unsafe_hits" ]; then
    warn "bloques unsafe en src/ — auditar cada uno (rango comprobado antes de get_unchecked, mmap W^X, etc.):"
    printf '%s\n' "$unsafe_hits" | sed 's/^/      /'
    info "resumen unsafe por archivo:"
    printf '%s\n' "$unsafe_hits" | cut -d: -f1 | sort | uniq -c | sed 's/^/      /'
else
    pass "sin unsafe en src/"
fi

# ------------------------------------------------------- módulos según SPEC
section "Módulos esperados (SPEC.md)"
for m in isa verifier caps memory uart timer devices interp threaded \
         jit_x86 jit_aarch64 loader assembler lang guest bench; do
    if [ -f "src/$m.rs" ]; then pass "src/$m.rs"; else fail "falta src/$m.rs"; fi
done
for f in src/lib.rs src/main.rs guest/shell.aegis; do
    if [ -f "$f" ]; then pass "$f"; else fail "falta $f"; fi
done

# ------------------------------------------------------------------- fmt
section "Formato (cargo fmt --check)"
if cargo fmt --version >/dev/null 2>&1; then
    if cargo fmt --check >/tmp/aegis-qemu-fmt.log 2>&1; then
        pass "cargo fmt --check"
    else
        fail "cargo fmt --check (detalle en /tmp/aegis-qemu-fmt.log)"
        head -30 /tmp/aegis-qemu-fmt.log | sed 's/^/      /'
    fi
else
    skip "rustfmt no disponible"
fi

# ------------------------------------------------------------------ tests
section "Tests (cargo test)"
if cargo test >/tmp/aegis-qemu-test.log 2>&1; then
    pass "cargo test"
else
    fail "cargo test (detalle en /tmp/aegis-qemu-test.log)"
    tail -40 /tmp/aegis-qemu-test.log | sed 's/^/      /'
fi
grep -E '^test result:' /tmp/aegis-qemu-test.log 2>/dev/null | sed 's/^/      /'
total_tests="$(grep -E '^test result:' /tmp/aegis-qemu-test.log 2>/dev/null \
    | awk '{s += $4} END {print s+0}')"
info "tests superados en total: $total_tests"
[ "$total_tests" -gt 0 ] || warn "0 tests ejecutados: cobertura no demostrada"

# ----------------------------------------------------------------- clippy
section "Clippy"
if [ "$QUICK" -eq 1 ]; then
    skip "clippy omitido por --quick"
elif cargo clippy --version >/dev/null 2>&1; then
    if cargo clippy --all-targets -- -D warnings >/tmp/aegis-qemu-clippy.log 2>&1; then
        pass "cargo clippy --all-targets -- -D warnings"
    else
        fail "clippy con warnings/errores (detalle en /tmp/aegis-qemu-clippy.log)"
        tail -40 /tmp/aegis-qemu-clippy.log | sed 's/^/      /'
    fi
else
    skip "clippy no disponible en este toolchain"
fi

# ------------------------------------------------------- build + tamaños
section "Build release y tamaños"
BIN="target/release/aegis-qemu"
if cargo build --release >/tmp/aegis-qemu-build.log 2>&1; then
    pass "cargo build --release"
else
    fail "cargo build --release (detalle en /tmp/aegis-qemu-build.log)"
    tail -40 /tmp/aegis-qemu-build.log | sed 's/^/      /'
fi
if [ -f "$BIN" ]; then
    info "binario: $BIN ($(stat -c%s "$BIN" 2>/dev/null || stat -f%z "$BIN") bytes)"
else
    warn "binario $BIN no encontrado tras el build"
fi
info "src/: $(find src -name '*.rs' 2>/dev/null | wc -l) archivos, \
$(cat src/*.rs 2>/dev/null | wc -l) líneas"
info "guest/: $(du -sh guest 2>/dev/null | cut -f1)  proyecto (sin target): \
$(du -sh --exclude=target . 2>/dev/null | cut -f1)"
for f in src/*.rs; do
    [ -f "$f" ] && info "$(wc -l < "$f") líneas  $f"
done

# ----------------------------------------------------------------- benches
section "Benches"
if [ "$QUICK" -eq 1 ]; then
    skip "benches omitidos por --quick"
else
    bench_ran=0
    # 1) benches/ de cargo, si existen.
    if ls benches/*.rs >/dev/null 2>&1; then
        bench_ran=1
        if timeout 300 cargo bench >/tmp/aegis-qemu-bench.log 2>&1; then
            pass "cargo bench"
        else
            fail "cargo bench (detalle en /tmp/aegis-qemu-bench.log)"
        fi
        tail -30 /tmp/aegis-qemu-bench.log | sed 's/^/      /'
    fi
    # 2) example de bench, si existe.
    for ex in examples/bench*.rs; do
        [ -f "$ex" ] || continue
        bench_ran=1
        name="$(basename "$ex" .rs)"
        if timeout 300 cargo run --release --example "$name" \
                </dev/null >/tmp/aegis-qemu-bench.log 2>&1; then
            pass "cargo run --release --example $name"
        else
            fail "example $name (detalle en /tmp/aegis-qemu-bench.log)"
        fi
        tail -30 /tmp/aegis-qemu-bench.log | sed 's/^/      /'
    done
    # 3) subcomando bench del binario, solo si --help lo anuncia
    #    (nunca se invoca a ciegas: podría abrir la shell interactiva).
    if [ "$bench_ran" -eq 0 ] && [ -x "$BIN" ]; then
        help_out="$(timeout 5 "$BIN" --help </dev/null 2>&1 || true)"
        if printf '%s' "$help_out" | grep -qi 'bench'; then
            bench_ran=1
            if timeout 300 "$BIN" bench </dev/null >/tmp/aegis-qemu-bench.log 2>&1; then
                pass "$BIN bench"
            else
                fail "$BIN bench (detalle en /tmp/aegis-qemu-bench.log)"
            fi
            tail -30 /tmp/aegis-qemu-bench.log | sed 's/^/      /'
        fi
    fi
    if [ "$bench_ran" -eq 0 ]; then
        skip "sin ruta de bench detectada (benches/, examples/bench*.rs ni subcomando en --help)"
    elif grep -qiE 'launch|vm.?create|arranque' /tmp/aegis-qemu-bench.log 2>/dev/null; then
        info "revisar la métrica de launch contra el criterio <500 ns de docs/verification.md"
    else
        warn "bench ejecutado pero sin métrica de launch identificable: el criterio <500 ns queda sin demostrar"
    fi
fi

# ------------------------------------------------- shell dentro de la VM
section "Shell guest (sonda no interactiva)"
# Solo se sondea si --help anuncia shell; stdin cerrado y timeout corto
# para no colgar la verificación en un REPL.
if [ -x "$BIN" ]; then
    help_out="$(timeout 5 "$BIN" --help </dev/null 2>&1 || true)"
    if printf '%s' "$help_out" | grep -qi 'shell'; then
        printf 'help\nexit\n' | timeout 10 "$BIN" shell \
            >/tmp/aegis-qemu-shell.log 2>&1
        rc=$?
        if [ "$rc" -eq 124 ]; then
            fail "shell no terminó con 'exit' en 10 s (posible cuelgue)"
        elif [ -s /tmp/aegis-qemu-shell.log ]; then
            pass "shell respondió a help/exit por stdin/stdout (rc=$rc)"
            head -20 /tmp/aegis-qemu-shell.log | sed 's/^/      /'
        else
            warn "shell terminó (rc=$rc) sin salida: verificar manualmente"
        fi
    else
        skip "--help no anuncia subcomando shell: verificar la shell manualmente (docs/verification.md)"
    fi
else
    skip "sin binario: sonda de shell omitida"
fi

# ----------------------------------------------------------------- resumen
printf '\nResumen: PASS=%d FAIL=%d SKIP=%d WARN=%d\n' "$PASS" "$FAIL" "$SKIP" "$WARN"
[ "$FAIL" -eq 0 ]
