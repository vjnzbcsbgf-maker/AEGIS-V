# 02 — Initramfs mínimo de AEGIS-OS

Estado: diseño + script borrador probado con rootfs dummy (sin binarios reales aún).
Alcance: sistema mínimo tipo Alpine, bare metal, arranque rápido. `/init`, shell y
utilidades propios en Rust estático (musl); BusyBox solo como respaldo opcional.
No se toca AEGIS-V. Empaquetado en el host sin `cpio` ni `bsdtar` instalados.

## 1. Qué es y qué espera el kernel

El initramfs es un archivo **cpio en formato `newc`** (magic `070701`), opcionalmente
comprimido, que el kernel desempaqueta en un rootfs en RAM (tmpfs/ramfs) antes de
ejecutar el primer proceso de usuario. Puntos que condicionan el diseño:

- El kernel busca, por defecto, **`/init`** en el initramfs (se puede cambiar con
  `rdinit=` en la línea de comandos). Si existe y es ejecutable, lo ejecuta como
  **PID 1** y *no* monta ningún disco raíz: todo el sistema v0 puede vivir en RAM.
- Antes de ejecutar `/init`, el kernel abre **`/dev/console`** como stdin/stdout/stderr
  de PID 1. Si ese nodo no existe dentro del cpio, verás
  `Warning: unable to open an initial console` y PID 1 arranca sin consola.
  Por eso `/dev/console` debe ir **estáticamente en el archivo**, no crearse después.
- Todo lo que haya en el initramfs consume RAM dos veces durante el desempaquetado
  (archivo comprimido + rootfs expandido) y permanece en RAM mientras viva el
  sistema. Presupuesto v0: **≤ 8 MiB comprimido, ≤ 24 MiB expandido** (init + shell +
  utilidades Rust estáticas con `strip`, `opt-level=z`/LTO; BusyBox de respaldo
  ~1 MiB si se incluye).
- No hay loader dinámico ni libc compartida: **todo binario debe ser estático**
  (target `x86_64-unknown-linux-musl`, verificar que no tenga `PT_INTERP`).
  Un binario dinámico falla con un críptico `Failed to execute /init (error -2)`.

Config del kernel necesaria (verificar contra el config real que elija el equipo):

```
CONFIG_BLK_DEV_INITRD=y
CONFIG_RD_GZIP=y            # y/o CONFIG_RD_ZSTD=y según compresión elegida
CONFIG_DEVTMPFS=y           # lo monta PID 1; el automount NO aplica a initramfs
CONFIG_TMPFS=y              # /run, /tmp
CONFIG_PROC_FS=y
CONFIG_SYSFS=y
CONFIG_BINFMT_ELF=y
CONFIG_SERIAL_8250_CONSOLE=y # consola serie para depurar en QEMU/bare metal
```

Ojo: `CONFIG_DEVTMPFS_MOUNT=y` solo automonta devtmpfs al montar la raíz real de
disco; **con initramfs no automonta**, así que PID 1 debe montar `/dev` él mismo.

## 2. Estructura de directorios

```
/
├── init                    # binario Rust, PID 1 (0755, root:root)
├── bin/
│   ├── aegis-shell         # shell propia Rust estática (0755)
│   ├── aegis-*             # utilidades propias (ls, cat, mount… o multicall)
│   ├── sh -> aegis-shell   # symlink, para scripts/respaldo
│   └── busybox             # OPCIONAL, solo respaldo (0755, sin setuid)
├── sbin/                   # vacío o symlinks a bin/ (compatibilidad)
├── etc/
│   ├── aegis/config        # config propia (hostname, consola, respawn…)
│   ├── passwd              # mínimo: root:x:0:0:root:/root:/bin/aegis-shell
│   ├── group               # mínimo: root:x:0:
│   ├── hostname
│   └── resolv.conf         # solo si hay red en v0; si no, omitir
├── dev/                    # punto de montaje devtmpfs + nodos estáticos previos
│   ├── console             # c 5:1  0600  ← imprescindible en el cpio
│   ├── null                # c 1:3  0666
│   ├── zero                # c 1:5  0666
│   └── tty                 # c 5:0  0666
├── proc/                   # punto de montaje procfs (0755, vacío en el cpio)
├── sys/                    # punto de montaje sysfs  (0755, vacío)
├── run/                    # tmpfs que monta PID 1 (0755)
├── tmp/                    # tmpfs o dir con sticky bit (1777)
├── root/                   # home de root (0700)
├── mnt/                    # montajes manuales (0755)
├── newroot/                # destino futuro de switch_root a disco (0755)
└── lib/modules/            # vacío en v0 si todo va built-in; si hay módulos,
                            # solo los imprescindibles para llegar al disco
```

Decisiones:

- **Sin `/usr`, sin `/lib` de librerías, sin `/var`**: nada dinámico que cargar.
  Si una utilidad necesita datos (p. ej. terminfo), van en `/etc/aegis/` o embebidos
  en el binario (`include_str!`).
- **Multicall opcional**: si las utilidades crecen, un solo binario `aegis-utils`
  con symlinks por nombre (estilo BusyBox) ahorra duplicar el runtime de Rust en
  cada binario estático. Decidir cuando existan ≥3 utilidades.
- **BusyBox solo respaldo**: si se incluye, en `/bin/busybox` *sin* instalar sus
  symlinks por defecto (que no tape a las utilidades propias) y **sin setuid**.
  Se invoca explícitamente (`busybox ls`) para depurar. Candidato a salir del
  initramfs en cuanto la shell propia sea usable, para cumplir el presupuesto.
- Nada de secretos, claves ni config de red con credenciales dentro del initramfs:
  es legible por cualquiera que tenga el archivo o acceso físico al arranque.

## 3. Permisos y propiedad

Todo `root:root` (uid/gid 0). El script fuerza 0:0 aunque el rootfs del host
pertenezca a otro usuario, así no hace falta ser root para construir.

| Ruta | Modo | Nota |
|---|---|---|
| `/`, `/bin`, `/etc`, `/proc`, `/sys`, `/dev`, `/run`, `/mnt`, `/newroot` | 0755 | |
| `/init`, `/bin/aegis-shell`, utilidades, `busybox` | 0755 | ejecutables, sin setuid/setgid |
| `/etc/aegis/config`, `/etc/passwd`, `/etc/group`, `/etc/hostname` | 0644 | |
| config con algo sensible (si la hubiera) | 0600 | mejor: que no exista |
| `/root` | 0700 | |
| `/tmp` | 1777 | sticky bit |
| `/dev/console` | 0600 c 5:1 | |
| `/dev/null`, `/dev/zero`, `/dev/tty` | 0666 c 1:3 / 1:5 / 5:0 | tras montar devtmpfs, manda el kernel |
| symlinks | 0777 | el modo del symlink no se usa |

El script avisa si detecta setuid/setgid o world-writable (fuera de `/tmp` y de los
nodos de dispositivo): en un sistema que arranca como root, eso es casi siempre un
error de staging. Ojo con el `umask` del host al crear el rootfs: crear directorios
con modos explícitos (`install -d -m 0755 …`), no confiar en el umask.

## 4. Responsabilidades de `/init` (PID 1, Rust)

Contrato mínimo para que el diseño de arriba funcione; detalle en el doc de init:

1. Montar `proc` en `/proc`, `sysfs` en `/sys`, `devtmpfs` en `/dev`
   (con `nosuid,noexec` salvo que algo necesite ejecutar desde `/dev`),
   `tmpfs` en `/run` y `/tmp`. Si un montaje falla, log a consola y seguir
   degradado, no panic: sin shell no hay forma de depurar en bare metal.
2. Fijar hostname desde `/etc/hostname`, poner la consola en modo sane
   (termios) y abrir sesión: `setsid` + `TIOCSCTTY` sobre `/dev/console`
   para que Ctrl-C / job control funcionen en la shell.
3. Lanzar `/bin/aegis-shell` y **respawnearla** si sale (con pequeña espera
   anti-bucle). Si la shell no arranca, caer a `/bin/busybox sh` si existe,
   y si tampoco, quedarse en un bucle de emergencia escribiendo en consola.
4. **Reapar hijos huérfanos**: PID 1 hereda todo huérfano; bucle de
   `waitpid(-1, WNOHANG)` al recibir `SIGCHLD`, o se acumulan zombies.
5. Señales: PID 1 solo recibe las señales para las que instala handler
   (el resto se ignoran por semántica especial del kernel). Instalar al menos
   `SIGCHLD`, `SIGTERM`/`SIGINT` (apagado ordenado) y `SIGPWR` si aplica.
   Nunca salir: si PID 1 termina, el kernel hace panic
   (`Attempted to kill init!`).
6. Apagado/reinicio vía syscall `reboot(2)` (`RB_POWER_OFF` / `RB_AUTOBOOT`),
   tras `sync()`. Como todo vive en RAM, apagar = perder el estado: que la
   shell lo deje claro.
7. Futuro (fuera de v0): montar raíz real en `/newroot` y `switch_root`
   (mover `/proc`, `/sys`, `/dev`, `chroot`/`pivot_root`, `exec` del init
   de disco). El directorio `/newroot` ya queda reservado para eso.

## 5. Formato newc (lo que genera el script)

Cada entrada: header ASCII de **110 bytes** = magic `070701` + 13 campos de
8 dígitos hexadecimales (`ino, mode, uid, gid, nlink, mtime, filesize,
devMajor, devMinor, rdevMajor, rdevMinor, namesize, check=0`), seguido del
nombre con NUL final, relleno a múltiplo de 4, datos y relleno a múltiplo de 4.
Cierra una entrada especial `TRAILER!!!` y relleno a bloque de 512 bytes.
`mode` incluye los bits de tipo de fichero; en dispositivos, `rdevMajor/Minor`
llevan el número del nodo (p. ej. console = 5:1); en symlinks, los datos son el
destino; en hardlinks, todas las entradas comparten `ino` y solo la última
lleva datos (convención que entiende el desempaquetador del kernel).

## 6. Cómo empaquetar sin `cpio` instalado

En este host no hay `cpio`, ni `bsdtar`, ni `zstd` (comprobado). Opciones:

1. **Nuestro script (recomendado)**: `scripts/make-initramfs.py`, Python 3 de
   host (solo stdlib; Python nunca corre en el arranque). Determinista,
   inyecta los nodos de `/dev` sin necesitar root, valida `/init`.

   ```sh
   scripts/make-initramfs.py staging/rootfs -o artifacts/initramfs.cpio.gz
   scripts/make-initramfs.py --verify artifacts/initramfs.cpio.gz   # listar
   ```

2. Si algún día se instala `cpio` en el host (no ahora, sin apt):
   ```sh
   cd staging/rootfs
   find . -print0 | cpio --null -ov --format=newc --owner 0:0 \
       | gzip -9 > ../../artifacts/initramfs.cpio.gz
   ```
   Requiere crear los nodos de `/dev` con `mknod` (root en el host) o un
   `fakeroot`, y no es determinista sin más trabajo.

3. `bsdtar`/libarchive soporta formato `newc` en versiones recientes
   (`bsdtar --format newc -cf - -C staging/rootfs .`), pero tampoco está
   instalado y habría que verificar el magic `070701` de la salida antes
   de fiarse. No se usa.

## 7. Compresión recomendada

Objetivo: arranque rápido = minimizar (lectura del archivo + descompresión),
no solo tamaño.

| Formato | Tamaño | Descompresión | Kernel | Veredicto |
|---|---|---|---|---|
| sin comprimir | mayor | ninguna | siempre | solo si el medio es muy rápido y sobra espacio |
| **zstd** (nivel 3–7) | muy bueno | **la más rápida** | `CONFIG_RD_ZSTD` | **recomendado** cuando el host tenga `zstd` y el kernel lo soporte |
| **gzip** (nivel 6) | bueno | rápida | `CONFIG_RD_GZIP` (casi universal) | **por defecto hoy**: stdlib de Python, sin dependencias |
| xz (nivel 6, CRC32) | el menor | lenta | `CONFIG_RD_XZ` | solo si el tamaño manda (medio lento/pequeño) |
| lz4 | peor | rapidísima | `CONFIG_RD_LZ4` | alternativa a zstd si el kernel lo trae y zstd no |

Decisión v0: **gzip nivel 6** (el script lo genera con la stdlib, determinista,
y cualquier kernel Alpine lo lee). Migrar a **zstd nivel 3** en cuanto el host
tenga el binario y se confirme `CONFIG_RD_ZSTD=y` en el kernel elegido: a igual
tamaño descomprime varias veces más rápido que gzip, que es lo que se nota en
bare metal. Si se usa xz, el check debe ser **CRC32** (el descompresor del
kernel no acepta CRC64/SHA256); el script ya lo fuerza.

La compresión elegida y el kernel deben ir a juego: un initramfs zstd con un
kernel sin `RD_ZSTD` no arranca (`Initramfs unpacking failed`). Anotar el
formato junto al artefacto (extensión `.cpio.gz` / `.cpio.zst`).

## 8. Arranque y prueba

Línea de comandos sugerida (QEMU y bare metal):

```
console=tty0 console=ttyS0,115200 rdinit=/init panic=-1 loglevel=7
```

`panic=-1` reinicia al instante tras un panic (útil en bucle de depuración;
quitar en uso real). Prueba rápida en QEMU cuando exista kernel + init reales:

```sh
qemu-system-x86_64 -kernel artifacts/vmlinuz -initrd artifacts/initramfs.cpio.gz \
    -append "console=ttyS0 rdinit=/init panic=-1" -nographic -m 512
```

## 9. Script: `scripts/make-initramfs.py`

- Entrada: directorio rootfs ya preparado (staging). Salida: `.cpio[.gz|.xz|.zst]`;
  la compresión se infiere de la extensión o con `--compress`.
- Determinista: entradas ordenadas, uid/gid 0:0, mtime 0 (o `$SOURCE_DATE_EPOCH`),
  inodos secuenciales, gzip con mtime 0 → mismo rootfs, mismo sha256.
- Inyecta `/dev/console`, `/dev/null`, `/dev/zero`, `/dev/tty` si faltan
  (`--no-ensure-dev` para desactivarlo), sin necesitar root en el host.
- Soporta directorios, ficheros, symlinks, char/block devices, fifos y hardlinks.
- Valida `/init`: avisa si falta, no es ejecutable, es script, no es ELF o es
  dinámico (`PT_INTERP`). Avisa también de setuid/setgid y world-writable.
- `--verify FILE` lista entradas de un `.cpio`/`.cpio.gz`/`.cpio.xz` sin `cpio`.
- zstd: usa el binario del host si existe; si no, error claro (no genera basura).

### Prueba realizada (rootfs dummy en `/tmp`)

Rootfs de mentira con `/init` y `/bin/aegis-shell` de texto, symlink `bin/sh`,
hardlink, fifo, `/etc/aegis/config` 0644 y un fichero 0600, `/tmp` 1777,
`/root` 0700, directorios `proc/sys/dev/run/mnt/newroot/lib/modules`:

- `py_compile` OK. Empaquetó **25 entradas, 3584 bytes** sin comprimir;
  gzip → 483 bytes, xz → 468 bytes.
- `--verify` lista correctamente tipos, modos, symlink, fifo y los nodos
  inyectados: `dev/console 5:1 (0600)`, `dev/null 1:3`, `dev/zero 1:5`, `dev/tty 5:0`.
- Hardlink correcto: datos solo en la última entrada, mismo inodo.
- Magic inicial `070701` y un único `TRAILER!!!` presentes.
- Determinismo: dos ejecuciones gzip → sha256 idéntico.
- Avisos correctos: `/init` de texto → «no parece un ELF»; sustituyéndolo por
  `/bin/true` (dinámico) → aviso de `PT_INTERP`/estático musl.
- `--compress zstd` sin binario en el host → error claro, sin archivo inválido.

Pendiente de probar con binarios reales: arranque en QEMU con kernel Alpine y
`/init` Rust estático (eso depende de los subagentes de kernel e init).

## 10. Riesgos / decisiones abiertas

- Confirmar `CONFIG_RD_*`, `DEVTMPFS` y consola serie en el kernel que se elija;
  la compresión por defecto puede cambiar a zstd según eso.
- ¿Multicall para utilidades o binarios separados? Afecta al tamaño (runtime
  Rust repetido) y a la estructura de `/bin`.
- ¿BusyBox dentro o fuera tras la v0? Dentro ayuda a depurar; fuera cumple el
  objetivo «utilidades propias» y ahorra ~1 MiB.
- Persistencia: v0 vive en RAM; decidir cuándo entra `switch_root` a disco y
  qué pasa con `/etc` (overlay o copiar al disco).
