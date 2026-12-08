#!/bin/sh
# Uso: MEM=256M SMP=1 ARCH=aarch64 scripts/run-qemu.sh  (CPU/RAM dinamicos, sin KVM)
set -eu
ARCH=${ARCH:-aarch64}; MEM=${MEM:-256M}; SMP=${SMP:-1}
cd "$(dirname "$0")/.."
if [ "$ARCH" = aarch64 ]; then
  exec qemu-system-aarch64 -machine virt -cpu cortex-a57 -accel tcg -m "$MEM" -smp "$SMP" -nic none \
    -kernel artifacts/aarch64/vmlinuz-virt -initrd artifacts/aarch64/initramfs.cpio.gz \
    -append 'console=ttyAMA0,115200 panic=-1 rdinit=/init quiet loglevel=3' \
    -display none -monitor none -serial stdio -no-reboot
else
  exec qemu-system-x86_64 -machine q35 -accel tcg -m "$MEM" -smp "$SMP" -nic none \
    -kernel artifacts/x86_64/vmlinuz-virt -initrd artifacts/x86_64/initramfs.cpio.gz \
    -append 'console=ttyS0,115200 panic=-1 rdinit=/init quiet loglevel=3' \
    -display none -monitor none -serial stdio -no-reboot
fi
