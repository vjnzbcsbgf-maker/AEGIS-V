#!/usr/bin/env bash
# make-iso.sh — ISO híbrida BIOS+EFI mínima de AEGIS-OS (borrador funcional).
#
# Toma un kernel (vmlinuz, p.ej. linux-lts de Alpine) + un initramfs
# (con el init en Rust como PID 1 y todo el rootfs dentro) y produce una
# ISO9660 híbrida con GRUB2 que arranca en:
#   - BIOS legacy  (El Torito i386-pc + MBR isohybrid, también por USB con dd)
#   - UEFI x86_64  (El Torito EFI + partición GPT con ESP FAT, BOOTX64.EFI)
#
# NO instala nada: si faltan herramientas, imprime el apt que haría falta
# (lo instala otro rol) y sale. Ver docs/research/09-iso-efi.md.
#
# Uso:
#   scripts/make-iso.sh [--kernel RUTA] [--initramfs RUTA] [--out RUTA]
#                       [--cmdline "..."] [--label AEGIS_OS]
#                       [--uki RUTA] [--uki-only] [--dry-run]
#
# Defaults: artifacts/vmlinuz, artifacts/initramfs.cpio.gz,
#           artifacts/aegis-os.iso
# Env:      EFI_STUB=/ruta/linuxx64.efi.stub  ALLOW_SINGLE=1 (permitir
#           ISO solo-BIOS o solo-EFI si falta una plataforma GRUB)
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
KERNEL="$ROOT/artifacts/vmlinuz"
INITRAMFS="$ROOT/artifacts/initramfs.cpio.gz"
OUT="$ROOT/artifacts/aegis-os.iso"
LABEL="AEGIS_OS"
CMDLINE="console=tty0 console=ttyS0,115200n8 loglevel=7"
UKI=""
UKI_ONLY=0
DRY_RUN=0

usage() { sed -n '2,24p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; }

while [[ $# -gt 0 ]]; do
  case "$1" in
    --kernel)    KERNEL="$2"; shift 2 ;;
    --initramfs) INITRAMFS="$2"; shift 2 ;;
    --out)       OUT="$2"; shift 2 ;;
    --cmdline)   CMDLINE="$2"; shift 2 ;;
    --label)     LABEL="$2"; shift 2 ;;
    --uki)       UKI="$2"; shift 2 ;;
    --uki-only)  UKI_ONLY=1; shift ;;
    --dry-run)   DRY_RUN=1; shift ;;
    -h|--help)   usage; exit 0 ;;
    *) echo "error: argumento desconocido: $1" >&2; usage >&2; exit 2 ;;
  esac
done
[[ "$UKI_ONLY" == 1 && -z "$UKI" ]] && UKI="$ROOT/artifacts/BOOTX64.EFI"

die() { echo "error: $*" >&2; exit 1; }

# --- Entradas -------------------------------------------------------------
for f in "$KERNEL" "$INITRAMFS"; do
  [[ -s "$f" ]] || die "no existe o está vacío: $f"
done
# Aviso (no error): el kernel debería ser un bzImage x86_64 con EFI stub.
if command -v file >/dev/null; then
  file -b "$KERNEL" | grep -qi 'bzImage\|Linux kernel' \
    || echo "aviso: $KERNEL no parece un bzImage: $(file -b "$KERNEL")" >&2
fi
# El label ISO9660 admite mayúsculas/dígitos/_ y máx. 32 caracteres.
[[ "$LABEL" =~ ^[A-Z0-9_]{1,32}$ ]] || die "label inválido: $LABEL"

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT

# --- UKI opcional: kernel+initramfs+cmdline en un único .efi -------------
# Requiere CONFIG_EFI_STUB=y en el kernel (verificar en su /boot/config-*)
# y el stub de systemd (paquete systemd-boot-efi) o systemd-ukify.
make_uki() {
  local stub="${EFI_STUB:-/usr/lib/systemd/boot/efi/linuxx64.efi.stub}"
  command -v objcopy >/dev/null || die "falta objcopy (paquete: binutils)"
  [[ -s "$stub" ]] || die "falta el EFI stub: $stub (paquete: systemd-boot-efi, o EFI_STUB=/ruta)"
  mkdir -p "$(dirname "$UKI")"
  printf 'ID=aegis-os\nNAME="AEGIS-OS"\nPRETTY_NAME="AEGIS-OS"\n' > "$STAGE/os-release"
  printf '%s' "$CMDLINE" > "$STAGE/cmdline"
  # VMAs según la convención del stub de systemd (ver doc 09, sección UKI).
  objcopy \
    --add-section .osrel="$STAGE/os-release" --change-section-vma .osrel=0x20000 \
    --add-section .cmdline="$STAGE/cmdline"  --change-section-vma .cmdline=0x30000 \
    --add-section .linux="$KERNEL"           --change-section-vma .linux=0x2000000 \
    --add-section .initrd="$INITRAMFS"       --change-section-vma .initrd=0x3000000 \
    "$stub" "$UKI"
  echo "UKI:  $UKI ($(du -h "$UKI" | cut -f1)) — copiar a EFI/BOOT/BOOTX64.EFI de un ESP FAT32"
}

if [[ "$UKI_ONLY" == 1 ]]; then
  [[ "$DRY_RUN" == 1 ]] && { echo "[dry-run] objcopy stub + .linux/.initrd/.cmdline -> $UKI"; exit 0; }
  make_uki
  exit 0
fi

# --- Árbol de la ISO --------------------------------------------------------
# grub-mkrescue genera él solo boot/grub/{i386-pc,x86_64-efi}, la imagen
# El Torito de BIOS, el ESP FAT (efi.img) con EFI/BOOT/BOOTX64.EFI y el
# MBR/GPT híbrido. Aquí solo ponemos kernel, initramfs y grub.cfg.
mkdir -p "$STAGE/boot/grub"
cp "$KERNEL"    "$STAGE/boot/vmlinuz"
cp "$INITRAMFS" "$STAGE/boot/initramfs.img"  # nombre genérico: el kernel detecta la compresión por magic
cat > "$STAGE/boot/grub/grub.cfg" <<EOF
# AEGIS-OS — generado por scripts/make-iso.sh, no editar en la ISO.
set default=0
set timeout=3
insmod part_gpt
insmod part_msdos
insmod iso9660
# En EFI el root inicial puede ser el ESP: localizar el volumen ISO.
search --no-floppy --set=root --label $LABEL

menuentry "AEGIS-OS" {
    linux /boot/vmlinuz $CMDLINE
    initrd /boot/initramfs.img
}
menuentry "AEGIS-OS (debug, serial)" {
    linux /boot/vmlinuz console=ttyS0,115200n8 earlyprintk=serial,ttyS0,115200 loglevel=8 ignore_loglevel
    initrd /boot/initramfs.img
}
menuentry "AEGIS-OS (nomodeset)" {
    linux /boot/vmlinuz $CMDLINE nomodeset
    initrd /boot/initramfs.img
}
EOF

# --- Preflight de herramientas (sin apt: solo diagnóstico) -----------------
missing=()
command -v grub-mkrescue >/dev/null || missing+=("grub-common")
command -v xorriso       >/dev/null || missing+=("xorriso")
command -v mmd           >/dev/null || missing+=("mtools")   # ESP FAT de grub-mkrescue
[[ -d /usr/lib/grub/i386-pc ]]    || missing+=("grub-pc-bin")        # BIOS
[[ -d /usr/lib/grub/x86_64-efi ]] || missing+=("grub-efi-amd64-bin") # UEFI
if [[ ${#missing[@]} -gt 0 && "$DRY_RUN" == 0 ]]; then
  # Sin una plataforma, grub-mkrescue haría una ISO de un solo modo en
  # silencio: mejor fallar, salvo ALLOW_SINGLE=1 explícito.
  if [[ "${ALLOW_SINGLE:-0}" == 1 ]] && command -v grub-mkrescue >/dev/null \
     && command -v xorriso >/dev/null; then
    echo "aviso: faltan ${missing[*]}; ISO de un solo modo (ALLOW_SINGLE=1)" >&2
  else
    echo "error: faltan paquetes: ${missing[*]}" >&2
    echo "  (los instala otro rol) sudo apt install ${missing[*]}" >&2
    exit 1
  fi
fi

mkdir -p "$(dirname "$OUT")"
# Lo que va tras `--` se pasa a xorriso: -volid fija la etiqueta del volumen.
CMD=(grub-mkrescue -o "$OUT" "$STAGE" -- -volid "$LABEL")

if [[ "$DRY_RUN" == 1 ]]; then
  echo "[dry-run] staging:"; find "$STAGE" -type f | sort
  echo "[dry-run] grub.cfg:"; cat "$STAGE/boot/grub/grub.cfg"
  echo "[dry-run] comando: ${CMD[*]}"
  [[ -n "$UKI" ]] && echo "[dry-run] + UKI en $UKI"
  exit 0
fi

"${CMD[@]}"
[[ -n "$UKI" ]] && make_uki

echo "ISO:  $OUT ($(du -h "$OUT" | cut -f1), label $LABEL)"
sha256sum "$OUT"
echo "Probar BIOS: qemu-system-x86_64 -m 512 -cdrom $OUT -serial stdio"
echo "Probar UEFI: qemu-system-x86_64 -m 512 -bios /usr/share/OVMF/OVMF_CODE_4M.fd -cdrom $OUT -serial stdio"
echo "USB real:    sudo dd if=$OUT of=/dev/sdX bs=4M status=progress conv=fsync  # ¡verifica sdX!"
