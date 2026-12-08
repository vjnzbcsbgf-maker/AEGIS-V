#!/bin/sh
# AEGIS-OS - build reproducible (borrador)
# Alpine oficial (kernel + minirootfs/BusyBox) + init/shell/utils en Rust musl.
# Uso: scripts/build.sh [--check|--help]
# Detalle y decisiones: docs/research/16-build.md
set -eu
umask 022
export LC_ALL=C TZ=UTC
# rustup suele vivir fuera del PATH en shells no interactivos
[ -d "$HOME/.cargo/bin" ] && PATH="$HOME/.cargo/bin:$PATH"

# ---------------------------------------------------------------------------
# Versiones y opciones (todo lo fijado vive aqui; se puede sobreescribir por
# entorno, p. ej. KERNEL_SOURCE=netboot scripts/build.sh)
# ---------------------------------------------------------------------------
AEGIS_VERSION="${AEGIS_VERSION:-0.1.0}"
ALPINE_VERSION="${ALPINE_VERSION:-3.24.4}"        # ultima estable verificada 2026-12-07
ALPINE_BRANCH="${ALPINE_BRANCH:-v3.24}"           # debe coincidir con ALPINE_VERSION
ALPINE_MIRROR="${ALPINE_MIRROR:-https://dl-cdn.alpinelinux.org/alpine}"
ARCH="${ARCH:-x86_64}"
KERNEL_FLAVOR="${KERNEL_FLAVOR:-virt}"            # virt (VM/QEMU) | lts (hardware)
KERNEL_SOURCE="${KERNEL_SOURCE:-iso}"             # iso (70 MB) | netboot (393 MB, solo tar)
RUST_TARGET="${RUST_TARGET:-x86_64-unknown-linux-musl}"
SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-1793836800}" # 2026-11-05, release Alpine 3.24.4

# SHA256 fijados (pin) de dl-cdn.alpinelinux.org, obtenidos de los .sha256
# oficiales el 2026-12-07. Si cambias ALPINE_VERSION, cambia tambien estos
# tres valores: el script cruza el pin contra el .sha256 oficial al descargar
# y aborta si no coinciden.
ALPINE_MINIROOTFS_SHA256="${ALPINE_MINIROOTFS_SHA256:-cdaa38cb8de3537967ee5b6c9b6cd00cc962da2b018e6eea48696bb274923012}"
ALPINE_ISO_SHA256="${ALPINE_ISO_SHA256:-157d353f8e54252cad2d9812a0d56bb7fa2231fc154a110e1d180d7480ef8b4f}" # alpine-virt
ALPINE_NETBOOT_SHA256="${ALPINE_NETBOOT_SHA256:-1502e776d9ce8cebd5e71f50b9b50b2779757409d4ee471011a56ec8c34951a8}"

SKIP_RUST="${SKIP_RUST:-0}"                       # 1 = no compilar crates (solo base+BusyBox)
ALLOW_BUSYBOX_INIT="${ALLOW_BUSYBOX_INIT:-1}"     # 1 = /init -> BusyBox si falta el init Rust
INCLUDE_MODLOOP="${INCLUDE_MODLOOP:-0}"           # 1 = mete modloop-*.squashfs en el rootfs
MAKE_ISO="${MAKE_ISO:-1}"                         # 1 = ISO si hay grub-mkrescue/xorriso
MAKE_ROOTFS_TAR="${MAKE_ROOTFS_TAR:-1}"
STRIP_BINARIES="${STRIP_BINARIES:-1}"

# Rutas (derivadas de la ubicacion del script, no del cwd)
SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
PROJECT_ROOT=$(CDPATH= cd -- "$SCRIPT_DIR/.." && pwd)
STAGING="$PROJECT_ROOT/staging"
DOWNLOADS="$STAGING/downloads"
EXTRACT_DIR="$STAGING/extract"
ROOTFS_DIR="$STAGING/rootfs"
ISO_DIR="$STAGING/iso"
ARTIFACTS="$PROJECT_ROOT/artifacts"
OVERLAY_DIR="$PROJECT_ROOT/rootfs-overlay"
CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PROJECT_ROOT/target}"
export CARGO_TARGET_DIR SOURCE_DATE_EPOCH
export CARGO_INCREMENTAL=0
# Rutas de build fuera de los binarios (reproducibilidad entre maquinas)
RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$PROJECT_ROOT=/build/aegis-os"
export RUSTFLAGS

ALPINE_BASE_URL="$ALPINE_MIRROR/$ALPINE_BRANCH/releases/$ARCH"
MINIROOTFS_FILE="alpine-minirootfs-$ALPINE_VERSION-$ARCH.tar.gz"
ISO_FILE="alpine-$KERNEL_FLAVOR-$ALPINE_VERSION-$ARCH.iso"
NETBOOT_FILE="alpine-netboot-$ALPINE_VERSION-$ARCH.tar.gz"
KERNEL_NAME="vmlinuz-$KERNEL_FLAVOR"
MODLOOP_NAME="modloop-$KERNEL_FLAVOR"

log()  { printf '[build] %s\n' "$*"; }
warn() { printf '[build] AVISO: %s\n' "$*" >&2; }
die()  { printf '[build] ERROR: %s\n' "$*" >&2; exit 1; }
have() { command -v "$1" >/dev/null 2>&1; }

# Borrado seguro: solo dentro de staging/ del proyecto.
safe_rm_rf() {
    case "$1" in
        "$STAGING"/*) rm -rf -- "$1" ;;
        *) die "safe_rm_rf: ruta fuera de staging, rechazada: $1" ;;
    esac
}

sha256_of() { sha256sum "$1" | awk '{print $1}'; }

# ---------------------------------------------------------------------------
# Descarga con checksum: reutiliza cache si el pin coincide (idempotente y
# funciona offline en la segunda corrida); si descarga, verifica pin y cruza
# contra el .sha256 oficial publicado junto al archivo.
# ---------------------------------------------------------------------------
fetch() { # fetch <archivo> <sha256-fijado>
    _file="$1"; _pin="$2"; _dest="$DOWNLOADS/$_file"; _url="$ALPINE_BASE_URL/$_file"
    if [ -f "$_dest" ] && [ "$(sha256_of "$_dest")" = "$_pin" ]; then
        log "cache OK: $_file"
        return 0
    fi
    log "descargando $_url"
    if have curl; then
        curl -fL --retry 3 -o "$_dest.part" "$_url"
        _upstream=$(curl -fsSL "$_url.sha256" | awk '{print $1}')
    elif have wget; then
        wget -O "$_dest.part" "$_url"
        _upstream=$(wget -qO- "$_url.sha256" | awk '{print $1}')
    else
        die "se necesita curl o wget para descargar Alpine"
    fi
    [ "$_upstream" = "$_pin" ] || die "pin != .sha256 oficial para $_file (pin=$_pin oficial=$_upstream). Actualiza las variables de version juntas."
    [ "$(sha256_of "$_dest.part")" = "$_pin" ] || die "SHA256 no coincide tras descargar $_file"
    mv "$_dest.part" "$_dest"
    log "verificado: $_file"
}

# ---------------------------------------------------------------------------
# Extraccion del kernel (y modloop/isolinux si hacen falta)
# ---------------------------------------------------------------------------
extract_from_iso() { # extract_from_iso <iso> <ruta-en-iso> <destino>
    if have xorriso; then
        xorriso -osirrox on -indev "$1" -extract "$2" "$3" >/dev/null 2>&1
    elif have bsdtar; then
        bsdtar -xOf "$1" "$2" > "$3"
    elif have 7z; then
        7z e -so "$1" "$2" > "$3" 2>/dev/null
    elif have 7zz; then
        7zz e -so "$1" "$2" > "$3" 2>/dev/null
    else
        die "sin herramienta para extraer la ISO (xorriso/bsdtar/7z). Alternativa sin instalar nada: KERNEL_SOURCE=netboot"
    fi
    [ -s "$3" ] || die "extraccion vacia: $2 desde $1"
}

extract_kernel() {
    mkdir -p "$EXTRACT_DIR"
    case "$KERNEL_SOURCE" in
        iso)
            fetch "$ISO_FILE" "$ALPINE_ISO_SHA256"
            extract_from_iso "$DOWNLOADS/$ISO_FILE" "boot/$KERNEL_NAME" "$EXTRACT_DIR/$KERNEL_NAME"
            if [ "$INCLUDE_MODLOOP" = 1 ]; then
                extract_from_iso "$DOWNLOADS/$ISO_FILE" "boot/$MODLOOP_NAME" "$EXTRACT_DIR/$MODLOOP_NAME"
            fi
            # isolinux para la ISO de salida via xorriso (opcional: subshell
            # para que un fallo aqui no aborte el build)
            ( extract_from_iso "$DOWNLOADS/$ISO_FILE" "boot/syslinux/isolinux.bin" "$EXTRACT_DIR/isolinux.bin" ) 2>/dev/null \
                || warn "sin isolinux.bin en la ISO de Alpine; la ISO de salida requerira grub-mkrescue"
            ;;
        netboot)
            fetch "$NETBOOT_FILE" "$ALPINE_NETBOOT_SHA256"
            # El tarball trae boot/vmlinuz-{virt,lts} y boot/modloop-*.
            tar -xzf "$DOWNLOADS/$NETBOOT_FILE" -C "$EXTRACT_DIR" "boot/$KERNEL_NAME" \
                || die "no se pudo extraer boot/$KERNEL_NAME del netboot"
            mv "$EXTRACT_DIR/boot/$KERNEL_NAME" "$EXTRACT_DIR/$KERNEL_NAME"
            if [ "$INCLUDE_MODLOOP" = 1 ]; then
                tar -xzf "$DOWNLOADS/$NETBOOT_FILE" -C "$EXTRACT_DIR" "boot/$MODLOOP_NAME"
                mv "$EXTRACT_DIR/boot/$MODLOOP_NAME" "$EXTRACT_DIR/$MODLOOP_NAME"
            fi
            rmdir "$EXTRACT_DIR/boot" 2>/dev/null || true
            ;;
        *) die "KERNEL_SOURCE invalido: $KERNEL_SOURCE (iso|netboot)" ;;
    esac
    log "kernel: $KERNEL_NAME ($(wc -c < "$EXTRACT_DIR/$KERNEL_NAME") bytes)"
}

# ---------------------------------------------------------------------------
# Crates Rust musl: workspace en la raiz o crates/*/Cargo.toml sueltos.
# Binarios esperados en target/$RUST_TARGET/release/: aegis-init (o init),
# aegis-shell y utils; se instalan todos los ejecutables que aparezcan.
# ---------------------------------------------------------------------------
# Donde viven los crates: crates/ en la raiz; staging/crates/ como respaldo
# mientras el proyecto se ensambla.
crates_dir() {
    if ls "$PROJECT_ROOT"/crates/*/Cargo.toml >/dev/null 2>&1; then echo "$PROJECT_ROOT/crates"
    elif ls "$STAGING"/crates/*/Cargo.toml >/dev/null 2>&1; then echo "$STAGING/crates"
    else echo ""; fi
}

build_rust() {
    [ "$SKIP_RUST" = 1 ] && { warn "SKIP_RUST=1: sin binarios Rust, solo BusyBox"; return 0; }
    have cargo || die "cargo no encontrado (instala Rust o usa SKIP_RUST=1 para probar solo la base)"
    if have rustup && ! rustup target list --installed | grep -qx "$RUST_TARGET"; then
        die "target $RUST_TARGET no instalado: rustup target add $RUST_TARGET"
    fi
    _locked=""
    [ -f "$PROJECT_ROOT/Cargo.lock" ] && _locked="--locked" \
        || warn "sin Cargo.lock: build no totalmente reproducible; genera y versiona el lockfile"
    if [ -f "$PROJECT_ROOT/Cargo.toml" ]; then
        if grep -q '^\[workspace\]' "$PROJECT_ROOT/Cargo.toml"; then
            (cd "$PROJECT_ROOT" && cargo build --release --workspace $_locked --target "$RUST_TARGET")
        else
            (cd "$PROJECT_ROOT" && cargo build --release $_locked --target "$RUST_TARGET")
        fi
    elif [ -n "$(crates_dir)" ]; then
        for _m in "$(crates_dir)"/*/Cargo.toml; do
            log "crate: $_m"
            cargo build --release $_locked --target "$RUST_TARGET" --manifest-path "$_m"
        done
    else
        warn "sin Cargo.toml (raiz) ni crates/*/Cargo.toml todavia: se sigue solo con BusyBox"
    fi
}

install_rust_binaries() {
    _rel="$CARGO_TARGET_DIR/$RUST_TARGET/release"
    _found_init=0
    if [ -d "$_rel" ]; then
        for _bin in "$_rel"/*; do
            [ -f "$_bin" ] && [ -x "$_bin" ] || continue
            _name=$(basename "$_bin")
            case "$_name" in *.d|*.rlib|*.so|*.a) continue ;; esac
            case "$_name" in
                aegis-init|init)
                    cp "$_bin" "$ROOTFS_DIR/init"; chmod 755 "$ROOTFS_DIR/init"
                    ln -sf ../init "$ROOTFS_DIR/bin/aegis-init"; _found_init=1 ;;
                *)
                    cp "$_bin" "$ROOTFS_DIR/bin/$_name"; chmod 755 "$ROOTFS_DIR/bin/$_name" ;;
            esac
            log "instalado: $_name"
        done
    fi
    if [ "$STRIP_BINARIES" = 1 ] && have strip; then
        for _f in "$ROOTFS_DIR/init" "$ROOTFS_DIR"/bin/aegis-*; do
            [ -f "$_f" ] && [ ! -L "$_f" ] && strip "$_f" 2>/dev/null || true
        done
    fi
    if [ "$_found_init" = 0 ]; then
        if [ "$ALLOW_BUSYBOX_INIT" = 1 ]; then
            warn "sin init Rust: /init -> BusyBox (respaldo). El shell/utilidades Rust, si existen, quedan en /bin."
            ln -sf bin/busybox "$ROOTFS_DIR/init"
            if [ ! -f "$ROOTFS_DIR/etc/inittab" ]; then
                mkdir -p "$ROOTFS_DIR/etc"
                cat > "$ROOTFS_DIR/etc/inittab" <<'EOF'
::sysinit:/bin/mount -t proc proc /proc
::sysinit:/bin/mount -t sysfs sysfs /sys
::sysinit:/bin/mount -t devtmpfs devtmpfs /dev
::respawn:/bin/sh
::ctrlaltdel:/sbin/reboot
EOF
            fi
        else
            die "no se encontro binario aegis-init/init y ALLOW_BUSYBOX_INIT=0"
        fi
    fi
}

# ---------------------------------------------------------------------------
# Rootfs: minirootfs oficial (BusyBox + musl + apk) reconstruido desde cero
# en cada corrida -> idempotente, sin residuos de builds anteriores.
# Orden: base -> identidad generada -> rootfs-overlay/ -> binarios Rust.
# ---------------------------------------------------------------------------
assemble_rootfs() {
    fetch "$MINIROOTFS_FILE" "$ALPINE_MINIROOTFS_SHA256"
    safe_rm_rf "$ROOTFS_DIR"; mkdir -p "$ROOTFS_DIR"
    tar -xzf "$DOWNLOADS/$MINIROOTFS_FILE" -C "$ROOTFS_DIR"
    mkdir -p "$ROOTFS_DIR/dev" "$ROOTFS_DIR/proc" "$ROOTFS_DIR/sys" \
             "$ROOTFS_DIR/run" "$ROOTFS_DIR/tmp" "$ROOTFS_DIR/bin" "$ROOTFS_DIR/etc"
    chmod 1777 "$ROOTFS_DIR/tmp"
    cat > "$ROOTFS_DIR/etc/os-release" <<EOF
NAME="AEGIS-OS"
ID=aegis-os
VERSION="$AEGIS_VERSION"
PRETTY_NAME="AEGIS-OS $AEGIS_VERSION (Alpine $ALPINE_VERSION, kernel $KERNEL_FLAVOR)"
EOF
    printf 'aegis\n' > "$ROOTFS_DIR/etc/hostname"
    if [ -d "$OVERLAY_DIR" ]; then
        log "aplicando overlay: rootfs-overlay/"
        cp -a "$OVERLAY_DIR/." "$ROOTFS_DIR/"
    fi
    [ -x "$ROOTFS_DIR/bin/busybox" ] || die "minirootfs sin /bin/busybox: rootfs invalido"
    install_rust_binaries
    if [ "$INCLUDE_MODLOOP" = 1 ]; then
        mkdir -p "$ROOTFS_DIR/lib/modules"
        cp "$EXTRACT_DIR/$MODLOOP_NAME" "$ROOTFS_DIR/lib/modules/modloop.squashfs"
        log "modloop incluido en /lib/modules/modloop.squashfs (el init debe montarlo)"
    fi
    # Tiempos normalizados para tar/cpio reproducibles
    find "$ROOTFS_DIR" -exec touch -h -d "@$SOURCE_DATE_EPOCH" {} + 2>/dev/null || true
}

# ---------------------------------------------------------------------------
# Initramfs newc reproducible con python3 stdlib (sin depender de cpio ni de
# root): entradas ordenadas, uid/gid 0, mtime=SOURCE_DATE_EPOCH, inodos
# secuenciales y nodos /dev esenciales codificados sin mknod.
# ---------------------------------------------------------------------------
pack_initramfs() { # pack_initramfs <rootfs> <salida.cpio.gz>
    have python3 || die "se necesita python3 para empaquetar el initramfs"
    ROOTFS_DIR="$1" OUT_FILE="$2" python3 - <<'PYEOF'
import gzip, os, stat, sys

root, out = os.environ["ROOTFS_DIR"], os.environ["OUT_FILE"]
epoch = int(os.environ.get("SOURCE_DATE_EPOCH", "0"))
# nodos que el kernel/init necesita antes de montar devtmpfs: (modo, major, minor)
dev_nodes = {
    "dev/console": (0o600, 5, 1), "dev/null": (0o666, 1, 3),
    "dev/zero": (0o666, 1, 5),    "dev/tty": (0o666, 5, 0),
    "dev/random": (0o666, 1, 8),  "dev/urandom": (0o666, 1, 9),
}
entries = []  # (ruta_relativa, modo_completo, datos|None, rdev_major, rdev_minor)
for dirpath, dirnames, filenames in os.walk(root):
    dirnames.sort()
    for name in sorted(dirnames + filenames):
        path = os.path.join(dirpath, name)
        rel = os.path.relpath(path, root)
        st = os.lstat(path)
        if stat.S_ISLNK(st.st_mode):
            entries.append((rel, stat.S_IFLNK | 0o777, os.readlink(path).encode(), 0, 0))
        elif stat.S_ISDIR(st.st_mode):
            entries.append((rel, stat.S_IFDIR | stat.S_IMODE(st.st_mode), None, 0, 0))
        elif stat.S_ISREG(st.st_mode):
            with open(path, "rb") as fh:
                entries.append((rel, stat.S_IFREG | stat.S_IMODE(st.st_mode), fh.read(), 0, 0))
        # sockets/fifos/dispositivos del host: se omiten (dev_nodes cubre /dev)
seen = {e[0] for e in entries}
for rel, (mode, major, minor) in sorted(dev_nodes.items()):
    if rel not in seen:
        entries.append((rel, stat.S_IFCHR | mode, None, major, minor))
entries.sort(key=lambda e: e[0])

def pad4(n):
    return b"\0" * ((4 - n % 4) % 4)

with open(out, "wb") as raw:
    with gzip.GzipFile(filename="", mode="wb", compresslevel=9, mtime=epoch, fileobj=raw) as gz:
        for ino, (rel, mode, data, rmaj, rmin) in enumerate(entries, start=1):
            name = rel.encode() + b"\0"
            body = data or b""
            header = ("070701%08x%08x%08x%08x%08x%08x%08x%08x%08x%08x%08x%08x%08x" % (
                ino, mode, 0, 0, 1, epoch, len(body), 0, 0, rmaj, rmin, len(name), 0)).encode()
            gz.write(header + name + pad4(110 + len(name)) + body + pad4(len(body)))
        name = b"TRAILER!!!\0"
        header = ("070701%08x%08x%08x%08x%08x%08x%08x%08x%08x%08x%08x%08x%08x" % (
            0, 0, 0, 0, 1, epoch, 0, 0, 0, 0, 0, len(name), 0)).encode()
        gz.write(header + name + pad4(110 + len(name)))
print(f"[build] initramfs: {len(entries)} entradas -> {out}", file=sys.stderr)
PYEOF
}

# ---------------------------------------------------------------------------
# ISO de salida (opcional): grub-mkrescue > xorriso+isolinux de Alpine.
# Sin herramientas se omite con aviso: kernel+initramfs ya sirven en QEMU.
# ---------------------------------------------------------------------------
make_iso() { # make_iso <vmlinuz> <initramfs> <salida.iso>
    [ "$MAKE_ISO" = 1 ] || { log "MAKE_ISO=0: sin ISO"; return 0; }
    safe_rm_rf "$ISO_DIR"
    mkdir -p "$ISO_DIR/boot/grub" "$ISO_DIR/boot/syslinux"
    cp "$1" "$ISO_DIR/boot/$KERNEL_NAME"
    cp "$2" "$ISO_DIR/boot/initramfs.cpio.gz"
    cat > "$ISO_DIR/boot/grub/grub.cfg" <<EOF
set timeout=3
set default=0
menuentry "AEGIS-OS $AEGIS_VERSION" {
    linux /boot/$KERNEL_NAME console=tty0 console=ttyS0,115200 quiet
    initrd /boot/initramfs.cpio.gz
}
EOF
    cat > "$ISO_DIR/boot/syslinux/isolinux.cfg" <<EOF
DEFAULT aegis
TIMEOUT 30
LABEL aegis
    LINUX /boot/$KERNEL_NAME
    INITRD /boot/initramfs.cpio.gz
    APPEND console=tty0 console=ttyS0,115200 quiet
EOF
    if have grub-mkrescue; then
        grub-mkrescue -o "$3" "$ISO_DIR" >/dev/null 2>&1 || die "grub-mkrescue fallo"
        log "ISO (grub-mkrescue): $3"
    elif have xorriso && [ -f "$EXTRACT_DIR/isolinux.bin" ]; then
        cp "$EXTRACT_DIR/isolinux.bin" "$ISO_DIR/boot/syslinux/isolinux.bin"
        xorriso -as mkisofs -quiet -o "$3" \
            -b boot/syslinux/isolinux.bin -c boot/boot.cat \
            -no-emul-boot -boot-load-size 4 -boot-info-table \
            -V "AEGIS-OS" "$ISO_DIR" || die "xorriso fallo"
        log "ISO (xorriso+isolinux, solo BIOS): $3"
    else
        warn "sin grub-mkrescue ni xorriso+isolinux: se omite la ISO (kernel+initramfs quedan en artifacts/)"
        return 0
    fi
}

# ---------------------------------------------------------------------------
# Salidas + manifiesto con tamanos y SHA256
# ---------------------------------------------------------------------------
publish_artifacts() {
    mkdir -p "$ARTIFACTS"
    _kernel_out="$ARTIFACTS/aegis-os-$AEGIS_VERSION-$KERNEL_NAME"
    _initrd_out="$ARTIFACTS/aegis-os-$AEGIS_VERSION-initramfs.cpio.gz"
    _iso_out="$ARTIFACTS/aegis-os-$AEGIS_VERSION-$ARCH.iso"
    # Sin salidas de corridas anteriores: si esta corrida omite la ISO o el
    # tar, no debe quedar un artifact viejo haciendose pasar por nuevo.
    rm -f "$_kernel_out" "$_initrd_out" "$_iso_out" \
          "$ARTIFACTS/aegis-os-$AEGIS_VERSION-rootfs.tar.gz"
    cp "$EXTRACT_DIR/$KERNEL_NAME" "$_kernel_out"
    pack_initramfs "$ROOTFS_DIR" "$_initrd_out"
    if [ "$MAKE_ROOTFS_TAR" = 1 ]; then
        if tar --help 2>/dev/null | grep -q -- '--sort'; then
            tar --sort=name --owner=0 --group=0 --numeric-owner \
                --mtime="@$SOURCE_DATE_EPOCH" -I 'gzip -n' \
                -cf "$ARTIFACTS/aegis-os-$AEGIS_VERSION-rootfs.tar.gz" -C "$ROOTFS_DIR" .
        else
            warn "tar sin --sort (no GNU): se omite rootfs.tar.gz"
        fi
    fi
    make_iso "$_kernel_out" "$_initrd_out" "$_iso_out"
    # Manifiesto: nombre, bytes, sha256 (ordenado, sin rutas absolutas)
    : > "$ARTIFACTS/MANIFEST.txt"
    : > "$ARTIFACTS/SHA256SUMS"
    for _f in "$ARTIFACTS"/aegis-os-"$AEGIS_VERSION"-*; do
        [ -f "$_f" ] || continue
        _base=$(basename "$_f"); _size=$(wc -c < "$_f" | tr -d ' '); _sum=$(sha256_of "$_f")
        printf '%s  %s bytes  sha256:%s\n' "$_base" "$_size" "$_sum" >> "$ARTIFACTS/MANIFEST.txt"
        printf '%s  %s\n' "$_sum" "$_base" >> "$ARTIFACTS/SHA256SUMS"
    done
    sort -o "$ARTIFACTS/MANIFEST.txt" "$ARTIFACTS/MANIFEST.txt"
    sort -o "$ARTIFACTS/SHA256SUMS" "$ARTIFACTS/SHA256SUMS"
    log "artifacts en $ARTIFACTS:"
    cat "$ARTIFACTS/MANIFEST.txt"
}

# ---------------------------------------------------------------------------
# --check: preflight sin descargar ni compilar (seguro de correr siempre)
# ---------------------------------------------------------------------------
check() {
    log "AEGIS-OS $AEGIS_VERSION | Alpine $ALPINE_VERSION ($ALPINE_BRANCH) $ARCH | kernel $KERNEL_FLAVOR via $KERNEL_SOURCE"
    log "Rust target: $RUST_TARGET | SOURCE_DATE_EPOCH=$SOURCE_DATE_EPOCH"
    for _t in tar gzip sha256sum python3; do
        have "$_t" && log "  requerido OK: $_t" || warn "  requerido FALTA: $_t"
    done
    if have curl || have wget; then log "  requerido OK: curl/wget"; else warn "  requerido FALTA: curl o wget"; fi
    for _t in cargo rustc rustup xorriso bsdtar 7z grub-mkrescue strip; do
        have "$_t" && log "  opcional OK: $_t" || log "  opcional ausente: $_t"
    done
    have rustc && log "  $(rustc --version)"
    if [ -f "$PROJECT_ROOT/Cargo.toml" ]; then log "  crates: workspace en raiz"
    elif [ -n "$(crates_dir)" ]; then log "  crates: $(crates_dir)/"
    else warn "  crates: ninguno todavia (build caeria a BusyBox)"; fi
    [ "$KERNEL_SOURCE" = iso ] && ! have xorriso && ! have bsdtar && ! have 7z && ! have 7zz \
        && warn "  KERNEL_SOURCE=iso sin extractor: usa KERNEL_SOURCE=netboot o instala xorriso"
    log "check terminado (no se descargo ni compilo nada)"
}

usage() {
    cat <<EOF
Uso: scripts/build.sh [--check|--help]
  (sin args)  build completo: Alpine oficial verificado -> kernel -> Rust musl
              -> rootfs/initramfs -> ISO si hay herramientas -> artifacts/
  --check     preflight de versiones/herramientas, sin descargar ni compilar
Variables: ver cabecera del script (KERNEL_SOURCE=netboot, SKIP_RUST=1, ...)
EOF
}

main() {
    case "${1:-}" in
        --check) check; return 0 ;;
        --help|-h) usage; return 0 ;;
        "") ;;
        *) usage >&2; die "argumento desconocido: $1" ;;
    esac
    have tar && have gzip && have sha256sum && have python3 \
        || die "faltan herramientas base (tar/gzip/sha256sum/python3); corre --check"
    mkdir -p "$DOWNLOADS" "$EXTRACT_DIR" "$ARTIFACTS"
    extract_kernel
    build_rust
    assemble_rootfs
    publish_artifacts
    log "listo. QEMU: qemu-system-x86_64 -kernel artifacts/aegis-os-$AEGIS_VERSION-$KERNEL_NAME -initrd artifacts/aegis-os-$AEGIS_VERSION-initramfs.cpio.gz -append 'console=ttyS0' -nographic"
}

# AEGIS_BUILD_LIB=1 permite cargar funciones para pruebas sin ejecutar main.
if [ "${AEGIS_BUILD_LIB:-0}" != 1 ]; then
    main "$@"
fi
