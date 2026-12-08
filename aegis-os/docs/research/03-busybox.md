# 03 — BusyBox como respaldo (busybox-static de Alpine)

Fecha de verificación: 2026-12-07 (índice oficial + HEAD; **no** se descargó el binario).
Contexto AEGIS-OS: Alpine mínimo bare-metal, arranque rápido, `init` y shell
principal en Rust estático (musl). BusyBox solo como respaldo/herramientas.

## Recomendación (resumen)

**Sí, incluir `busybox-static`, pero solo como rescate, fuera del camino de
arranque y fuera del PATH principal.**

- Instalar un único archivo, p. ej. `/bin/busybox.static` (así lo trae el
  paquete) o `/usr/lib/aegis/rescue/busybox`, modo `0755`, **sin SUID**.
- **No** ejecutar `busybox --install -s /bin`: crearía ~cientos de symlinks
  que sombrean las utilidades Rust, invitan a scripts que dependan de BusyBox
  y convierten el respaldo en el userland real.
- Invocación explícita: `busybox.static sh`, `busybox.static mount …`,
  o symlinks limitados dentro de un directorio de rescate (`/rescue/bin`)
  que solo se antepone al PATH en modo recuperación.
- El `init`/shell Rust no debe depender de él en el arranque normal. Si Rust
  falla (rootfs no monta, red caída, shell rota), BusyBox da un entorno
  completo y probado para diagnosticar y reparar.
- Coste: ~1,0 MiB instalado, ~0,62 MiB comprimido, **cero coste de arranque**
  si no se ejecuta (ver §5). Es demasiado barato para justificar reescribir
  un rescate equivalente en Rust ahora.

## 1. Paquete oficial: versión, tamaño, URL, checksum

Fuente: `APKINDEX.tar.gz` oficial de `dl-cdn.alpinelinux.org` (rama `main`)
y `HEAD` sobre el `.apk`. A la fecha, `latest-stable` apunta a **v3.25**
(la rama más nueva del índice) con BusyBox **1.38.0-r9**. Para builds
reproducibles hay que **fijar rama+versión** (`v3.25` / `1.38.0-r9`), nunca
`latest-stable`, que se mueve.

| Rama / arch | Paquete | `.apk` (S) | Instalado (I) | Dependencias |
|---|---|---:|---:|---|
| v3.25 x86_64 | busybox-static 1.38.0-r9 | 647.347 B (632 KiB) | 1.046.880 B (0,998 MiB) | ninguna |
| v3.25 aarch64 | busybox-static 1.38.0-r9 | 665.986 B (650 KiB) | 1.116.400 B (1,065 MiB) | ninguna |
| v3.25 x86_64 | busybox 1.38.0-r9 (dinámico) | 510.120 B (498 KiB) | 821.732 B (802 KiB) | `so:libc.musl-x86_64.so.1` |
| v3.23 x86_64 | busybox-static 1.37.0-r31 | 640.418 B | 1.034.600 B | ninguna |
| v3.23 aarch64 | busybox-static 1.37.0-r31 | 658.853 B | 1.116.408 B | ninguna |

URLs (verificadas con HEAD, `Content-Length` = campo `S` del índice):

```
https://dl-cdn.alpinelinux.org/alpine/v3.25/main/x86_64/busybox-static-1.38.0-r9.apk
https://dl-cdn.alpinelinux.org/alpine/v3.25/main/aarch64/busybox-static-1.38.0-r9.apk
```

Checksums del índice (`C:` de APKINDEX, v3.25):

| Arch | `C:` (apk) | SHA-1 hex equivalente |
|---|---|---|
| x86_64 | `Q1zhdIKBldWPQ/XQv8O9lUctFNMD4=` | `ce174828195d58f43f5d0bfc3bd95472d14d303e` |
| aarch64 | `Q1qzN31nFMsygkvgHLgYpcq7fCj8o=` | `ab3377d6714cb32824be01cb818a5cabb7c28fca` |

Ojo con el formato: en apk v2, `C:` es `Q1` + base64 del **SHA-1 del stream
gzip de control** del paquete, no el hash del archivo `.apk` completo. Por
tanto `sha1sum busybox-static-*.apk` **no** debe coincidir con ese valor y
no sirve para verificarlo a mano. La verificación correcta es dejar que
`apk` valide firma+checksum con las claves de Alpine
(`apk fetch`/`apk add` con `/etc/apk/keys`), o verificar la firma RSA del
paquete. Como defensa extra, el script de build de AEGIS-OS debería, tras la
primera descarga verificada por apk, calcular y **fijar el SHA-256 del
`.apk`** en un lockfile propio; ese SHA-256 no se incluye aquí porque en
esta investigación no se descargó el binario.

Datos del origen (APKINDEX/APKBUILD de aports, rama 3.25-stable):
licencia `GPL-2.0-only`, mantenedor Sören Tempel, commit de aports
`670c4c332e98ff2e88db95867c088c82161d1cf5`, build 2026-12-01.

### Qué contiene exactamente

Según el `APKBUILD` oficial, el subpaquete `busybox-static` instala **un
solo archivo**: `/bin/busybox.static` (0755). Sin symlinks, sin scripts de
instalación, sin triggers, sin dependencias. Es la misma configuración
(`busyboxconfig`) que el BusyBox dinámico, recompilada con
`CONFIG_STATIC=y`, sin PIE y con `CONFIG_SSL_CLIENT=y` interno (para que
`wget` HTTPS funcione sin `ssl_client` externo ni libssl).

Esto encaja perfecto con el rol de respaldo: no arrastra musl dinámico
(el `init`/shell Rust ya van estáticos, así que no hace falta libc en el
rootfs solo por BusyBox), no contamina el sistema y se puede borrar sin
romper nada.

El BusyBox **dinámico** ahorraría ~220 KiB instalados en x86_64, pero exige
`libc.musl-*.so.1` presente y funcional: justo lo que puede estar roto en
el escenario de rescate. No compensa.

## 2. Applets útiles mínimos

La config de Alpine es amplia (~700 opciones `=y`; BusyBox completo tipo
"desktop"), así que el binario estático trae prácticamente todo lo que un
rescate necesita. Verificado contra `busyboxconfig` de aports 3.25
(`CONFIG_<APPLET>=y`):

**Imprescindibles para rescate (confirmados):**

- Shell: `ash` (`sh` es ash; con job control, alias, `test`, `echo`,
  `printf` internos). Es la red de seguridad si la shell Rust no arranca.
- Archivos: `ls cat cp mv rm mkdir rmdir ln chmod chown touch head tail
  readlink realpath stat wc sort uniq cut tr tee dd sync`
- Texto/búsqueda: `grep egrep fgrep sed awk find xargs vi`
- Archivo/compresión: `tar gzip gunzip unzip cpio`
- Sistema: `mount umount` (con loop), `ps kill killall top df du free
  uname hostname date sleep dmesg env printenv pwd id whoami`
- Arranque/dispositivos: `init getty login su mdev switch_root pivot_root
  chroot insmod rmmod lsmod modprobe depmod mknod mkfifo losetup blockdev`
- Disco: `fdisk blkid fsck mkfs.vfat mkswap swapon swapoff hwclock`
- Red: `ip ifconfig route ping ping6 netstat udhcpc wget nslookup
  traceroute` (+ `wget` HTTPS vía ssl_client interno)
- Servicios mínimos: `syslogd klogd crond crontab reboot poweroff halt`

Si algún día se compila un BusyBox propio recortado, la lista mínima a
conservar sería: `ash ls cat echo mount umount cp mv rm mkdir ln chmod
head tail grep sed find tar gzip cpio ps kill df du dmesg vi ip udhcpc
ping wget modprobe mdev switch_root blkid fsck dd sync reboot poweroff`.
Pero recortar la config oficial ahorra solo unos cientos de KiB a cambio de
mantener un fork de config y perder applets justo cuando hacen falta en un
rescate; no se recomienda para la v1.

Precaución SUID: la config trae `FEATURE_SUID=y` (applets como `su`,
`passwd`, `mount`, `ping`). Eso solo es peligroso si el binario se instala
con bit SUID/SGID. Mantener `0755` root:root, nunca `4755`, y no copiar el
`bbsuid` del paquete dinámico. Como rescate ejecutado por root en consola,
no necesita privilegios extra.

## 3. ¿Lo reemplazan las utilidades en Rust?

Parcialmente, y esa es la división correcta:

**Rust sí debe cubrir el camino normal** (ya es el plan): `init`, shell
principal y builtins/comandos cotidianos (`cd pwd echo ls cat …`) dentro de
la shell Rust o como multicall propio. Eso da la UX de AEGIS-OS, mensajes
propios y superficie de ataque en Rust. Esos comandos simples son fáciles
de hacer bien.

**Rust no reemplaza hoy el rescate completo**, por coste/riesgo:

- Lo difícil no es `ls`/`cat`: es un shell POSIX (`ash`) compatible con
  scripts, `vi`, `grep/sed/awk/find`, `tar/cpio/gzip`, `ip/udhcpc`,
  `modprobe/mdev`, `fdisk/fsck/blkid`, `wget` HTTPS. Reescribir eso con
  calidad de rescate son meses y muchos casos borde (justo los que aparecen
  cuando el sistema está roto).
- La alternativa Rust ya hecha, uutils/coreutils, es un multicall de
  ~8–14 MiB según la medición — un orden de magnitud más que BusyBox —
  y solo cubre coreutils: no trae shell, `mount`, `ip`, `udhcpc`, `vi` ni
  herramientas de disco. No sirve como sustituto de rescate y arruina el
  presupuesto de tamaño.
- Un multicall Rust propio y mínimo (solo comandos cotidianos, sin
  dependencias pesadas, `opt-level=z`, strip, musl estático) sí puede
  mantenerse en cientos de KiB, pero seguirá sin cubrir el rescate.

Conclusión: BusyBox-static como paracaídas (~1 MiB) + Rust como producto.
Retirarlo solo tendría sentido cuando exista una shell+utilidades Rust que
pasen una checklist de rescate probada en VM y bare-metal (montar rootfs,
red por DHCP, editar archivos, descomprimir, cargar módulos, reparar
disco); el ahorro sería ~1 MiB, así que el listón debe ser alto.

## 4. Licencia

BusyBox es `GPL-2.0-only`. Incluir el binario sin modificar en una imagen
de AEGIS-OS es el uso normal (Alpine lo distribuye así), pero al
redistribuir la imagen hay que cumplir la GPL: conservar avisos de licencia
y ofrecer el código fuente correspondiente (BusyBox 1.38.0 + parches y
config de Alpine aports). Guardar en el repo las referencias exactas
(versión, commit de aports, URL del `.apk`) facilita cumplirlo. Esto no
sustituye asesoría legal si AEGIS-OS se distribuye comercialmente.

## 5. Impacto en tamaño y arranque

- **Tamaño de imagen**: +647 KiB comprimidos (x86_64) en el artefacto de
  descarga; en initramfs comprimido (gzip/xz/zstd) el incremento será de
  ese orden (~0,6 MiB), y +1,0 MiB si el rootfs va sin comprimir o se
  descomprime a tmpfs (RAM). En aarch64, +650 KiB / +1,07 MiB.
- **Arranque**: nulo si el `init` Rust no lo ejecuta. No hay daemon, ni
  triggers, ni symlinks que crear, ni librerías que resolver. El único
  coste es leer/descomprimir ~0,6 MiB más de initramfs/imagen, despreciable
  frente a kernel+firmware (no medido aquí; debe confirmarse en la
  medición de arranque, pero no puede dominar).
- **RAM en reposo**: cero (páginas bajo demanda; no residente si no corre).
  Al ejecutarlo, `ash` y los applets son de los más ligeros que existen.
- **Riesgo de dependencia encubierta**: el riesgo real no es técnico, es de
  proceso: que scripts de arranque acaben llamando a `busybox.static …`
  "temporalmente". Mitigación: fuera del PATH por defecto, y una regla de
  revisión/CI que prohíba referencias a `busybox` fuera del modo rescate.

## 6. Cómo incluirlo (cuando se construya la imagen)

1. Fijar `ALPINE_BRANCH=v3.25`, `BUSYBOX_STATIC=1.38.0-r9` por arquitectura
   en el lockfile de la imagen (no `latest-stable`).
2. Descargar el `.apk` de la URL de §1 y verificarlo con apk/claves de
   Alpine (firma + `C:` del índice); registrar el SHA-256 del `.apk`.
3. Extraer solo `bin/busybox.static` al rootfs como `0755` root:root,
   sin SUID, sin `--install`, sin symlinks en `/bin` ni `/usr/bin`.
4. Modo rescate del init Rust: si el arranque normal falla o se pide por
   cmdline (p. ej. `aegis.rescue=1`), montar proc/sys/dev y ejecutar
   `busybox.static sh` en consola; opcionalmente crear symlinks de applets
   en `/rescue/bin` solo en ese momento.
5. Actualizarlo con la rama de Alpine (parches de seguridad llegan como
   `-rN` nuevos): subir versión+checksum en el lockfile, no a mano en la
   imagen.

## Fuentes

- Índice oficial Alpine: `https://dl-cdn.alpinelinux.org/alpine/v3.25/main/x86_64/APKINDEX.tar.gz`
  (y `aarch64`, `v3.23` para comparación), campos `S/I/C/V/D`.
- HEAD sobre los `.apk` de §1 (`Content-Length` coincide con `S`).
- aports 3.25-stable: `main/busybox/APKBUILD` y `main/busybox/busyboxconfig`
  (gitlab.alpinelinux.org/alpine/aports).
- Formato del checksum apk: wiki de Alpine, "Apk spec" (campo `C:`).
- Tamaño uutils: mediciones públicas del multicall coreutils (~8–14 MiB).
