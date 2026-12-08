#!/usr/bin/env bash
# test-unoq.sh — prueba NO destructiva de AEGIS-QEMU en la Arduino Uno Q real.
#
# Qué hace:
#   1. Cross-compila a aarch64-unknown-linux-musl (binario estático, sin
#      depender de la glibc de la placa).
#   2. Sube por scp SOLO a ~/aegis-qemu-test/ en uno-q-marioo.
#   3. Corre bench_boot / bench_exec y la shell invitada con input por stdin.
#   4. Captura toda la salida en logs locales con timestamp.
#
# Qué NO hace: sudo, flashear, borrar nada fuera de ~/aegis-qemu-test/,
# cambiar governor/frecuencias, instalar paquetes en la placa.
#
# Uso:
#   scripts/test-unoq.sh              # build + subida + benches + shell
#   scripts/test-unoq.sh --dry-run    # solo build y chequeos locales, sin ssh
#   scripts/test-unoq.sh --skip-build # reutiliza el binario ya compilado
#
# Variables de entorno opcionales:
#   UNOQ_HOST       destino ssh      (defecto: arduino@uno-q-marioo)
#   UNOQ_DIR        dir remoto       (defecto: aegis-qemu-test, bajo $HOME)
#   SHELL_INPUT     input para shell (defecto: "help\nexit\n")
#   BENCH_TIMEOUT   timeout por bench en segundos (defecto: 120)
#   RESULTS_DIR     dónde guardar logs locales
#
# Contrato esperado con el binario (cualquiera de las dos formas):
#   a) subcomandos:  aegis-qemu bench_boot | bench_exec | shell
#      (también se prueban las variantes bench-boot / bench-exec)
#   b) ejemplos Cargo: examples/bench_boot.rs, examples/bench_exec.rs
# El script mira primero `--help` en la placa y elige; si no hay ayuda
# útil, prueba las variantes en orden y deja cada intento en el log.
set -euo pipefail

PROJECT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$PROJECT_DIR"
export PATH="$HOME/.cargo/bin:$PATH"

TARGET="aarch64-unknown-linux-musl"
BIN_NAME="aegis-qemu"
UNOQ_HOST="${UNOQ_HOST:-arduino@uno-q-marioo}"
UNOQ_DIR="${UNOQ_DIR:-aegis-qemu-test}"
SHELL_INPUT="${SHELL_INPUT:-help
exit
}"
BENCH_TIMEOUT="${BENCH_TIMEOUT:-120}"
STAMP="$(date +%Y%m%d-%H%M%S)"
RESULTS_DIR="${RESULTS_DIR:-$PROJECT_DIR/bench/unoq-$STAMP}"

DRY_RUN=0
SKIP_BUILD=0
for arg in "$@"; do
    case "$arg" in
        --dry-run)    DRY_RUN=1 ;;
        --skip-build) SKIP_BUILD=1 ;;
        -h|--help)
            sed -n '2,40p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
            exit 0 ;;
        *) echo "argumento desconocido: $arg (usa --help)" >&2; exit 64 ;;
    esac
done

# Seguridad: el dir remoto debe ser un nombre simple bajo $HOME.
case "$UNOQ_DIR" in
    ""|*/*|*..*|/*)
        echo "ERROR: UNOQ_DIR debe ser un nombre simple bajo \$HOME, no '$UNOQ_DIR'" >&2
        exit 64 ;;
esac

SSH_OPTS=(
    -i "$HOME/.ssh/id_ed25519"
    -o IdentitiesOnly=yes
    -o "ProxyCommand=nc -X connect -x hatch-egress-proxy:3130 %h %p"
    -o BatchMode=yes
    -o ConnectTimeout=15
    -o StrictHostKeyChecking=accept-new
)

log() { printf '[unoq] %s\n' "$*"; }
die() { printf '[unoq] ERROR: %s\n' "$1" >&2; exit "${2:-1}"; }

# ---------------------------------------------------------------- build ---
BIN_PATH="$PROJECT_DIR/target/$TARGET/release/$BIN_NAME"
EXAMPLE_BINS=()
for ex in bench_boot bench_exec; do
    [ -f "examples/$ex.rs" ] && EXAMPLE_BINS+=("$ex")
done

if [ "$SKIP_BUILD" -eq 0 ]; then
    [ -f src/main.rs ] || die "src/main.rs no existe todavía: no hay binario que probar y NO se contacta la placa." 2
    command -v cargo >/dev/null || die "cargo no está en PATH (buscado también en ~/.cargo/bin)."
    if ! rustup target list --installed 2>/dev/null | grep -qx "$TARGET"; then
        die "falta el target $TARGET. Instálalo tú con: rustup target add $TARGET" 3
    fi
    log "cross-compilando $BIN_NAME para $TARGET (release, LTO según Cargo.toml)…"
    cargo build --release --target "$TARGET"
    if [ "${#EXAMPLE_BINS[@]}" -gt 0 ]; then
        log "compilando ejemplos: ${EXAMPLE_BINS[*]}"
        cargo build --release --target "$TARGET" --examples
    fi
fi

[ -x "$BIN_PATH" ] || die "no existe el binario $BIN_PATH (¿ya integró el coordinador src/main.rs?). No se contacta la placa." 2

UPLOAD=("$BIN_PATH")
for ex in "${EXAMPLE_BINS[@]}"; do
    p="$PROJECT_DIR/target/$TARGET/release/examples/$ex"
    [ -x "$p" ] && UPLOAD+=("$p")
done

if command -v file >/dev/null; then
    for p in "${UPLOAD[@]}"; do
        desc="$(file -b "$p")"
        log "binario: $(basename "$p") — $desc"
        case "$desc" in
            *aarch64*) ;;
            *) die "$(basename "$p") no es aarch64; no se sube nada a la placa." 4 ;;
        esac
    done
fi
sha256sum "${UPLOAD[@]}" | sed 's/^/[unoq] sha256 local: /'

if [ "$DRY_RUN" -eq 1 ]; then
    log "--dry-run: build y chequeos locales OK. No se hizo ssh ni scp."
    exit 0
fi

# ------------------------------------------------------------- subida -----
mkdir -p "$RESULTS_DIR"
log "logs locales en $RESULTS_DIR"

remote() { ssh "${SSH_OPTS[@]}" "$UNOQ_HOST" "$@"; }

log "conectando a $UNOQ_HOST (solo se toca ~/$UNOQ_DIR)…"
remote "mkdir -p \"\$HOME/$UNOQ_DIR\"" \
    || die "ssh falló. Revisa Tailscale/proxy y que la clave esté autorizada en la placa." 5

# Contexto de la placa: imprescindible para interpretar los ns.
remote 'uname -a; echo ---; nproc; echo ---; (lscpu 2>/dev/null | head -n 20) || grep -m1 "model name" /proc/cpuinfo || true; echo ---; free -m 2>/dev/null | head -n 2 || true' \
    | tee "$RESULTS_DIR/00-placa.txt"

log "subiendo ${#UPLOAD[@]} binario(s) a ~/$UNOQ_DIR/ …"
scp "${SSH_OPTS[@]}" "${UPLOAD[@]}" "$UNOQ_HOST:$UNOQ_DIR/"
remote "cd \"\$HOME/$UNOQ_DIR\" && chmod +x ${UPLOAD[*]##*/} && sha256sum ${UPLOAD[*]##*/}" \
    | tee "$RESULTS_DIR/01-sha256-remoto.txt"

# ------------------------------------------------------------ ejecución ---
# run_capture <etiqueta> <timeout_s> <comando-remoto> [stdin]
# Devuelve 0 si el comando remoto salió con 0; nunca aborta el script.
run_capture() {
    local label="$1" tmo="$2" cmd="$3" input="${4:-}"
    local logfile="$RESULTS_DIR/$label.txt"
    log "corriendo: $cmd  (timeout ${tmo}s, log $label.txt)"
    {
        echo "\$ $cmd"
        [ -n "$input" ] && printf 'stdin: %q\n' "$input"
        echo "--- salida ---"
    } > "$logfile"
    local rc=0
    if [ -n "$input" ]; then
        printf '%s' "$input" | remote "cd \"\$HOME/$UNOQ_DIR\" && timeout $tmo $cmd" >> "$logfile" 2>&1 || rc=$?
    else
        remote "cd \"\$HOME/$UNOQ_DIR\" && timeout $tmo $cmd" >> "$logfile" 2>&1 || rc=$?
    fi
    echo "--- exit: $rc ---" >> "$logfile"
    cat "$logfile"
    return "$rc"
}

# Ayuda del binario: decide si bench_boot/shell son subcomandos.
HELP_OUT="$(remote "cd \"\$HOME/$UNOQ_DIR\" && timeout 5 ./$BIN_NAME --help" 2>&1 || true)"
printf '%s\n' "$HELP_OUT" | tee "$RESULTS_DIR/02-help.txt"

FAILURES=0

# bench_boot / bench_exec: ejemplo separado si existe; si no, subcomando.
for bench in bench_boot bench_exec; do
    dashed="${bench//_/-}"
    if [ -x "$PROJECT_DIR/target/$TARGET/release/examples/$bench" ]; then
        run_capture "10-$bench" "$BENCH_TIMEOUT" "./$bench" || FAILURES=$((FAILURES+1))
    elif printf '%s' "$HELP_OUT" | grep -q "$bench"; then
        run_capture "10-$bench" "$BENCH_TIMEOUT" "./$BIN_NAME $bench" || FAILURES=$((FAILURES+1))
    elif printf '%s' "$HELP_OUT" | grep -q "$dashed"; then
        run_capture "10-$bench" "$BENCH_TIMEOUT" "./$BIN_NAME $dashed" || FAILURES=$((FAILURES+1))
    else
        # Sin ayuda útil: probar variantes en orden hasta que una salga 0.
        ok=0
        for variant in "$bench" "$dashed" "bench ${bench#bench_}"; do
            if run_capture "10-$bench" "$BENCH_TIMEOUT" "./$BIN_NAME $variant"; then ok=1; break; fi
        done
        [ "$ok" -eq 1 ] || FAILURES=$((FAILURES+1))
    fi
done

# Shell invitada con input por stdin (prompt = arranque invitado observable).
if printf '%s' "$HELP_OUT" | grep -qw shell; then
    run_capture "20-shell" 15 "./$BIN_NAME shell" "$SHELL_INPUT" || FAILURES=$((FAILURES+1))
else
    ok=0
    for variant in "shell" ""; do
        if run_capture "20-shell" 15 "./$BIN_NAME $variant" "$SHELL_INPUT"; then ok=1; break; fi
    done
    [ "$ok" -eq 1 ] || FAILURES=$((FAILURES+1))
fi

# Coste de proceso (fork/exec + runtime + --help), SOLO como referencia:
# es otra definición distinta del arranque de la VM, ver docs/unoq.md.
log "midiendo coste de proceso (20× --help, referencia, no es el boot)…"
remote "cd \"\$HOME/$UNOQ_DIR\" && s=\$(date +%s%N); for i in \$(seq 1 20); do ./$BIN_NAME --help >/dev/null 2>&1; done; e=\$(date +%s%N); echo \"proceso+help: \$(( (e-s)/20 )) ns de media (20 ejecuciones)\"" \
    | tee "$RESULTS_DIR/30-proceso.txt" || true

echo
if [ "$FAILURES" -eq 0 ]; then
    log "OK: benches y shell corrieron en la Uno Q. Logs en $RESULTS_DIR"
    log "Interpreta los ns según las definiciones de docs/unoq.md (no mezclar)."
else
    log "terminó con $FAILURES paso(s) fallidos; revisa los logs en $RESULTS_DIR" >&2
    exit 1
fi
