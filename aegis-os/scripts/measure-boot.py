#!/usr/bin/env python3
"""Mide el arranque de AEGIS-OS en QEMU por la consola serie.

Definición exacta de la medida principal (``time_to_prompt_s``):

* ``t0``: instante (reloj monotónico del host) inmediatamente anterior a
  ``subprocess.Popen()`` que lanza QEMU.
* ``t1``: instante en que el host lee por primera vez, desde la salida serie
  de QEMU, el prompt completo (por defecto ``aegis#``).
* Resultado: ``t1 - t0`` en segundos de reloj de pared (wall-clock).

Por tanto incluye: creación del proceso QEMU, inicialización de la máquina
virtual, carga/descompresión del kernel, desempaquetado del initramfs y
arranque del init/shell hasta que imprime el prompt. No incluye compilar o
generar los artefactos, ni los comandos enviados después del prompt, ni el
apagado.

Tras ver el prompt envía, esperando un prompt nuevo tras cada uno:

    echo aegis-boot-ok
    uname -a
    cat /proc/uptime

El ``uptime`` del guest se guarda como dato complementario: su origen es el
arranque del kernel, no el spawn de QEMU en el host, así que no sustituye a
la medida principal.

Uso típico:

    scripts/measure-boot.py \
        --kernel artifacts/vmlinuz \
        --initramfs artifacts/initramfs.cpio.gz \
        --append-extra 'rdinit=/init' \
        --runs 10 --warmup 1

    scripts/measure-boot.py --dry-run --kernel artifacts/vmlinuz \
        --initramfs artifacts/initramfs.cpio.gz

``--dry-run`` no exige que existan QEMU, el kernel ni el initramfs: solo
imprime la configuración y el comando exacto que se ejecutaría.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import re
import select
import shlex
import shutil
import signal
import statistics
import subprocess
import sys
import time
from dataclasses import dataclass, field
from datetime import datetime, timezone
from pathlib import Path

DEFAULT_COMMANDS = ["echo aegis-boot-ok", "uname -a", "cat /proc/uptime"]
DEFAULT_PROMPT = "aegis#"
ARCH_DEFAULTS = {
    # arch -> (binario QEMU, consola serie del kernel, machine, cpu)
    "x86_64": ("qemu-system-x86_64", "ttyS0,115200", None, None),
    "aarch64": ("qemu-system-aarch64", "ttyAMA0,115200", "virt", "cortex-a57"),
}


# --------------------------------------------------------------------------
# Configuración
# --------------------------------------------------------------------------

@dataclass
class Config:
    qemu: str
    kernel: str
    initramfs: str | None
    append: str
    memory: str
    smp: int
    machine: str | None
    cpu: str | None
    accel: str  # ya resuelto: "kvm" o "tcg"
    prompt: str
    commands: list[str]
    runs: int
    warmup: int
    timeout: float
    command_timeout: float
    shutdown_command: str | None
    shutdown_timeout: float
    delay: float
    extra_qemu_args: list[str]
    log_dir: Path | None
    json_path: Path | None
    hash_artifacts: bool

    def qemu_command(self) -> list[str]:
        cmd = [self.qemu]
        if self.machine:
            cmd += ["-machine", self.machine]
        if self.cpu:
            cmd += ["-cpu", self.cpu]
        cmd += [
            "-accel", self.accel,
            "-m", self.memory,
            "-smp", str(self.smp),
            "-kernel", self.kernel,
        ]
        if self.initramfs:
            cmd += ["-initrd", self.initramfs]
        cmd += [
            "-append", self.append,
            # Serie <-> stdio del proceso; sin ventana ni monitor que
            # puedan multiplexar/interferir con la consola.
            "-display", "none",
            "-monitor", "none",
            "-serial", "stdio",
            "-no-reboot",
        ]
        cmd += self.extra_qemu_args
        return cmd


def project_root() -> Path:
    here = Path(__file__).resolve()
    if here.parent.name == "scripts":
        return here.parent.parent
    return Path.cwd()


def resolve_accel(requested: str) -> str:
    if requested in ("kvm", "tcg"):
        return requested
    # auto: KVM solo si el dispositivo es accesible; nunca se cambia en
    # silencio a mitad de una serie de medidas (se resuelve una sola vez).
    kvm = Path("/dev/kvm")
    if kvm.exists() and os.access(kvm, os.R_OK | os.W_OK):
        return "kvm"
    return "tcg"


def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(
        prog="measure-boot.py",
        description=(
            "Lanza QEMU (kernel + initramfs, serie por stdio), mide el "
            "wall-clock desde el spawn hasta ver el prompt 'aegis#', envía "
            "echo/uname/cat /proc/uptime, guarda logs y repite N veces "
            "reportando la mediana."
        ),
        epilog=(
            "Ejemplo: %(prog)s --kernel artifacts/vmlinuz "
            "--initramfs artifacts/initramfs.cpio.gz "
            "--append-extra 'rdinit=/init' --runs 10 --warmup 1\n"
            "Sin QEMU/artefactos: %(prog)s --dry-run"
        ),
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    p.add_argument("--kernel", default=None,
                   help="ruta al kernel (vmlinuz/bzImage/Image). "
                        "Obligatorio salvo con --dry-run.")
    p.add_argument("--initramfs", default=None,
                   help="ruta al initramfs (cpio[.gz]); si se omite no se "
                        "pasa -initrd a QEMU.")
    p.add_argument("--arch", choices=sorted(ARCH_DEFAULTS), default="x86_64",
                   help="arquitectura guest; fija binario QEMU, consola y "
                        "machine/cpu por defecto (defecto: x86_64).")
    p.add_argument("--qemu", default=None,
                   help="binario QEMU (defecto según --arch).")
    p.add_argument("--append", default=None,
                   help="cmdline completa del kernel; sustituye a la de "
                        "defecto 'console=<serie> panic=-1'.")
    p.add_argument("--append-extra", default="",
                   help="texto añadido al final de la cmdline, p. ej. "
                        "'rdinit=/init quiet'.")
    p.add_argument("--memory", default="512M", help="RAM del guest (defecto: 512M).")
    p.add_argument("--smp", type=int, default=1, help="vCPU del guest (defecto: 1).")
    p.add_argument("--machine", default=None, help="valor de -machine de QEMU.")
    p.add_argument("--cpu", default=None, help="valor de -cpu de QEMU.")
    p.add_argument("--accel", choices=["auto", "kvm", "tcg"], default="auto",
                   help="aceleración: auto = kvm si /dev/kvm es accesible, "
                        "si no tcg; se resuelve una vez y queda registrada "
                        "(defecto: auto). No mezclar accel entre series.")
    p.add_argument("--qemu-arg", action="append", default=[], metavar="ARG",
                   help="argumento extra para QEMU, repetible. Para valores "
                        "con guión usar --qemu-arg=-nodefaults.")
    p.add_argument("--prompt", default=DEFAULT_PROMPT,
                   help="prompt serie que marca 'arrancado' "
                        f"(defecto: {DEFAULT_PROMPT!r}). Debe ser único: si "
                        "aparece antes en el log, la medida se corta ahí.")
    p.add_argument("--command", action="append", default=None, metavar="CMD",
                   help="comando a enviar tras el prompt, repetible. Si se "
                        "omite: " + "; ".join(DEFAULT_COMMANDS) + ".")
    p.add_argument("--runs", "-n", type=int, default=5,
                   help="repeticiones medidas (defecto: 5).")
    p.add_argument("--warmup", type=int, default=0,
                   help="arranques previos de calentamiento, excluidos de "
                        "las estadísticas (defecto: 0).")
    p.add_argument("--timeout", type=float, default=60.0,
                   help="segundos máximos esperando el primer prompt "
                        "(defecto: 60).")
    p.add_argument("--command-timeout", type=float, default=10.0,
                   help="segundos máximos esperando el prompt tras cada "
                        "comando (defecto: 10).")
    p.add_argument("--shutdown-command", default="poweroff -f",
                   help="comando de apagado al final de cada run "
                        "(defecto: 'poweroff -f'; '' para no enviar ninguno "
                        "y terminar QEMU directamente).")
    p.add_argument("--shutdown-timeout", type=float, default=3.0,
                   help="gracia para el apagado antes de SIGTERM/SIGKILL al "
                        "grupo de procesos (defecto: 3).")
    p.add_argument("--delay", type=float, default=0.0,
                   help="pausa en segundos entre runs (defecto: 0).")
    p.add_argument("--log-dir", default=None,
                   help="directorio de logs por run y summary.json "
                        "(defecto: <proyecto>/logs/boot-measure/<fecha-hora>/).")
    p.add_argument("--no-logs", action="store_true",
                   help="no escribir logs ni summary.json.")
    p.add_argument("--json", default=None, metavar="PATH",
                   help="ruta extra donde escribir el resumen JSON.")
    p.add_argument("--no-hash", action="store_true",
                   help="no calcular SHA-256 de kernel/initramfs para el "
                        "resumen (por defecto sí, una sola vez).")
    p.add_argument("--dry-run", action="store_true",
                   help="imprimir configuración y comando QEMU exacto sin "
                        "ejecutar nada; no exige QEMU ni artefactos.")
    return p


def parse_config(argv: list[str] | None = None) -> tuple[Config, bool]:
    parser = build_parser()
    args = parser.parse_args(argv)

    if args.runs < 1:
        parser.error("--runs debe ser >= 1")
    if args.warmup < 0:
        parser.error("--warmup debe ser >= 0")
    if args.smp < 1:
        parser.error("--smp debe ser >= 1")
    for name in ("timeout", "command_timeout", "shutdown_timeout", "delay"):
        if getattr(args, name) < 0:
            parser.error(f"--{name.replace('_', '-')} debe ser >= 0")
    if args.timeout == 0:
        parser.error("--timeout debe ser > 0")
    if not args.prompt:
        parser.error("--prompt no puede ser vacío")

    qemu_default, console, machine_default, cpu_default = ARCH_DEFAULTS[args.arch]
    root = project_root()

    kernel = args.kernel
    if kernel is None:
        if not args.dry_run:
            parser.error("--kernel es obligatorio (salvo con --dry-run)")
        kernel = str(root / "artifacts" / "vmlinuz")
    initramfs = args.initramfs
    if initramfs is None and args.dry_run:
        initramfs = str(root / "artifacts" / "initramfs.cpio.gz")

    append = args.append if args.append is not None else f"console={console} panic=-1"
    if args.append_extra:
        append = f"{append} {args.append_extra}".strip()

    if args.no_logs:
        log_dir = None
    elif args.log_dir:
        log_dir = Path(args.log_dir)
    else:
        stamp = datetime.now().strftime("%Y%m%d-%H%M%S")
        log_dir = root / "logs" / "boot-measure" / stamp

    cfg = Config(
        qemu=args.qemu or qemu_default,
        kernel=kernel,
        initramfs=initramfs,
        append=append,
        memory=args.memory,
        smp=args.smp,
        machine=args.machine if args.machine is not None else machine_default,
        cpu=args.cpu if args.cpu is not None else cpu_default,
        accel=resolve_accel(args.accel),
        prompt=args.prompt,
        commands=args.command if args.command is not None else list(DEFAULT_COMMANDS),
        runs=args.runs,
        warmup=args.warmup,
        timeout=args.timeout,
        command_timeout=args.command_timeout,
        shutdown_command=args.shutdown_command or None,
        shutdown_timeout=args.shutdown_timeout,
        delay=args.delay,
        extra_qemu_args=list(args.qemu_arg),
        log_dir=log_dir,
        json_path=Path(args.json) if args.json else None,
        hash_artifacts=not args.no_hash,
    )
    return cfg, args.dry_run


# --------------------------------------------------------------------------
# Sesión serie sobre el proceso QEMU
# --------------------------------------------------------------------------

@dataclass
class RunResult:
    index: int
    warmup: bool
    ok: bool = False
    time_to_prompt_s: float | None = None
    time_to_first_byte_s: float | None = None
    guest_uptime_s: float | None = None
    command_results: list[dict] = field(default_factory=list)
    error: str | None = None
    qemu_exit_code: int | None = None
    log_path: str | None = None

    def as_dict(self) -> dict:
        return {
            "index": self.index,
            "warmup": self.warmup,
            "ok": self.ok,
            "time_to_prompt_s": self.time_to_prompt_s,
            "time_to_first_byte_s": self.time_to_first_byte_s,
            "guest_uptime_s": self.guest_uptime_s,
            "commands": self.command_results,
            "error": self.error,
            "qemu_exit_code": self.qemu_exit_code,
            "log_path": self.log_path,
        }


class SerialSession:
    """Lee la serie (stdout de QEMU) y stderr sin bloquear, con timestamps."""

    def __init__(self, proc: subprocess.Popen, t0: float):
        self.proc = proc
        self.t0 = t0
        self.serial = bytearray()   # todo lo recibido por la serie
        self.stderr = bytearray()   # errores del propio QEMU
        self.first_byte_at: float | None = None
        self._fds: dict[int, str] = {}
        for stream, kind in ((proc.stdout, "serial"), (proc.stderr, "stderr")):
            if stream is not None:
                os.set_blocking(stream.fileno(), False)
                self._fds[stream.fileno()] = kind

    def _pump(self, wait_s: float) -> None:
        """Espera hasta wait_s y drena lo disponible de ambos flujos."""
        if not self._fds:
            if wait_s > 0:
                time.sleep(min(wait_s, 0.05))
            return
        ready, _, _ = select.select(list(self._fds), [], [], max(wait_s, 0.0))
        for fd in ready:
            try:
                chunk = os.read(fd, 65536)
            except BlockingIOError:
                continue
            except OSError:
                chunk = b""
            if not chunk:  # EOF: ese flujo se cierra
                del self._fds[fd]
                continue
            if self._fds[fd] == "serial":
                if self.first_byte_at is None:
                    self.first_byte_at = time.monotonic()
                self.serial += chunk
            else:
                self.stderr += chunk

    def wait_for_prompt(self, prompt: bytes, deadline: float,
                        start_offset: int = 0) -> float | None:
        """Devuelve el instante en que el prompt aparece tras start_offset.

        Busca sobre el buffer acumulado, así un prompt partido entre dos
        lecturas también se detecta. None si vence el deadline o QEMU sale.
        """
        while True:
            idx = self.serial.find(prompt, start_offset)
            if idx != -1:
                return time.monotonic()
            now = time.monotonic()
            if now >= deadline:
                return None
            if self.proc.poll() is not None:
                self._pump(0.1)  # drenar lo último antes de rendirse
                if self.serial.find(prompt, start_offset) != -1:
                    return time.monotonic()
                return None
            self._pump(min(0.05, deadline - now))

    def drain_until_exit(self, deadline: float) -> bool:
        while time.monotonic() < deadline:
            if self.proc.poll() is not None:
                self._pump(0.1)
                return True
            self._pump(0.05)
        return self.proc.poll() is not None

    def send_line(self, line: str) -> None:
        assert self.proc.stdin is not None
        self.proc.stdin.write((line + "\n").encode())
        self.proc.stdin.flush()


def stop_process(proc: subprocess.Popen, session: SerialSession | None,
                 grace_s: float) -> int | None:
    """Apagado ordenado ya intentado fuera; aquí SIGTERM -> SIGKILL al grupo."""
    if proc.poll() is None and grace_s > 0 and session is not None:
        session.drain_until_exit(time.monotonic() + grace_s)
    for sig, wait_s in ((signal.SIGTERM, 3.0), (signal.SIGKILL, 3.0)):
        if proc.poll() is not None:
            break
        try:
            os.killpg(proc.pid, sig)  # start_new_session=True => pgid == pid
        except (ProcessLookupError, PermissionError):
            try:
                proc.send_signal(sig)
            except ProcessLookupError:
                break
        try:
            proc.wait(timeout=wait_s)
        except subprocess.TimeoutExpired:
            continue
    try:
        return proc.wait(timeout=3.0)
    except subprocess.TimeoutExpired:
        return proc.poll()


UPTIME_RE = re.compile(r"(\d+\.\d+)\s+(\d+\.\d+)")


def parse_uptime(segment: bytes) -> float | None:
    """Primer par 'up idle' de /proc/uptime dentro del tramo del comando."""
    match = UPTIME_RE.search(segment.decode(errors="replace"))
    return float(match.group(1)) if match else None


def run_once(cfg: Config, index: int, warmup: bool) -> RunResult:
    result = RunResult(index=index, warmup=warmup)
    cmd = cfg.qemu_command()
    prompt = cfg.prompt.encode()

    t0 = time.monotonic()  # <-- t0: inmediatamente antes del spawn
    try:
        proc = subprocess.Popen(
            cmd,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            start_new_session=True,  # grupo propio: limpieza fiable
        )
    except OSError as exc:
        result.error = f"no se pudo lanzar QEMU ({cfg.qemu}): {exc}"
        return result

    session = SerialSession(proc, t0)
    try:
        prompt_at = session.wait_for_prompt(prompt, t0 + cfg.timeout)
        if session.first_byte_at is not None:
            result.time_to_first_byte_s = session.first_byte_at - t0
        if prompt_at is None:
            if proc.poll() is not None:
                result.error = (
                    f"QEMU salió (código {proc.poll()}) antes de ver el "
                    f"prompt {cfg.prompt!r}"
                )
            else:
                result.error = (
                    f"timeout de {cfg.timeout:g}s sin ver el prompt "
                    f"{cfg.prompt!r} en la serie"
                )
            return result

        result.time_to_prompt_s = prompt_at - t0

        # Comandos de comprobación: tras cada uno se espera un prompt NUEVO
        # (búsqueda desde el offset previo al envío, para no contar el
        # prompt que ya estaba en pantalla ni el eco del comando).
        for command in cfg.commands:
            offset = len(session.serial)
            sent_at = time.monotonic()
            entry: dict = {"command": command, "ok": False,
                           "duration_s": None, "output": None}
            try:
                session.send_line(command)
            except (BrokenPipeError, OSError) as exc:
                entry["error"] = f"no se pudo enviar: {exc}"
                result.command_results.append(entry)
                result.error = f"falló el envío de {command!r}: {exc}"
                return result
            seen_at = session.wait_for_prompt(
                prompt, sent_at + cfg.command_timeout, start_offset=offset)
            segment = bytes(session.serial[offset:])
            entry["output"] = segment.decode(errors="replace")
            if seen_at is None:
                entry["error"] = (
                    f"sin prompt nuevo en {cfg.command_timeout:g}s")
                result.command_results.append(entry)
                result.error = f"comando sin respuesta completa: {command!r}"
                return result
            entry["ok"] = True
            entry["duration_s"] = seen_at - sent_at
            result.command_results.append(entry)
            if command.strip() == "cat /proc/uptime":
                result.guest_uptime_s = parse_uptime(segment)

        result.ok = True
        return result
    finally:
        # Limpieza siempre: apagado amable si se pidió, luego SIGTERM/KILL.
        if proc.poll() is None and cfg.shutdown_command and result.ok:
            try:
                session.send_line(cfg.shutdown_command)
            except (BrokenPipeError, OSError):
                pass
            session.drain_until_exit(
                time.monotonic() + cfg.shutdown_timeout)
        result.qemu_exit_code = stop_process(proc, session, grace_s=0.0)
        for stream in (proc.stdin, proc.stdout, proc.stderr):
            try:
                if stream is not None:
                    stream.close()
            except OSError:
                pass
        if cfg.log_dir is not None:
            cfg.log_dir.mkdir(parents=True, exist_ok=True)
            label = f"warmup-{index:02d}" if warmup else f"run-{index:02d}"
            log_path = cfg.log_dir / f"{label}.log"
            header = (
                f"# measure-boot.py {label}\n"
                f"# comando: {shlex.join(cmd)}\n"
                f"# prompt: {cfg.prompt!r}  ok: {result.ok}  "
                f"time_to_prompt_s: {result.time_to_prompt_s}  "
                f"error: {result.error}\n"
                f"# --- serie (stdout de QEMU) ---\n"
            )
            body = header.encode() + bytes(session.serial)
            if session.stderr:
                body += b"\n# --- stderr de QEMU ---\n" + bytes(session.stderr)
            log_path.write_bytes(body)
            result.log_path = str(log_path)


# --------------------------------------------------------------------------
# Resumen
# --------------------------------------------------------------------------

def stats(values: list[float]) -> dict | None:
    if not values:
        return None
    return {
        "n": len(values),
        "median": statistics.median(values),
        "min": min(values),
        "max": max(values),
        "mean": statistics.fmean(values),
        "stdev": statistics.stdev(values) if len(values) > 1 else 0.0,
    }


def sha256_of(path: str) -> str | None:
    try:
        digest = hashlib.sha256()
        with open(path, "rb") as fh:
            for chunk in iter(lambda: fh.read(1024 * 1024), b""):
                digest.update(chunk)
        return digest.hexdigest()
    except OSError:
        return None


def artifact_info(path: str | None, do_hash: bool) -> dict | None:
    if path is None:
        return None
    info: dict = {"path": path, "exists": os.path.isfile(path)}
    if info["exists"]:
        info["size_bytes"] = os.path.getsize(path)
        if do_hash:
            info["sha256"] = sha256_of(path)
    return info


def qemu_version(qemu: str) -> str | None:
    try:
        out = subprocess.run([qemu, "--version"], capture_output=True,
                             text=True, timeout=5)
        lines = (out.stdout or out.stderr).strip().splitlines()
        return lines[0] if lines else None
    except (OSError, subprocess.TimeoutExpired):
        return None


def fmt(value: float | None) -> str:
    return f"{value:.3f}s" if value is not None else "—"


def main(argv: list[str] | None = None) -> int:
    cfg, dry_run = parse_config(argv)
    cmd = cfg.qemu_command()

    if dry_run:
        print("DRY-RUN: no se ejecuta QEMU ni se exige que existan los ficheros.")
        print(f"  qemu:       {cfg.qemu}  (accel={cfg.accel})")
        print(f"  kernel:     {cfg.kernel}  existe={os.path.isfile(cfg.kernel)}")
        print(f"  initramfs:  {cfg.initramfs}  "
              f"existe={os.path.isfile(cfg.initramfs) if cfg.initramfs else '-'}")
        print(f"  append:     {cfg.append}")
        print(f"  memoria:    {cfg.memory}   smp: {cfg.smp}")
        print(f"  prompt:     {cfg.prompt!r}   timeout: {cfg.timeout:g}s")
        print(f"  comandos:   {cfg.commands}")
        print(f"  runs:       {cfg.runs} (+{cfg.warmup} warmup)")
        print(f"  logs:       {cfg.log_dir}")
        print(f"  comando:    {shlex.join(cmd)}")
        return 0

    # Validación previa: fallar claro antes de medir nada.
    if shutil.which(cfg.qemu) is None and not os.path.isfile(cfg.qemu):
        print(f"error: QEMU no encontrado: {cfg.qemu!r}. Instálalo o pasa "
              f"--qemu <ruta>. Para ver el comando sin ejecutarlo: --dry-run",
              file=sys.stderr)
        return 2
    for label, path in (("kernel", cfg.kernel), ("initramfs", cfg.initramfs)):
        if path is not None and not os.path.isfile(path):
            print(f"error: {label} no existe: {path}", file=sys.stderr)
            return 2

    print(f"QEMU: {qemu_version(cfg.qemu) or cfg.qemu}  accel={cfg.accel}  "
          f"mem={cfg.memory} smp={cfg.smp}")
    print(f"comando: {shlex.join(cmd)}")
    print(f"midiendo spawn -> prompt {cfg.prompt!r}: "
          f"{cfg.warmup} warmup + {cfg.runs} runs, timeout {cfg.timeout:g}s")

    results: list[RunResult] = []
    total = cfg.warmup + cfg.runs
    try:
        for i in range(total):
            warmup = i < cfg.warmup
            index = i + 1 if warmup else i - cfg.warmup + 1
            label = f"warmup {index}/{cfg.warmup}" if warmup \
                else f"run {index}/{cfg.runs}"
            result = run_once(cfg, index, warmup)
            results.append(result)
            if result.ok:
                print(f"[{label}] prompt en {fmt(result.time_to_prompt_s)}"
                      f"  (primer byte {fmt(result.time_to_first_byte_s)},"
                      f" uptime guest {fmt(result.guest_uptime_s)})")
            else:
                print(f"[{label}] FALLO: {result.error}")
                if result.log_path:
                    print(f"           log: {result.log_path}")
            if cfg.delay > 0 and i < total - 1:
                time.sleep(cfg.delay)
    except KeyboardInterrupt:
        print("\ninterrumpido; QEMU del run en curso ya fue limpiado.",
              file=sys.stderr)

    measured = [r for r in results if not r.warmup]
    ok_runs = [r for r in measured if r.ok and r.time_to_prompt_s is not None]
    prompt_stats = stats([r.time_to_prompt_s for r in ok_runs])  # type: ignore[arg-type]
    uptime_stats = stats([r.guest_uptime_s for r in ok_runs
                          if r.guest_uptime_s is not None])

    print()
    if prompt_stats:
        print(f"spawn -> prompt {cfg.prompt!r}  "
              f"(n={prompt_stats['n']}/{cfg.runs} ok)")
        print(f"  mediana: {prompt_stats['median']:.3f}s   "
              f"min: {prompt_stats['min']:.3f}s   "
              f"max: {prompt_stats['max']:.3f}s   "
              f"media: {prompt_stats['mean']:.3f}s   "
              f"desv: {prompt_stats['stdev']:.3f}s")
    else:
        print("sin runs correctos: no hay mediana que reportar.")
    if uptime_stats:
        print(f"  uptime guest (/proc/uptime, origen = arranque del kernel): "
              f"mediana {uptime_stats['median']:.3f}s "
              f"(min {uptime_stats['min']:.3f}s, max {uptime_stats['max']:.3f}s)")

    summary = {
        "tool": "scripts/measure-boot.py",
        "generated_at": datetime.now(timezone.utc).isoformat(),
        "definition": (
            "time_to_prompt_s = wall-clock (time.monotonic del host) desde "
            "inmediatamente antes de Popen(QEMU) hasta leer por primera vez "
            f"el prompt {cfg.prompt!r} en la serie (stdout de QEMU)."
        ),
        "host": {"platform": platform.platform(),
                 "machine": platform.machine(),
                 "python": platform.python_version()},
        "config": {
            "qemu": cfg.qemu,
            "qemu_version": qemu_version(cfg.qemu),
            "qemu_command": cmd,
            "accel": cfg.accel,
            "kernel": artifact_info(cfg.kernel, cfg.hash_artifacts),
            "initramfs": artifact_info(cfg.initramfs, cfg.hash_artifacts),
            "append": cfg.append,
            "memory": cfg.memory,
            "smp": cfg.smp,
            "prompt": cfg.prompt,
            "commands": cfg.commands,
            "runs": cfg.runs,
            "warmup": cfg.warmup,
            "timeout_s": cfg.timeout,
            "command_timeout_s": cfg.command_timeout,
        },
        "runs": [r.as_dict() for r in results],
        "stats": {"time_to_prompt_s": prompt_stats,
                  "guest_uptime_s": uptime_stats},
    }
    outputs = []
    if cfg.log_dir is not None:
        cfg.log_dir.mkdir(parents=True, exist_ok=True)
        outputs.append(cfg.log_dir / "summary.json")
    if cfg.json_path is not None:
        outputs.append(cfg.json_path)
    for path in outputs:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(summary, indent=2, ensure_ascii=False) + "\n")
        print(f"resumen JSON: {path}")
    if cfg.log_dir is not None:
        print(f"logs serie:   {cfg.log_dir}/run-*.log")

    return 0 if len(ok_runs) == cfg.runs else 1


if __name__ == "__main__":
    sys.exit(main())
