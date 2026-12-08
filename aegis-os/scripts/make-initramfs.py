#!/usr/bin/env python3
"""Empaqueta un rootfs como initramfs cpio "newc" (070701), sin cpio/bsdtar.

Herramienta de HOST (build), nunca corre en el arranque: AEGIS-OS arranca
solo con su /init en Rust estatico (musl). Solo stdlib de Python 3.

Uso:
    make-initramfs.py ROOTFS -o initramfs.cpio[.gz|.xz|.zst]
                      [--compress none|gzip|xz|zstd] [--level N]
                      [--no-ensure-dev] [--no-check-init] [--mtime N]
    make-initramfs.py --verify initramfs.cpio[.gz|.xz]   # lista entradas

Propiedades:
  * Determinista: entradas ordenadas, uid/gid 0:0, mtime fijo (0 por
    defecto o $SOURCE_DATE_EPOCH), inodos secuenciales, gzip con mtime 0.
    Mismo rootfs -> mismo sha256.
  * Inyecta nodos /dev/console (c 5:1), /dev/null (1:3), /dev/zero (1:5)
    y /dev/tty (5:0) si faltan: crearlos en el rootfs exige root en el
    host, y el kernel necesita /dev/console ANTES de ejecutar /init.
  * Soporta directorios, ficheros, symlinks, char/block devices, fifos
    y hardlinks (datos solo en la ultima entrada, como hace cpio).
  * Avisa si /init falta, no es ejecutable, no es ELF o es dinamico
    (PT_INTERP): en el initramfs no hay loader, debe ser estatico.
  * xz se emite con check CRC32: es el unico (junto a "none") que el
    descompresor XZ del kernel acepta; CRC64/SHA256 no arrancan.
  * zstd requiere el binario `zstd` en el host (no esta en la stdlib
    de Python < 3.14); si falta, error claro en vez de salida invalida.
"""

import argparse
import gzip
import hashlib
import io
import lzma
import os
import shutil
import stat
import struct
import subprocess
import sys
from dataclasses import dataclass, field

MAGIC = b"070701"
TRAILER = "TRAILER!!!"

# nodos que el kernel / PID 1 necesitan antes de montar devtmpfs
ESSENTIAL_DEVICES = {
    "dev/console": (stat.S_IFCHR | 0o600, 5, 1),
    "dev/null": (stat.S_IFCHR | 0o666, 1, 3),
    "dev/zero": (stat.S_IFCHR | 0o666, 1, 5),
    "dev/tty": (stat.S_IFCHR | 0o666, 5, 0),
}


@dataclass
class Entry:
    name: str                       # ruta sin "/" inicial; "." = raiz
    mode: int                       # tipo + permisos
    nlink: int = 1
    data: bytes = b""
    rdev_major: int = 0
    rdev_minor: int = 0
    ino: int = 0
    hardlink_key: tuple = field(default=None, compare=False)


def warn(msg):
    print(f"warning: {msg}", file=sys.stderr)


# ---------------------------------------------------------------- rootfs

def collect(rootfs, ensure_dev):
    """Recorre rootfs y devuelve la lista de Entry ordenada (padres antes)."""
    entries = {}
    hardlink_counts = {}

    def add(entry):
        entries[entry.name] = entry

    root_st = os.lstat(rootfs)
    add(Entry(".", stat.S_IFDIR | 0o755, nlink=2))

    for dirpath, dirnames, filenames in os.walk(rootfs):
        dirnames.sort()
        for name in sorted(dirnames + filenames):
            full = os.path.join(dirpath, name)
            rel = os.path.relpath(full, rootfs).replace(os.sep, "/")
            st = os.lstat(full)
            mode = st.st_mode
            if stat.S_ISLNK(mode):
                add(Entry(rel, mode, data=os.readlink(full).encode()))
            elif stat.S_ISDIR(mode):
                add(Entry(rel, mode, nlink=2))
            elif stat.S_ISREG(mode):
                with open(full, "rb") as fh:
                    data = fh.read()
                e = Entry(rel, mode, nlink=st.st_nlink, data=data)
                if st.st_nlink > 1:
                    e.hardlink_key = (st.st_dev, st.st_ino)
                    hardlink_counts[e.hardlink_key] = \
                        hardlink_counts.get(e.hardlink_key, 0) + 1
                add(e)
            elif stat.S_ISCHR(mode) or stat.S_ISBLK(mode):
                add(Entry(rel, mode,
                          rdev_major=os.major(st.st_rdev),
                          rdev_minor=os.minor(st.st_rdev)))
            elif stat.S_ISFIFO(mode):
                add(Entry(rel, mode))
            else:
                warn(f"omitido (tipo no soportado, p.ej. socket): {rel}")

    if ensure_dev:
        if "dev" not in entries:
            add(Entry("dev", stat.S_IFDIR | 0o755, nlink=2))
        for name, (mode, major, minor) in ESSENTIAL_DEVICES.items():
            if name not in entries:
                add(Entry(name, mode, rdev_major=major, rdev_minor=minor))

    ordered = [entries[k] for k in
               sorted(entries, key=lambda p: (p.count("/"), p))]

    # Hardlinks: mismo inodo en todas las entradas, datos solo en la ultima
    # (convencion cpio que el unpacker del kernel entiende).
    seen, ino_by_key, next_ino = {}, {}, 1
    for e in ordered:
        if e.hardlink_key and hardlink_counts[e.hardlink_key] > 1:
            if e.hardlink_key not in ino_by_key:
                ino_by_key[e.hardlink_key] = next_ino
                next_ino += 1
            e.ino = ino_by_key[e.hardlink_key]
            seen[e.hardlink_key] = seen.get(e.hardlink_key, 0) + 1
            if seen[e.hardlink_key] < hardlink_counts[e.hardlink_key]:
                e.data = b""        # los datos van en la ultima
        else:
            e.nlink = 2 if stat.S_ISDIR(e.mode) else 1
            e.ino = next_ino
            next_ino += 1
    return ordered


def check_init(entries):
    """Validaciones de arranque: /init presente, ejecutable y estatico."""
    init = next((e for e in entries if e.name == "init"), None)
    if init is None:
        warn("no hay /init: el kernel hara panic (o caera a /sbin/init)")
        return
    if not stat.S_ISREG(init.mode):
        warn("/init no es un fichero regular")
        return
    if not init.mode & 0o111:
        warn("/init no es ejecutable (chmod 0755)")
    data = init.data
    if data.startswith(b"#!"):
        warn("/init es un script: necesita interprete en el initramfs; "
             "en AEGIS-OS debe ser el binario Rust estatico")
        return
    if len(data) < 64 or data[:4] != b"\x7fELF":
        warn("/init no parece un ELF")
        return
    # PT_INTERP (tipo 3) en los program headers => binario dinamico.
    is64 = data[4] == 2
    little = data[5] == 1
    en = "<" if little else ">"
    if is64:
        phoff = struct.unpack_from(en + "Q", data, 32)[0]
        phentsize, phnum = struct.unpack_from(en + "HH", data, 54)
    else:
        phoff = struct.unpack_from(en + "I", data, 28)[0]
        phentsize, phnum = struct.unpack_from(en + "HH", data, 42)
    for i in range(phnum):
        off = phoff + i * phentsize
        if off + 4 <= len(data):
            p_type = struct.unpack_from(en + "I", data, off)[0]
            if p_type == 3:
                warn("/init es DINAMICO (PT_INTERP): sin loader en el "
                     "initramfs no arrancara; compila estatico musl "
                     "(target x86_64-unknown-linux-musl)")
                return


# ------------------------------------------------------------------- newc

def _pad4(buf, n):
    buf += b"\0" * (-n % 4)


def write_newc(entries, mtime):
    """Serializa en formato newc: header ASCII de 110 bytes por entrada."""
    out = bytearray()
    for e in entries:
        name = e.name.encode() + b"\0"
        fields = [e.ino, e.mode, 0, 0, e.nlink, mtime, len(e.data),
                  0, 0, e.rdev_major, e.rdev_minor, len(name), 0]
        out += MAGIC + b"".join(b"%08x" % f for f in fields)
        out += name
        _pad4(out, 110 + len(name))
        out += e.data
        _pad4(out, len(e.data))
    # trailer + relleno a bloque de 512 (lo que espera el kernel/cpio)
    name = TRAILER.encode() + b"\0"
    fields = [0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, len(name), 0]
    out += MAGIC + b"".join(b"%08x" % f for f in fields) + name
    _pad4(out, 110 + len(name))
    out += b"\0" * (-len(out) % 512)
    return bytes(out)


def parse_newc(blob):
    """Parser minimo para --verify (y para probar sin cpio instalado)."""
    entries, off = [], 0
    while True:
        if blob[off:off + 6] != MAGIC:
            raise ValueError(f"magic invalido en offset {off}: "
                             f"{blob[off:off + 6]!r} (esperado 070701)")
        f = [int(blob[off + 6 + 8 * i: off + 14 + 8 * i], 16)
             for i in range(13)]
        (ino, mode, uid, gid, nlink, mtime, size,
         _maj, _min, rmaj, rmin, namesize, _chk) = f
        name = blob[off + 110: off + 110 + namesize - 1].decode()
        data_off = off + 110 + namesize
        data_off += -data_off % 4
        data = blob[data_off: data_off + size]
        if name == TRAILER:
            return entries
        entries.append(Entry(name, mode, nlink=nlink, data=data,
                             rdev_major=rmaj, rdev_minor=rmin, ino=ino))
        off = data_off + size + (-size % 4)


def compress(blob, kind, level):
    if kind == "none":
        return blob
    if kind == "gzip":
        buf = io.BytesIO()
        with gzip.GzipFile(filename="", mode="wb", fileobj=buf,
                           compresslevel=level, mtime=0) as gz:
            gz.write(blob)
        return buf.getvalue()
    if kind == "xz":
        # CHECK_CRC32 obligatorio para el descompresor XZ del kernel.
        return lzma.compress(blob, format=lzma.FORMAT_XZ,
                             check=lzma.CHECK_CRC32, preset=level)
    if kind == "zstd":
        exe = shutil.which("zstd")
        if not exe:
            sys.exit("error: --compress zstd necesita el binario `zstd` "
                     "en el host (no instalado); usa gzip o xz")
        proc = subprocess.run([exe, "-q", "-c", f"-{level}"],
                              input=blob, capture_output=True)
        if proc.returncode != 0:
            sys.exit(f"error: zstd fallo: {proc.stderr.decode(errors='replace')}")
        return proc.stdout
    raise AssertionError(kind)


def decompress(blob):
    if blob[:2] == b"\x1f\x8b":
        return gzip.decompress(blob)
    if blob[:6] == b"\xfd7zXZ\0":
        return lzma.decompress(blob)
    return blob


def describe(e):
    kind = {stat.S_IFDIR: "d", stat.S_IFREG: "-", stat.S_IFLNK: "l",
            stat.S_IFCHR: "c", stat.S_IFBLK: "b", stat.S_IFIFO: "p"
            }.get(stat.S_IFMT(e.mode), "?")
    extra = ""
    if kind in "cb":
        extra = f"  {e.rdev_major}:{e.rdev_minor}"
    elif kind == "l":
        extra = f" -> {e.data.decode(errors='replace')}"
    return (f"{kind}{stat.filemode(e.mode)[1:]} {len(e.data):>9}  "
            f"{e.name}{extra}")


# -------------------------------------------------------------------- main

def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("rootfs", nargs="?", help="directorio raiz a empaquetar")
    ap.add_argument("-o", "--output", help="fichero de salida")
    ap.add_argument("--compress", choices=["none", "gzip", "xz", "zstd"],
                    default=None,
                    help="por defecto: segun extension de -o, si no gzip")
    ap.add_argument("--level", type=int, default=None,
                    help="nivel (gzip 6, xz 6, zstd 3 por defecto)")
    ap.add_argument("--mtime", type=int,
                    default=int(os.environ.get("SOURCE_DATE_EPOCH", "0")),
                    help="mtime de todas las entradas (def. 0 / SOURCE_DATE_EPOCH)")
    ap.add_argument("--no-ensure-dev", action="store_true",
                    help="no inyectar /dev/console, null, zero, tty")
    ap.add_argument("--no-check-init", action="store_true",
                    help="no validar /init")
    ap.add_argument("--verify", metavar="FILE",
                    help="lista las entradas de un initramfs y sale")
    args = ap.parse_args(argv)

    if args.verify:
        with open(args.verify, "rb") as fh:
            blob = decompress(fh.read())
        entries = parse_newc(blob)
        for e in entries:
            print(describe(e))
        print(f"{len(entries)} entradas, {len(blob)} bytes sin comprimir")
        return 0

    if not args.rootfs or not args.output:
        ap.error("se requieren ROOTFS y -o SALIDA (o --verify FILE)")
    if not os.path.isdir(args.rootfs):
        sys.exit(f"error: {args.rootfs} no es un directorio")

    kind = args.compress
    if kind is None:
        kind = {"gz": "gzip", "xz": "xz", "zst": "zstd"}.get(
            args.output.rsplit(".", 1)[-1], "gzip")
    level = args.level if args.level is not None else \
        {"gzip": 6, "xz": 6, "zstd": 3, "none": 0}[kind]

    entries = collect(args.rootfs, ensure_dev=not args.no_ensure_dev)
    for e in entries:
        if e.mode & (stat.S_ISUID | stat.S_ISGID):
            warn(f"{e.name}: setuid/setgid en el initramfs "
                 f"({oct(stat.S_IMODE(e.mode))}); revisa si es intencionado")
        elif e.mode & stat.S_IWOTH and e.name not in ("tmp",) \
                and not stat.S_ISLNK(e.mode) \
                and stat.S_IFMT(e.mode) not in (stat.S_IFCHR, stat.S_IFBLK):
            warn(f"{e.name}: world-writable ({oct(stat.S_IMODE(e.mode))})")
    if not args.no_check_init:
        check_init(entries)
    blob = write_newc(entries, args.mtime)
    packed = compress(blob, kind, level)
    with open(args.output, "wb") as fh:
        fh.write(packed)
    print(f"{args.output}: {len(entries)} entradas, "
          f"{len(blob)} -> {len(packed)} bytes ({kind}), "
          f"sha256={hashlib.sha256(packed).hexdigest()}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
