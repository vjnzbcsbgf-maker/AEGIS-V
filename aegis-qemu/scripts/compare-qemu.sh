#!/bin/sh
# compare-qemu.sh — medición honesta y reproducible contra QEMU TCG.
#
# Qué mide (y qué NO):
#   * Un guest bare-metal AArch64 mínimo (sin firmware, sin kernel, sin
#     dispositivos salvo los que crea la máquina `virt`): bucle entero
#     sum += n; n -= 1; b.ne  (3 instrucciones guest por iteración),
#     salida por semihosting (SYS_WRITE0 + SYS_EXIT).
#   * NO mide arranque de Linux/Alpine ni emulación x86: eso es otro
#     alcance (ver docs/comparison.md). Aquí solo hay un contexto de
#     orden de magnitud: coste fijo de proceso+máquina y ritmo de un
#     bucle entero simple bajo TCG.
#
# Uso:
#   scripts/compare-qemu.sh
#   REPS=7 SIZES="1 10000000 100000000" scripts/compare-qemu.sh
#   AEGIS_BENCH_CMD="./target/release/aegis-qemu bench" scripts/compare-qemu.sh
#     (opcional: si se define, se ejecuta tal cual al final; este script
#      no inventa el nombre del binario de bench de AEGIS-QEMU)
#
# Salida: mediana y mínimo por tamaño, y ritmo incremental entre el
# tamaño mayor y el segundo mayor (la pendiente cancela el coste fijo
# de arranque de proceso/máquina/semihosting, que también se reporta
# aparte con N=1).
#
# Requiere: qemu-system-aarch64 y python3. Sin KVM: se fuerza -accel tcg.
# Código de salida: 0 si midió; 1 si falta QEMU o una corrida falla.
set -eu

REPS="${REPS:-5}"
SIZES="${SIZES:-1 10000000 100000000}"
QEMU="${QEMU:-qemu-system-aarch64}"

if ! command -v "$QEMU" >/dev/null 2>&1; then
    echo "SKIP: '$QEMU' no está instalado en esta máquina; no se mide nada."
    echo "      (Sin QEMU no hay cifra que reportar: no se estima ni se copia de otro host.)"
    exit 1
fi
if ! command -v python3 >/dev/null 2>&1; then
    echo "ERROR: falta python3 (se usa para generar el guest y cronometrar)." >&2
    exit 1
fi

echo "host: $(uname -srm)  cpus=$(nproc 2>/dev/null || echo '?')"
grep -m1 'model name' /proc/cpuinfo 2>/dev/null || true
"$QEMU" --version | head -n 1
echo "accel: tcg (forzado; KVM no se usa aunque exista)"
echo "reps=$REPS sizes=$SIZES"
echo

REPS="$REPS" SIZES="$SIZES" QEMU="$QEMU" python3 - <<'PY'
import os, statistics, struct, subprocess, sys, tempfile, time

QEMU = os.environ["QEMU"]
REPS = int(os.environ["REPS"])
SIZES = [int(s) for s in os.environ["SIZES"].split()]
assert REPS >= 1 and len(SIZES) >= 2 and all(n >= 1 for n in SIZES), \
    "REPS>=1 y SIZES con >=2 enteros >=1 (N=0 haría el bucle infinito: subs/b.ne)"

def movz(rd, imm, shift=0):
    return 0xD2800000 | (shift // 16) << 21 | (imm & 0xFFFF) << 5 | rd

def movk(rd, imm, shift):
    return 0xF2800000 | (shift // 16) << 21 | (imm & 0xFFFF) << 5 | rd

def build_guest(n, path):
    """Bucle suma AArch64 bare-metal; sale por semihosting imprimiendo 'done'."""
    w = [movz(0, 0)]                       # x0 = suma = 0
    w.append(movz(1, n & 0xFFFF))          # x1 = N
    if n >> 16:
        w.append(movk(1, (n >> 16) & 0xFFFF, 16))
    if n >> 32:
        w.append(movk(1, (n >> 32) & 0xFFFF, 32))
    loop = len(w)
    w.append(0x8B010000)                   # add  x0, x0, x1
    w.append(0xF1000421)                   # subs x1, x1, #1
    w.append(0x54000000 | (((loop - len(w)) & 0x7FFFF) << 5) | 1)  # b.ne loop
    w.append(movz(0, 4))                   # SYS_WRITE0
    adr_msg = len(w); w.append(0)          # adr x1, msg   (rellenado abajo)
    w.append(0xD45E0000)                   # hlt #0xf000 (semihosting)
    w.append(movz(0, 0x18))                # SYS_EXIT
    adr_blk = len(w); w.append(0)          # adr x1, bloque_exit
    w.append(0xD45E0000)
    w.append(0x14000000)                   # b .  (si SYS_EXIT no saliera)
    msg = b"done\n\x00\x00\x00"
    block = struct.pack("<QQ", 0x20026, 0)  # ADP_Stopped_ApplicationExit, código 0
    data = len(w) * 4
    for idx, target in ((adr_msg, data), (adr_blk, data + len(msg))):
        imm = target - idx * 4
        w[idx] = 0x10000000 | (imm & 3) << 29 | ((imm >> 2) & 0x7FFFF) << 5 | 1
    with open(path, "wb") as f:
        f.write(struct.pack("<%dI" % len(w), *w) + msg + block)

def run_once(guest):
    # -nodefaults/-nic none: máquina mínima a propósito. El coste fijo así
    # medido es una cota baja del arranque típico de QEMU, no un arranque
    # con firmware/disco/red. La RAM de `virt` empieza en 0x40000000 pero
    # ahí QEMU coloca el DTB (0x40000000-0x40100000): el guest va en
    # 0x40200000 para no solaparlo.
    cmd = [QEMU, "-machine", "virt", "-cpu", "cortex-a72", "-accel", "tcg",
           "-m", "128", "-nodefaults", "-nic", "none",
           "-display", "none", "-serial", "none", "-monitor", "none",
           "-semihosting-config", "enable=on,target=native",
           "-device", "loader,file=%s,addr=0x40200000,cpu-num=0" % guest]
    t = time.perf_counter()
    r = subprocess.run(cmd, capture_output=True, text=True, timeout=60)
    dt = time.perf_counter() - t
    if r.returncode != 0 or "done" not in r.stderr:
        sys.exit("ERROR: corrida inválida rc=%s stderr=%r" % (r.returncode, r.stderr[:300]))
    return dt

results = {}
with tempfile.TemporaryDirectory() as td:
    guest = os.path.join(td, "guest.bin")
    for n in SIZES:
        build_guest(n, guest)
        times = [run_once(guest) for _ in range(REPS)]
        results[n] = times
        print("N=%-12d reps=%d  mediana=%.4f s  min=%.4f s  (todas: %s)"
              % (n, REPS, statistics.median(times), min(times),
                 " ".join("%.4f" % t for t in times)))

base = statistics.median(results[SIZES[0]])
print()
print("coste fijo aprox. (N=%d, mediana): %.1f ms  "
      "[proceso + máquina virt mínima + TCG + 2 llamadas semihosting]"
      % (SIZES[0], base * 1000))
n1, n2 = SIZES[-2], SIZES[-1]
dt = statistics.median(results[n2]) - statistics.median(results[n1])
if dt > 0 and n2 > n1:
    ns_iter = dt / (n2 - n1) * 1e9
    print("ritmo incremental (%d -> %d iteraciones): %.2f ns/iter, "
          "%.0f Miter/s, %.0f Minstr-guest/s (3 instr/iter)"
          % (n1, n2, ns_iter, 1e3 / ns_iter, 3e3 / ns_iter))
    print("ojo: instr AArch64 != instr AEGIS; es contexto, no un ranking.")
else:
    print("ritmo incremental: no calculable (delta <= 0); sube SIZES o REPS.")
PY

if [ -n "${AEGIS_BENCH_CMD:-}" ]; then
    echo
    echo "== AEGIS_BENCH_CMD: $AEGIS_BENCH_CMD =="
    # Sin comillas a propósito: es un comando con argumentos dado por quien integra.
    # shellcheck disable=SC2086
    $AEGIS_BENCH_CMD
else
    echo
    echo "(AEGIS_BENCH_CMD no definido: no se ejecuta ningún bench de AEGIS-QEMU;"
    echo " las cifras internas las pone integración, ver docs/comparison.md)"
fi
