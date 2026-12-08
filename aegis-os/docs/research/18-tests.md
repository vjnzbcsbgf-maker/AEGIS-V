# 18 — Tests de shell (host)

Harness: [`scripts/test-shell.py`](../../scripts/test-shell.py) (Python 3,
solo biblioteca estándar, POSIX/PTY).

Prueba la shell principal de AEGIS-OS desde el host de dos maneras:

1. **Binario shell local** (`--shell-bin`): para iterar sobre la shell Rust
   sin arrancar el kernel.
2. **Kernel bajo QEMU** (`--kernel` + `--initramfs` opcional): la shell debe
   estar en la consola serie; por defecto se pasa
   `console=ttyS0 earlyprintk=serial` y QEMU corre con
   `-display none -serial stdio -monitor none -no-reboot`.

## Cómo sincroniza

No depende del formato exacto del prompt. Tras cada comando envía
`echo __AEGIS_DONE_<n>__` y espera esa línea exacta (anclada a principio de
línea, para que el eco TTY de la propia orden no dispare el marcador antes
de tiempo). Cada comando tiene su propio timeout (`--timeout`, 10 s por
defecto): un comando colgado hace fallar su caso, no la suite entera.
Antes de empezar espera el prompt inicial (`--boot-timeout`: 5 s local,
30 s QEMU; regex configurable con `--prompt`). Si no aparece, avisa y
continúa, salvo que se pase `--require-prompt`.

Supuestos sobre la shell: acepta líneas terminadas en `\n`, tiene `echo`
builtin (para el marcador) y, en modo QEMU, lee/escribe por la consola
serie.

## Casos

| Caso | Comando | Salida esperada |
|---|---|---|
| `echo` | `echo aegis-ok` | Una línea exacta `aegis-ok` |
| `uname` | `uname -a` | Salida no vacía que contiene `aegis` (sin distinguir mayúsculas; configurable con `--expect-uname`, `''` = cualquiera) |
| `ls-root` | `ls /` | Al menos una entrada conocida de raíz (`bin`, `dev`, `etc`, `proc`, `sys`, `usr`, `init`, …) |
| `proc-uptime` | `cat /proc/uptime` | Un número de segundos (formato Linux `"<up> <idle>"` o un solo número) |
| `pwd` | `pwd` | Una ruta absoluta |
| `cd-root` | `cd /` | Verificado con un `pwd` posterior que debe devolver `/` |
| `help` | `help` | Salida que menciona al menos 2 comandos conocidos (`echo`, `ls`, `cd`, …) |

Las expectativas son deliberadamente tolerantes (subcadenas/regex, no
salidas exactas) porque el formato final de `uname`/`help`/`ls` de AEGIS-OS
aún no está cerrado; cuando se cierre, conviene endurecerlas.

## Uso

```sh
# Listar casos
python3 scripts/test-shell.py --list

# Shell local (p. ej. la shell Rust compilada para host)
python3 scripts/test-shell.py --shell-bin ./target/debug/aegis-shell

# Argumentos extra para la shell: usa la forma --shell-arg=VALOR
# si el valor empieza por '-' (si no, argparse lo toma como opción)
python3 scripts/test-shell.py --shell-bin /bin/bash \
    --shell-arg=--norc --shell-arg=-i --expect-uname Linux

# Kernel + initramfs bajo QEMU
python3 scripts/test-shell.py --kernel build/bzImage \
    --initramfs build/initramfs.cpio.gz --boot-timeout 60

# Solo algunos casos, con transcripción y resumen JSON
python3 scripts/test-shell.py --kernel build/bzImage \
    --case echo --case uname --log-file logs/shell-test.log --json

# Ver el comando QEMU que se ejecutaría, sin ejecutarlo
python3 scripts/test-shell.py --kernel build/bzImage --dry-run
```

Opciones útiles: `--timeout SEG` (por comando), `--fail-fast`,
`--qemu PATH`, `--append ARGS`, `--memory`, `--smp`, `--machine`,
`--accel`, `--qemu-arg ARG` (repetible), `--cwd DIR`, `-v` (muestra la
salida de cada comando). Ver `--help` para la lista completa.

Códigos de salida: `0` todos los casos pasan, `1` algún caso falla
(incluido timeout), `2` error de uso o de arranque del objetivo.

## Verificación realizada

Al crear el harness el proyecto solo tenía el esqueleto de directorios
(sin kernel, sin binario shell y sin QEMU instalado en el host), así que:

- `--help` y `--list`: OK.
- Modo QEMU: validado solo con `--dry-run` (comando generado:
  `qemu-system-x86_64 -kernel … -initrd … -append console=ttyS0
  earlyprintk=serial -m 256M -smp 1 -display none -serial stdio
  -monitor none -no-reboot`). **Pendiente** de probar contra un kernel
  AEGIS-OS real cuando exista y haya QEMU.
- Modo local: probado contra `/bin/bash --norc -i` con
  `--expect-uname Linux` → **7/7 casos OK**. Esto valida el harness, no la
  shell de AEGIS-OS.
- Timeout: probado contra `/bin/sleep 30` con `--timeout 2 --case echo`
  → caso `FAIL` por timeout y salida `1`, sin colgar la suite.
- Sin objetivo: error claro y salida `2`.

## Limitaciones / siguientes pasos

- Si la shell no tiene `echo` builtin, la sincronización por marcador no
  funciona; habría que sincronizar por prompt (`--prompt` ya existe para
  el arranque, pero no por comando).
- Un comando que lee de stdin (o abre un editor/pager) bloqueará hasta su
  timeout; los casos actuales no lo hacen.
- Cuando la shell Rust exista, correr el modo local en CI y endurecer las
  expectativas de `uname`/`help`; cuando haya kernel, añadir el modo QEMU
  a CI con `--require-prompt` y `--log-file` para depurar fallos de boot.
