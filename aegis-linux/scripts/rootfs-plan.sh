#!/bin/sh
# AEGIS-LINUX - plan de rootfs Alpine minimo (SOLO imprime/comprueba).
# No descarga, no compila, no crea imagenes. Diseno: docs/research/03-rootfs.md
# Uso: scripts/rootfs-plan.sh [--arch x86_64|aarch64]
set -eu

ARCH="${ARCH:-x86_64}"
[ "${1:-}" = "--arch" ] && ARCH="${2:?falta arquitectura}"
ALPINE_BRANCH="${ALPINE_BRANCH:-v3.25}"   # fijar junto al SHA256 del minirootfs
SRC="${AEGIS_OS_DIR:-$HOME/workspace/projects/AEGIS-OS}"

size() { [ -e "$1" ] && stat -c '%s' "$1" || echo "AUSENTE"; }

echo "== Entradas observadas en AEGIS-OS (arch=$ARCH) =="
echo "rootfs staging : $SRC/staging/rootfs-$ARCH"
echo "  /init           $(size "$SRC/staging/rootfs-$ARCH/init") B"
echo "  bin/aegis-shell $(size "$SRC/staging/rootfs-$ARCH/bin/aegis-shell") B"
echo "  bin/aegis-utils $(size "$SRC/staging/rootfs-$ARCH/bin/aegis-utils") B"
echo "  bin/busybox     $(size "$SRC/staging/rootfs-$ARCH/bin/busybox") B (estatico, solo initramfs)"
echo "initramfs etapa1: $(size "$SRC/artifacts/$ARCH/initramfs.cpio.gz") B"
echo "kernel virt     : $(size "$SRC/artifacts/$ARCH/vmlinuz-virt") B (fuera del rootfs)"

echo
echo "== Herramientas en host =="
for t in apk mkfs.ext4 mksquashfs qemu-img; do
    if command -v "$t" >/dev/null 2>&1; then echo "  $t: $(command -v "$t")"
    else echo "  $t: NO instalado"; fi
done
echo "  (sin apk en host: bootstrap por tarball minirootfs, no apk --root)"

echo
echo "== Plan (no ejecutado) =="
cat <<EOF
1. Descargar alpine-minirootfs-*-$ARCH.tar.gz ($ALPINE_BRANCH) de
   dl-cdn.alpinelinux.org, verificar SHA256 oficial pineado.
   Base resultante: alpine-baselayout musl busybox apk-tools alpine-keys
   (+ ca-certificates-bundle). Sin openrc: PID 1 es aegis-init (Rust).
2. Extraer a staging/rootfs-$ARCH/, podar var/cache/apk y usr/share/{man,doc,locale}.
3. Overlay propio: etc/{hostname,os-release,passwd,shadow,fstab,apk/repositories},
   sbin/aegis-init (+ init -> aegis-init), bin/aegis-{shell,utils} + symlinks.
   Repos: https://dl-cdn.alpinelinux.org/alpine/$ALPINE_BRANCH/main (community opt-in)
4. Imagen raiz: mkfs.ext4 -d staging/rootfs-$ARCH -L aegis-root rootfs.ext4 64M
   (sparse, crece al primer arranque si el disco es mayor).
5. Initramfs etapa 1: reutilizar el actual; anadir switch_root a /sbin/aegis-init.
Objetivo: rootfs <= 16 MiB desempaquetado (sin kernel/modulos), guest >= 128 MiB
RAM / 1 vCPU, misma imagen para cualquier CPU/RAM (tmpfs en % de RAM en runtime).
EOF
