#!/usr/bin/env python3
"""Host-side smoke tests for the AEGIS-OS shell.

Two targets are supported:

* a local shell binary (``--shell-bin PATH``), useful while developing the
  Rust shell on the host; and
* a kernel booted under QEMU (``--kernel PATH [--initramfs PATH]``), where
  the shell is expected on the serial console (``console=ttyS0``).

The harness speaks to the target over a PTY, sends one command at a time,
and synchronises on a unique marker printed by ``echo`` after each command
(so it does not depend on the exact prompt format).  Every command has its
own timeout; a hung command fails that case instead of hanging the suite.

Exit codes: 0 = all selected cases passed, 1 = at least one case failed,
2 = usage / spawn error.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import select
import signal
import subprocess
import sys
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Callable, Optional

# --------------------------------------------------------------------------
# Test cases
# --------------------------------------------------------------------------


@dataclass
class Case:
    name: str
    command: str
    description: str
    check: Callable[[str, "Options"], tuple[bool, str]]
    # Optional follow-up command whose output is checked instead of / in
    # addition to the main command (used by `cd /`, verified via `pwd`).
    verify_command: Optional[str] = None


@dataclass
class Options:
    expect_uname: str = "aegis"


def _lines(output: str) -> list[str]:
    return [ln.strip() for ln in output.splitlines() if ln.strip()]


def check_echo(output: str, _opts: Options) -> tuple[bool, str]:
    if any(ln == "aegis-ok" for ln in _lines(output)):
        return True, "salida exacta 'aegis-ok'"
    return False, "no apareció una línea exacta 'aegis-ok'"


def check_uname(output: str, opts: Options) -> tuple[bool, str]:
    lines = _lines(output)
    if not lines:
        return False, "uname -a no produjo salida"
    joined = " ".join(lines)
    if opts.expect_uname and opts.expect_uname.lower() not in joined.lower():
        return False, (
            f"la salida no contiene '{opts.expect_uname}' "
            "(ajusta con --expect-uname; vacío = cualquier salida)"
        )
    return True, f"uname: {joined[:120]}"


def check_ls_root(output: str, _opts: Options) -> tuple[bool, str]:
    known = {"bin", "boot", "dev", "etc", "home", "init", "lib", "proc",
             "root", "sbin", "sys", "tmp", "usr", "var"}
    found = set()
    for token in re.split(r"\s+", output):
        token = token.strip().strip("/")
        if token in known:
            found.add(token)
    if found:
        return True, f"entradas conocidas en /: {', '.join(sorted(found))}"
    if _lines(output):
        return False, "ls / dio salida pero ninguna entrada conocida de raíz"
    return False, "ls / no produjo salida"


def check_uptime(output: str, _opts: Options) -> tuple[bool, str]:
    # Linux format: "<up_seconds> <idle_seconds>"; accept a lone number too,
    # in case AEGIS-OS only reports uptime.
    m = re.search(r"(\d+(?:\.\d+)?)(?:\s+(\d+(?:\.\d+)?))?", output)
    if not m:
        return False, "no se encontró un número de uptime"
    return True, f"uptime={m.group(1)}s"


def check_pwd(output: str, _opts: Options) -> tuple[bool, str]:
    for ln in _lines(output):
        if ln.startswith("/") and " " not in ln:
            return True, f"pwd={ln}"
    return False, "pwd no devolvió una ruta absoluta"


def check_cd_root(output: str, _opts: Options) -> tuple[bool, str]:
    # `output` here is the output of the verify command (`pwd` after cd /).
    if any(ln == "/" for ln in _lines(output)):
        return True, "tras 'cd /', pwd=/"
    return False, f"tras 'cd /', pwd no es / (salida: {_lines(output)!r})"


def check_help(output: str, _opts: Options) -> tuple[bool, str]:
    known = {"echo", "uname", "ls", "cat", "pwd", "cd", "help", "exit",
             "clear", "env", "export", "history", "ps", "mount"}
    words = set(re.findall(r"[a-z][a-z0-9_-]*", output.lower()))
    found = sorted(words & known)
    if len(found) >= 2:
        return True, f"help menciona: {', '.join(found)}"
    if _lines(output):
        return False, "help dio salida pero menciona <2 comandos conocidos"
    return False, "help no produjo salida"


CASES: list[Case] = [
    Case("echo", "echo aegis-ok", "echo imprime el argumento tal cual",
         check_echo),
    Case("uname", "uname -a", "uname -a identifica el sistema",
         check_uname),
    Case("ls-root", "ls /", "ls / lista la raíz con entradas conocidas",
         check_ls_root),
    Case("proc-uptime", "cat /proc/uptime",
         "cat /proc/uptime devuelve segundos de actividad", check_uptime),
    Case("pwd", "pwd", "pwd devuelve una ruta absoluta", check_pwd),
    Case("cd-root", "cd /", "cd / cambia a la raíz (verificado con pwd)",
         check_cd_root, verify_command="pwd"),
    Case("help", "help", "help lista los comandos disponibles", check_help),
]


# --------------------------------------------------------------------------
# PTY session
# --------------------------------------------------------------------------

ANSI_RE = re.compile(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07]*\x07|\x1b[@-Z\\-_]")

DEFAULT_PROMPT_RE = r"(?:^|\n)[^\n\r]{0,80}[#$>]\s*$"


def clean(text: str) -> str:
    return ANSI_RE.sub("", text).replace("\r\n", "\n").replace("\r", "\n")


class Session:
    """A child process attached to a PTY master we read/write."""

    def __init__(self, argv: list[str], cwd: Optional[str] = None):
        import pty  # POSIX only; imported lazily for a clearer error.

        self.argv = argv
        self.buffer = ""          # everything received, cleaned
        self._raw = b""
        master, slave = pty.openpty()
        try:
            self.proc = subprocess.Popen(
                argv,
                stdin=slave,
                stdout=slave,
                stderr=slave,
                cwd=cwd,
                start_new_session=True,
                close_fds=True,
            )
        finally:
            os.close(slave)
        self.fd = master
        os.set_blocking(self.fd, False)

    # -- I/O ---------------------------------------------------------------

    def _pump(self, timeout: float) -> bool:
        """Wait up to `timeout` for data; return True if any arrived."""
        if self.proc.poll() is not None and not self._readable(0):
            return False
        r, _, _ = select.select([self.fd], [], [], max(0.0, timeout))
        if not r:
            return False
        try:
            chunk = os.read(self.fd, 65536)
        except OSError:
            return False
        if not chunk:
            return False
        self._raw += chunk
        self.buffer = clean(self._raw.decode("utf-8", errors="replace"))
        return True

    def _readable(self, timeout: float) -> bool:
        r, _, _ = select.select([self.fd], [], [], timeout)
        return bool(r)

    def send(self, line: str) -> None:
        os.write(self.fd, (line + "\n").encode())

    def wait_for(self, pattern: re.Pattern, timeout: float,
                 start: int = 0) -> Optional[re.Match]:
        """Wait until `pattern` matches buffer[start:] or timeout/process end."""
        deadline = time.monotonic() + timeout
        while True:
            m = pattern.search(self.buffer, start)
            if m:
                return m
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                return None
            if self.proc.poll() is not None:
                # Drain whatever is left, then give up.
                if not self._pump(0.2):
                    return pattern.search(self.buffer, start)
                continue
            self._pump(min(remaining, 0.25))

    # -- lifecycle -----------------------------------------------------------

    def alive(self) -> bool:
        return self.proc.poll() is None

    def close(self) -> None:
        try:
            if self.alive():
                os.killpg(self.proc.pid, signal.SIGTERM)
                try:
                    self.proc.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    os.killpg(self.proc.pid, signal.SIGKILL)
                    self.proc.wait(timeout=3)
        except (ProcessLookupError, PermissionError):
            pass
        finally:
            try:
                os.close(self.fd)
            except OSError:
                pass


# --------------------------------------------------------------------------
# Runner
# --------------------------------------------------------------------------


@dataclass
class Result:
    name: str
    command: str
    passed: bool
    detail: str
    output: str = ""
    seconds: float = 0.0


def run_command(session: Session, command: str, marker_id: int,
                timeout: float) -> tuple[bool, str]:
    """Send `command`, then a marker echo; return (saw_marker, output).

    The marker is matched anchored to its own line so the tty echo of the
    ``echo __AEGIS_DONE_n__`` input line itself cannot trigger it early.
    """
    marker = f"__AEGIS_DONE_{marker_id}__"
    start = len(session.buffer)
    session.send(command)
    session.send(f"echo {marker}")
    pattern = re.compile(rf"(?m)^(?:aegis# )?{re.escape(marker)}\s*$")
    match = session.wait_for(pattern, timeout, start=start)
    end = match.start() if match else len(session.buffer)
    output = session.buffer[start:end]
    # Drop tty-echoed input lines and stray prompt-only lines.
    kept = []
    for ln in output.splitlines():
        # Strip a leading prompt ("aegis# ", "bash-5.2# ", ...) if present.
        ln = re.sub(r"^[^\s\n]{1,80}[#$>]\s+", "", ln)
        stripped = ln.strip()
        if stripped in (command, f"echo {marker}"):
            continue
        if re.fullmatch(r"[^\s]{0,80}[#$>]", stripped):
            continue
        kept.append(ln)
    return match is not None, "\n".join(kept).strip("\n")


def run_suite(session: Session, cases: list[Case], opts: Options,
              timeout: float, fail_fast: bool,
              verbose: bool) -> list[Result]:
    results: list[Result] = []
    marker_id = 0
    for case in cases:
        t0 = time.monotonic()
        marker_id += 1
        ok, output = run_command(session, case.command, marker_id, timeout)
        detail = ""
        if not ok:
            detail = (f"timeout ({timeout:g}s) esperando el marcador tras "
                      f"'{case.command}'"
                      + ("" if session.alive() else "; el proceso terminó"))
        elif case.verify_command:
            marker_id += 1
            ok2, verify_output = run_command(
                session, case.verify_command, marker_id, timeout)
            if not ok2:
                ok = False
                detail = (f"timeout ({timeout:g}s) en la verificación "
                          f"'{case.verify_command}'")
            else:
                ok, detail = case.check(verify_output, opts)
                output = (output + "\n" + verify_output).strip("\n")
        else:
            ok, detail = case.check(output, opts)
        result = Result(case.name, case.command, ok, detail, output,
                        time.monotonic() - t0)
        results.append(result)
        print(f"{'PASS' if ok else 'FAIL'}  {case.name:<12} "
              f"$ {case.command}  ({result.seconds:.2f}s) — {detail}")
        if verbose and output:
            for ln in output.splitlines():
                print(f"      | {ln}")
        if not ok and fail_fast:
            break
        if not session.alive():
            remaining = [c for c in cases[len(results):]]
            for c in remaining:
                results.append(Result(c.name, c.command, False,
                                      "no ejecutado: el proceso terminó"))
                print(f"FAIL  {c.name:<12} $ {c.command} — "
                      "no ejecutado: el proceso terminó")
            break
    return results


# --------------------------------------------------------------------------
# CLI
# --------------------------------------------------------------------------


def build_argv(args: argparse.Namespace) -> tuple[list[str], str]:
    """Return (argv, mode) or raise ValueError with a usage message."""
    if args.shell_bin:
        path = Path(args.shell_bin)
        if not args.dry_run and not (path.is_file() and os.access(path, os.X_OK)):
            raise ValueError(f"binario shell no ejecutable: {args.shell_bin}")
        return [str(path), *args.shell_arg], "local"
    if args.kernel:
        if not args.dry_run and not Path(args.kernel).is_file():
            raise ValueError(f"kernel no encontrado: {args.kernel}")
        if args.initramfs and not args.dry_run \
                and not Path(args.initramfs).is_file():
            raise ValueError(f"initramfs no encontrado: {args.initramfs}")
        argv = [args.qemu, "-kernel", args.kernel]
        if args.initramfs:
            argv += ["-initrd", args.initramfs]
        argv += [
            "-append", args.append,
            "-m", args.memory,
            "-smp", str(args.smp),
            "-display", "none",
            "-serial", "stdio",
            "-monitor", "none",
            "-no-reboot",
        ]
        if args.machine:
            argv += ["-machine", args.machine]
        if args.accel:
            argv += ["-accel", args.accel]
        argv += args.qemu_arg
        return argv, "qemu"
    raise ValueError(
        "indica un objetivo: --shell-bin PATH  o  --kernel PATH "
        "[--initramfs PATH]  (ver --help)")


def parse_args(argv: Optional[list[str]] = None) -> argparse.Namespace:
    p = argparse.ArgumentParser(
        prog="test-shell.py",
        description="Smoke tests host de la shell de AEGIS-OS: envía comandos "
                    "a un binario shell local o a un kernel bajo QEMU "
                    "(consola serie) y verifica las salidas esperadas.",
        epilog="Ejemplos:\n"
               "  %(prog)s --shell-bin ./target/debug/aegis-shell\n"
               "  %(prog)s --kernel build/bzImage --initramfs build/initramfs.cpio.gz\n"
               "  %(prog)s --list\n"
               "Códigos de salida: 0 todo pasa, 1 algún caso falla, "
               "2 error de uso/arranque.",
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    target = p.add_argument_group("objetivo (uno de los dos)")
    target.add_argument("--shell-bin", metavar="PATH",
                        help="binario shell local a probar")
    target.add_argument("--shell-arg", action="append", default=[],
                        metavar="ARG",
                        help="argumento extra para --shell-bin (repetible)")
    target.add_argument("--kernel", metavar="PATH",
                        help="kernel a arrancar con QEMU")
    target.add_argument("--initramfs", metavar="PATH",
                        help="initramfs/initrd para QEMU (con --kernel)")

    qemu = p.add_argument_group("QEMU")
    qemu.add_argument("--qemu", default="qemu-system-x86_64", metavar="PATH",
                      help="binario QEMU (defecto: %(default)s)")
    qemu.add_argument("--append", default="console=ttyS0 earlyprintk=serial",
                      metavar="ARGS",
                      help="línea de comandos del kernel (defecto: %(default)s)")
    qemu.add_argument("--memory", default="256M", metavar="SIZE",
                      help="RAM para QEMU (defecto: %(default)s)")
    qemu.add_argument("--smp", type=int, default=1, metavar="N",
                      help="vCPUs para QEMU (defecto: %(default)s)")
    qemu.add_argument("--machine", metavar="NAME", help="máquina QEMU (-machine)")
    qemu.add_argument("--accel", metavar="NAME",
                      help="acelerador QEMU (-accel), p. ej. kvm o tcg")
    qemu.add_argument("--qemu-arg", action="append", default=[], metavar="ARG",
                      help="argumento extra para QEMU (repetible)")

    run = p.add_argument_group("ejecución")
    run.add_argument("--timeout", type=float, default=10.0, metavar="SEG",
                     help="timeout por comando (defecto: %(default)s)")
    run.add_argument("--boot-timeout", type=float, default=None, metavar="SEG",
                     help="espera del prompt inicial (defecto: 5 local, 30 QEMU; "
                          "0 = no esperar)")
    run.add_argument("--prompt", default=DEFAULT_PROMPT_RE, metavar="REGEX",
                     help="regex del prompt inicial")
    run.add_argument("--require-prompt", action="store_true",
                     help="fallar si no aparece el prompt en --boot-timeout "
                          "(por defecto se continúa con un aviso)")
    run.add_argument("--case", action="append", default=[], metavar="NOMBRE",
                     help="ejecutar solo este caso (repetible; ver --list)")
    run.add_argument("--expect-uname", default="aegis", metavar="TEXTO",
                     help="texto que debe contener 'uname -a', sin distinguir "
                          "mayúsculas (defecto: %(default)s; '' = cualquiera)")
    run.add_argument("--fail-fast", action="store_true",
                     help="parar en el primer caso que falle")
    run.add_argument("--cwd", metavar="DIR",
                     help="directorio de trabajo del proceso objetivo")
    run.add_argument("--log-file", metavar="PATH",
                     help="guardar la transcripción completa en este fichero")
    run.add_argument("--json", action="store_true",
                     help="imprimir también un resumen JSON al final")
    run.add_argument("--verbose", "-v", action="store_true",
                     help="mostrar la salida de cada comando")
    run.add_argument("--dry-run", action="store_true",
                     help="imprimir el comando objetivo y salir sin ejecutarlo")
    run.add_argument("--list", action="store_true",
                     help="listar los casos de prueba y salir")
    return p.parse_args(argv)


def main(argv: Optional[list[str]] = None) -> int:
    args = parse_args(argv)

    if args.list:
        for case in CASES:
            extra = (f"  (verificación: {case.verify_command})"
                     if case.verify_command else "")
            print(f"{case.name:<12} $ {case.command}{extra}\n"
                  f"{'':<12} {case.description}")
        return 0

    if args.shell_bin and args.kernel:
        print("error: --shell-bin y --kernel son excluyentes", file=sys.stderr)
        return 2
    if args.timeout <= 0:
        print("error: --timeout debe ser > 0", file=sys.stderr)
        return 2

    selected = CASES
    if args.case:
        by_name = {c.name: c for c in CASES}
        unknown = [n for n in args.case if n not in by_name]
        if unknown:
            print(f"error: casos desconocidos: {', '.join(unknown)} "
                  f"(válidos: {', '.join(by_name)})", file=sys.stderr)
            return 2
        selected = [by_name[n] for n in args.case]

    try:
        target_argv, mode = build_argv(args)
    except ValueError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2

    print(f"objetivo ({mode}): {' '.join(target_argv)}")
    if args.dry_run:
        print("dry-run: no se ejecuta nada")
        return 0

    boot_timeout = args.boot_timeout
    if boot_timeout is None:
        boot_timeout = 30.0 if mode == "qemu" else 5.0

    try:
        session = Session(target_argv, cwd=args.cwd)
    except (OSError, ImportError) as exc:
        print(f"error: no se pudo arrancar el objetivo: {exc}",
              file=sys.stderr)
        return 2

    results: list[Result] = []
    try:
        if boot_timeout > 0:
            session.send("")  # elicita el prompt en shells ya arrancadas
            prompt_re = re.compile(args.prompt)
            if session.wait_for(prompt_re, boot_timeout) is None:
                msg = (f"sin prompt en {boot_timeout:g}s "
                       f"({len(session.buffer)} bytes recibidos)")
                if args.require_prompt or not session.alive():
                    print(f"FAIL  boot         — {msg}")
                    results.append(Result("boot", "", False, msg))
                    return _finish(args, session, results)
                print(f"aviso: {msg}; se continúa igualmente "
                      "(usa --require-prompt para fallar aquí)")
        results = run_suite(session, selected, Options(args.expect_uname),
                            args.timeout, args.fail_fast, args.verbose)
    except KeyboardInterrupt:
        print("\ninterrumpido", file=sys.stderr)
        return 130
    finally:
        transcript = session.buffer
        session.close()
        if args.log_file:
            Path(args.log_file).write_text(transcript, encoding="utf-8")
            print(f"transcripción guardada en {args.log_file}")
    return _finish(args, None, results)


def _finish(args: argparse.Namespace, session: Optional[Session],
            results: list[Result]) -> int:
    if session is not None:  # early boot failure path
        transcript = session.buffer
        session.close()
        if args.log_file:
            Path(args.log_file).write_text(transcript, encoding="utf-8")
            print(f"transcripción guardada en {args.log_file}")
    passed = sum(1 for r in results if r.passed)
    print(f"\n{passed}/{len(results)} casos OK")
    if args.json:
        print(json.dumps({
            "passed": passed,
            "total": len(results),
            "results": [
                {"name": r.name, "command": r.command, "passed": r.passed,
                 "detail": r.detail, "output": r.output,
                 "seconds": round(r.seconds, 3)}
                for r in results
            ],
        }, ensure_ascii=False, indent=2))
    return 0 if results and passed == len(results) else 1


if __name__ == "__main__":
    sys.exit(main())
