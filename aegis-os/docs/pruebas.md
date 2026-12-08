# Pruebas ejecutadas (2026-12-07)

## QEMU x86-64 (TCG, sin KVM, 256M, 1 vCPU, kernel directo)
- Arranque hasta shell Rust: mediana 4.022 s wall-clock spawn->prompt
  (1 warmup + 5 corridas, min 3.890 max 4.040), uptime guest mediana
  2.130 s. Sin `quiet`: mediana 4.137 s. Logs: logs/boot-measure/.
- test-shell.py en QEMU: 7/7 casos OK (echo, uname, ls /, cat
  /proc/uptime, pwd, cd /, help). Log: logs/test-shell-x86.log.
  Ejemplo real: `uname -a` -> Linux aegis-os 7.3.7-1-virt ... x86_64;
  `ls /` -> bin/ dev/ etc/ init* mnt/ proc/ root/ run/ sbin/ sys/ tmp/ usr/
- ISO híbrida: BIOS prompt ~12.22 s, UEFI (OVMF pflash) ~11.03 s,
  `echo iso-ok` OK en ambas. Logs: logs/iso-bios.log, logs/iso-uefi.log.
- `-machine microvm`: no llegó al prompt en el timeout; no se usa.

## QEMU aarch64 (TCG, virt, cortex-a57, 512M)
- Arranque hasta shell: mediana 2.056 s (3 corridas), uptime guest
  mediana 1.450 s. uname: Linux aegis-os 7.3.8-0-virt ... aarch64.
  Log: logs/boot-measure/20261208-042043/run-01.log.

## Arduino Uno Q real (uno-q-marioo, aarch64, Debian 13, no destructivo)
Directorio: ~/aegis-test-20261207 en la placa (binarios quedan ahí).
- aegis-shell: echo/uname/ls/cat /proc/uptime/help OK en hardware real.
- aegis-init --check: banner OK, kernel 7.2.11-arduino1+.
- aegis-utils uname/uptime/free OK (3.6G RAM).
- Arranque de proceso en la placa (30 corridas, mediana):
  shell -c echo 1.90 ms, init --check 2.09 ms, utils uname 2.22 ms.
- AEGIS-V demo: verifier 8 instrucciones, halt 20 pasos, r1=r3=15,
  LOAD64 tras revocar capability -> CapabilityFault.
- AEGIS-V launch_bench (mediana de 3 corridas del benchmark):
  release: 128B 3,334 ns, 4KiB 3,542 ns, 64KiB 30,837 ns.
  dist (LTO fat): 128B 2,605 ns, 4KiB 2,761 ns, 64KiB 29,951 ns.
  Comparación VM x86-64: 341 / 410 / 1,182 ns. La Uno Q es ~10x más
  lenta en 128B y ~26x en 64KiB, sigue ~3,000x bajo 10 ms en 128B.
  Logs: logs/uno-q-shell.log, logs/uno-q-launch-bench.log.

## No probado
- Hardware x86 bare metal real (solo QEMU BIOS/UEFI).
- Arranque completo del OS en la Uno Q (no se flasheó ni se tocó su
  Debian; solo binarios en directorio temporal).
- Secure Boot firmado, Wi-Fi/GPU/NIC reales (kernel virt).
