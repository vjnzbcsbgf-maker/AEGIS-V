# 04 — apk: rootfs Alpine con paquetes offline/online en QEMU

Rol 4/15. Fecha de la prueba: 2026-12-07 (host x86_64 Ubuntu, QEMU aarch64).
**Veredicto: sí, probado.** Con la minirootfs oficial de Alpine 3.25.0 como
base, `apk` lista e instala un paquete pequeño (`tree`) **sin red en el
guest** (QEMU aarch64 con `-nic none`, repo local dentro de la imagen), y el
mismo rootfs trae todo lo necesario para el modo online (repos HTTPS, llaves,
CA bundle) en cuanto el guest tenga NIC + DHCP + DNS. No se modificó
AEGIS-OS: todo se probó en `/tmp/aegis-apk/`.

## 1. Estado actual de AEGIS-OS (inspeccionado)

- `staging/rootfs-{x86_64,aarch64}/` (2,6 / 2,5 MB): solo `init` +
  `aegis-shell` + `aegis-utils` (Rust musl estáticos) + `busybox` estático de
  rescate. **No hay `apk`, ni musl dinámico, ni `/lib`, ni `/etc/apk/`**;
  `/sbin` está vacío. Tal cual, no puede instalar paquetes Alpine: casi todo
  paquete Alpine es dinámico contra `ld-musl-<arch>.so.1`.
- Inconsistencia a unificar antes de fijar repos: los artefactos y la ISO
  descargada son **Alpine 3.25.0** (kernel 7.3.8-r0 aarch64), pero
  `scripts/build.sh` fija `ALPINE_VERSION=3.24.4` / `ALPINE_BRANCH=v3.24`.
  Los repos de apk deben ser de la **misma rama** que la base (aquí `v3.25`).

## 2. Diseño recomendado: minirootfs oficial + overlay AEGIS

No copiar `apk` suelto: es dinámico y su cierre es grande. La minirootfs
oficial ya trae el conjunto coherente y firmado (16 paquetes instalados):
`alpine-baselayout`, `alpine-keys`, `alpine-release`, `apk-tools 3.0.11-r0`,
`libapk`, `busybox 1.38.0-r9` (+`busybox-binsh`, `ssl_client`), `musl 1.2.6-r7`,
`musl-utils`, `libcrypto3`/`libssl3 3.5.10-r0`, `zlib`, `scanelf`,
`ca-certificates-bundle`. Encima se pisa con el overlay AEGIS (`/init`,
`/bin/aegis-shell`, `/bin/aegis-utils` y sus symlinks), igual que hoy.

- `/sbin/apk` x86_64: 113 KiB, ELF dinámico, `PT_INTERP=/lib/ld-musl-x86_64.so.1`,
  `NEEDED: libapk.so.3.0.0, libz.so.1, libc.musl-x86_64.so.1`;
  `libapk` a su vez tira de `libcrypto.so.3` (**4,8 MB**, el grueso del coste).
- Alternativa descartada: `apk-tools-static` (un solo binario) instala
  5.484.336 B en x86_64 según el índice — más que el cierre dinámico útil, y
  aun así necesita llaves, db, world y musl para los paquetes instalados.
- Coste medido (aarch64, con `scripts/make-initramfs.py` de AEGIS-OS):
  initramfs actual 1.411.982 B → con minirootfs + aegis-shell/utils + repo
  local (índice + `tree`): **5.125.647 B**; sin el `APKINDEX.tar.gz`:
  4.586.163 B. Minirootfs desempaquetada: 8,4 MB (x86_64) / 8,5 MB (aarch64);
  tarball 3,6 / 3,9 MB. Es el precio de tener gestor de paquetes real;
  si se quiere imagen mínima, apk va en una variante "full", no en la base.

### Archivos que deben existir en el rootfs

```
/sbin/apk                      binario (de apk-tools)
/usr/lib/libapk.so.3.0.0       + libz, libcrypto3, libssl3 (cierre)
/lib/ld-musl-<arch>.so.1       loader musl (symlink a libc.musl-<arch>.so.1)
/etc/apk/arch                  "x86_64" | "aarch64"
/etc/apk/repositories          ver §3
/etc/apk/world                 paquetes pedidos (world); apk lo actualiza
/etc/apk/keys/*.rsa.pub        llaves Alpine (ver §4)
/etc/apk/protected_paths.d/    de alpine-baselayout
/etc/apk/cache -> /var/cache/apk   symlink que habilita la caché (ver §5)
/lib/apk/db/installed          db de instalados (+ scripts.tar.gz, triggers)
/var/cache/apk/                caché (índices y .apk descargados)
/etc/ssl/certs/ca-certificates.crt  para HTTPS online
/bin/sh -> /bin/busybox        scripts/triggers de paquetes lo necesitan
```

Ojo: los scripts y triggers de paquetes corren como root y asumen
`/etc/passwd`, `/etc/group`, `/bin/sh` y el layout de baselayout. Por eso la
base completa, no un cherry-pick de binarios.

## 3. Repositorios

Online (los que trae la minirootfs 3.25.0, rama fijada, nunca `edge`):

```
https://cdn.alpinelinux.org/v3.25/main
https://cdn.alpinelinux.org/v3.25/community
```

Offline: un repo local es un directorio; apk le añade `/<arch>/APKINDEX.tar.gz`:

```
/opt/apk-repo/main
```

con estructura en la imagen:

```
/opt/apk-repo/main/x86_64/APKINDEX.tar.gz
/opt/apk-repo/main/x86_64/tree-2.3.2-r0.apk
/opt/apk-repo/main/aarch64/APKINDEX.tar.gz
/opt/apk-repo/main/aarch64/tree-2.3.2-r0.apk
```

(una imagen por arquitectura: cada una lleva solo su subdirectorio).

Modo mixto probado: local + HTTPS en el mismo `repositories`. Sin red,
`apk add --network=no tree` funciona (rc=0), pero `apk update --network=no`
devuelve rc=2 (repos HTTPS no disponibles; ni `--force-missing-repositories`
lo deja en 0: rc=1). Recomendación: perfil offline = solo la línea local
(update rc=0), o aceptar ese rc en mixto. También se probó el tag
`@offline /opt/apk-repo/main` (`apk policy tree` lo muestra).

Limitación del índice oficial completo: lista 6.100 paquetes (x86_64 main)
aunque en la imagen solo estén precargados unos pocos; `apk search` mostrará
paquetes que offline no se pueden instalar. Alternativas: (a) precargar el
cierre completo de lo que se ofrezca y documentarlo, (b) generar un índice
propio del subconjunto (`apk index`) firmado con llave propia cuya pública
va en `/etc/apk/keys/` — catálogo honesto, pero hay que gestionar esa llave,
(c) sin índice: instalar `.apk` por ruta (§6), lo más pequeño.

## 4. Llaves y verificación

Vienen en la minirootfs (`alpine-keys 2.6-r0`) y son por arquitectura:

- x86_64: `alpine-devel@lists.alpinelinux.org-{4a6a0840,5261cecb,6165ee59}.rsa.pub`
- aarch64: `alpine-devel@lists.alpinelinux.org-{58199dcc,616ae350}.rsa.pub`

El `APKINDEX.tar.gz` oficial va firmado (`.SIGN.RSA...6165ee59` en x86_64,
`...616ae350` en aarch64: ambas llaves están en el rootfs) y cada `.apk`
también. En las pruebas **no hizo falta `--allow-untrusted` en ningún
momento**: `apk verify tree-2.3.2-r0.apk` → `OK`, e instalar desde el repo
local verificó firma contra `/etc/apk/keys/`. Nunca usar `--allow-untrusted`
en la imagen; si un paquete no verifica, es que la llave no corresponde.

## 5. Caché

- Sin symlink `/etc/apk/cache`, `/var/cache/apk` solo cachea índices.
  Con `ln -s /var/cache/apk /etc/apk/cache`, apk guarda también los `.apk`.
  La caché no debe vivir en tmpfs (lo dice `apk cache --help`).
- Probado: instalar un `.apk` suelto **sin** caché habilitada es rechazado
  ("non-repository package… would be lost on next reboot"); con la caché
  habilitada se instala y deja copia en
  `/var/cache/apk/tree-2.3.2-r0.8f056dae.apk` (+ fichero `installed`).
  La otra salida es `--force-non-repository`, solo si se sabe lo que se hace.
- Desde repo local, la caché quedó vacía (no hay descarga que cachear).
- Comandos: `apk cache download [pkgs]` (precargar), `apk cache sync`,
  `apk cache clean`, `apk cache purge`. Flags útiles de apk 3.0:
  `--network=no` (equivale al clásico sin-red), `--cache-dir DIR`,
  `--no-cache`/`--cache=no`, `-U`/`--update-cache`, `--simulate`/`-s`.

## 6. Pruebas realizadas (evidencia)

Descargas de `dl-cdn.alpinelinux.org`, verificadas contra su `.sha256`
oficial (`sha256sum -c` → OK en ambas):

| Archivo | SHA256 |
|---|---|
| `alpine-minirootfs-3.25.0-x86_64.tar.gz` | `2ca566adec81d9e0002c2a50366c3a139236bfc9b5763165fd02809613bab568` |
| `alpine-minirootfs-3.25.0-aarch64.tar.gz` | `d5b86450b26f7c28fd3a9384615e5b7054d1fb16addcabd8444478598dfb7672` |
| `v3.25/main/x86_64/tree-2.3.2-r0.apk` (32.382 B) | `d7298f278c844ccae2518aef3846bd103f1867cbd06b44f5d6a8de6222a21b54` |
| `v3.25/main/aarch64/tree-2.3.2-r0.apk` (33.001 B) | `09d1d345533cc9712092a4bc5de3dd1ebb93214cd7f8a1573c0fa8808982986d` |
| `v3.25/main/x86_64/APKINDEX.tar.gz` (527 KiB) | `37fc053648d077c44beaaf3bc22278682fa9c791eabe36d3c0dd16fce40c0aaa` |
| `v3.25/main/aarch64/APKINDEX.tar.gz` (528 KiB) | `e35bba8d209f28d517ca8b4e991c282d2d7d9c05a30a11d9203cdd039bcd6191` |

`tree 2.3.2-r0` se eligió por pequeño y depender solo de
`so:libc.musl-<arch>.so.1`, ya instalada en la base.

### 6.1 QEMU aarch64, sin NIC (prueba principal)

Rootfs de prueba en `/tmp`: minirootfs aarch64 + aegis-shell/utils + repo
local con índice y `tree`, `repositories` = solo `/opt/apk-repo/main`,
`/init` de prueba (script busybox que monta proc/sys/dev, corre apk y apaga;
en producción el `/init` sigue siendo el Rust de AEGIS). Kernel: el
`artifacts/aarch64/vmlinuz-virt` existente (7.3.8-0-virt).

```sh
qemu-system-aarch64 -machine virt -cpu cortex-a57 -accel tcg -m 512M -smp 1 \
  -nic none \
  -kernel artifacts/aarch64/vmlinuz-virt \
  -initrd /tmp/aegis-apk/initramfs-apk.cpio.gz \
  -append 'console=ttyAMA0 panic=-1 rdinit=/init loglevel=3' \
  -display none -monitor none -serial stdio -no-reboot
```

Salida del guest (solo existe `lo`, DOWN):

```
apk-tools 3.0.11-r0, compiled for aarch64.
v3.25.0-82-gf9da859990d [/opt/apk-repo/main]
OK: 6122 distinct packages available
tree-2.3.2-r0                                  <- apk search -e tree
tree-2.3.2-r0 aarch64 {tree} (GPL-2.0-or-later) <- apk list --available tree
(1/1) Installing tree (2.3.2-r0)
Executing busybox-1.38.0-r9.trigger
OK: 8500 KiB in 17 packages
tree v2.3.2 © 1996 - 2026 by Steve Baker, ...   <- /usr/bin/tree --version
tree-2.3.2-r0 aarch64 {tree} (GPL-2.0-or-later) [installed]
```

### 6.2 chroot x86_64 sin red (`unshare -n`, solo `lo` DOWN)

Mismo procedimiento en nativo: `apk update --network=no` →
`OK: 6100 distinct packages available`; `apk add --network=no tree` →
instalado, `tree` en `/etc/apk/world`, binario ejecutado. También probados:
instalación directa `apk add --network=no /opt/tree-2.3.2-r0.apk` (con caché
habilitada; sin ella, rechazada, ver §5) y repos mixtos (§3).

### 6.3 Online: no probado en guest (y por qué)

En el chroot del host, `apk update` contra HTTPS falló con
`DNS: transient error`: esta VM solo sale por un proxy del host y el
resolver de musl dentro del chroot no lo atraviesa (aunque `nslookup`
resuelve y apk soporta `https_proxy`). Es una limitación del entorno de
prueba, no del diseño: el rootfs trae repos HTTPS, llaves, CA bundle y
`ssl_client`. Para el guest online hace falta, además de apk: NIC
(virtio-net en QEMU) con su driver en el kernel/modloop, `ip`/`udhcpc`
(applets presentes en el busybox de la minirootfs), ruta por defecto,
`/etc/resolv.conf` y hora razonable (validación TLS). Eso es del rol de red;
con eso, `apk update && apk add <pkg>` es el camino estándar de Alpine.

## 7. Comandos exactos

### Construir el rootfs con apk (host, por arquitectura)

```sh
ARCH=x86_64   # o aarch64
VER=3.25.0; BRANCH=v3.25
curl -fLO https://dl-cdn.alpinelinux.org/alpine/$BRANCH/releases/$ARCH/alpine-minirootfs-$VER-$ARCH.tar.gz
curl -fLO https://dl-cdn.alpinelinux.org/alpine/$BRANCH/releases/$ARCH/alpine-minirootfs-$VER-$ARCH.tar.gz.sha256
sha256sum -c alpine-minirootfs-$VER-$ARCH.tar.gz.sha256   # debe decir OK
mkdir rootfs && tar -xzf alpine-minirootfs-$VER-$ARCH.tar.gz -C rootfs
# overlay AEGIS encima (init Rust, shell, utils, symlinks, os-release)
cp aegis-init rootfs/init && chmod 755 rootfs/init
cp aegis-shell aegis-utils rootfs/bin/
mkdir -p rootfs/var/cache/apk
ln -s /var/cache/apk rootfs/etc/apk/cache
```

### Precargar paquetes offline (host con red, misma arch o chroot Alpine)

```sh
# índice oficial firmado + .apk del cierre de dependencias
mkdir -p rootfs/opt/apk-repo/main/$ARCH
curl -fL -o rootfs/opt/apk-repo/main/$ARCH/APKINDEX.tar.gz \
  https://dl-cdn.alpinelinux.org/alpine/$BRANCH/main/$ARCH/APKINDEX.tar.gz
# dentro de un chroot/contenedor Alpine de esa arch, con repos online:
apk update
apk fetch --recursive --output /opt/apk-repo/main/$ARCH tree   # tree + deps
printf '/opt/apk-repo/main\n' > rootfs/etc/apk/repositories   # perfil offline
# empaquetar con la herramienta existente de AEGIS-OS:
python3 scripts/make-initramfs.py rootfs -o initramfs.cpio.gz
```

(`apk fetch --recursive` descarga el cierre; para paquetes de `community`
repetir con `.../community/$ARCH/` y añadir la línea
`/opt/apk-repo/community` a `repositories`.)

### En el guest

```sh
apk --version
apk update --network=no          # offline: lee el índice local
apk search -e tree               # listar/buscar en el catálogo
apk list --available tree
apk list --installed
apk add --network=no tree        # instalar offline desde el repo local
apk add --network=no /opt/tree-2.3.2-r0.apk   # o .apk suelto (con caché)
apk del tree
# online (con red en el guest y repos HTTPS en /etc/apk/repositories):
apk update && apk add tree
```

## 8. Persistencia: el límite importante

Hoy AEGIS-OS arranca de initramfs: la raíz es RAM. `apk add` funciona pero
**se pierde al reiniciar** (world, db y ficheros instalados viven en RAM).
Opciones, en orden de recomendación:

1. **Rootfs en disco** (imagen ext4 en virtio-blk para QEMU / partición en
   hardware): apk se comporta como en una Alpine instalada; la caché en
   `/var/cache/apk` persiste. Requiere driver virtio-blk + ext4 en el kernel
   (verificar en linux-virt, rol kernel) y un init que monte y haga pivot.
2. **Diskless con overlay** (estilo Alpine `lbu`/apkovl): caché de apk y
   `/etc/apk/world` en un medio persistente; al arrancar,
   `apk add --network=no` reinstala desde la caché. Más piezas móviles.
3. **Solo sesión RAM** (lo probado): válido para probar paquetes en QEMU,
   no para un sistema que crece.

## 9. Limitaciones duras

- **ISA AEGIS-V: apk no corre ahí.** `/sbin/apk` y todo paquete Alpine son
  ELF x86_64 o aarch64 contra musl/Linux (syscalls Linux, `PT_INTERP`
  musl). La ISA de bytecode AEGIS-V (14 opcodes, sin syscalls ni I/O) no
  puede ejecutarlos, ni traducirlos sin un emulador Linux completo. apk es
  para el sistema Linux (AEGIS-OS / AEGIS-LINUX en QEMU x86_64/aarch64 y la
  Uno Q), no para dentro de la MicroVM AEGIS-V. Lo mismo aplica a cualquier
  binario de los repos: instalar un paquete x86_64 en rootfs aarch64 (o al
  revés) no funciona; `/etc/apk/arch` y el subdirectorio del repo deben
  coincidir con la arquitectura del guest.
- Sin red en el guest solo se instala lo precargado (con su cierre de
  dependencias); el índice completo lista más de lo instalable (§3).
- Los paquetes con scripts asumen baselayout/OpenRC en algunos casos
  (servicios): instalar ≠ servicio corriendo; AEGIS no tiene OpenRC.
- Tamaño: +~3,7 MB de initramfs gz frente a la imagen actual (§2).
- x86_64 no se probó en QEMU en esta VM (no hay `qemu-system-x86_64`
  instalado); se probó en chroot nativo sin red y el layout es idéntico al
  de aarch64, que sí se probó en QEMU. Repetir en QEMU x86_64 cuando el
  binario esté disponible.
- Online en guest pendiente de red (NIC/DHCP/DNS/hora), §6.3.
