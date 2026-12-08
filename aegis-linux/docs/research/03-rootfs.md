# 03 — Rootfs raíz Alpine mínimo (apk + init/shell Rust, CPU/RAM dinámicos)

Rol 3/15. Alcance: diseño del rootfs raíz de AEGIS-LINUX a partir de lo
observado en `~/workspace/projects/AEGIS-OS`. No se ejecutó ningún build;
los tamaños marcados «medido» salen del disco, los marcados «estimación»
hay que confirmarlos al ensamblar.

## 1. Estado real observado en AEGIS-OS (2026-12-07)

Lo que hoy existe **no es un rootfs Alpine**: es un initramfs hecho a mano
que vive entero en RAM. Sin apk, sin loader musl, sin `/lib`, sin red,
sin persistencia.

| Pieza | Ruta | Tamaño medido |
|---|---|---:|
| rootfs staging x86_64 (desempaquetado, `du -sb`) | `AEGIS-OS/staging/rootfs-x86_64/` | 2.573.176 B |
| rootfs staging aarch64 (desempaquetado) | `AEGIS-OS/staging/rootfs-aarch64/` | 2.464.384 B |
| initramfs x86_64 | `AEGIS-OS/artifacts/x86_64/initramfs.cpio.gz` | 1.423.949 B (2.578.432 B sin comprimir) |
| initramfs aarch64 | `AEGIS-OS/artifacts/aarch64/initramfs.cpio.gz` | 1.411.982 B (2.469.376 B sin comprimir) |
| `/init` Rust musl estático | `staging/rootfs-x86_64/init` | 500.400 B (aarch64: 439.616 B) |
| `/bin/aegis-shell` Rust | `staging/rootfs-x86_64/bin/aegis-shell` | 520.952 B (aarch64: 461.704 B) |
| `/bin/aegis-utils` Rust multicall | `staging/rootfs-x86_64/bin/aegis-utils` | 504.560 B (aarch64: 446.280 B) |
| `/bin/busybox` estático (rescate) | `staging/rootfs-x86_64/bin/busybox` | 1.046.880 B (aarch64: 1.116.400 B) |
| kernel `vmlinuz-virt` x86_64 | `AEGIS-OS/artifacts/x86_64/` | 13.505.024 B |
| kernel `vmlinuz-virt` aarch64 | `AEGIS-OS/artifacts/aarch64/` | 11.076.096 B |
| ISO híbrida x86_64 | `AEGIS-OS/artifacts/x86_64/aegis-os.iso` | 26.806.272 B |
| ISO Alpine virt 3.25.0 x86_64 (descarga) | `AEGIS-OS/downloads/alpine-virt-3.25.0-x86_64.iso` | 71.303.168 B |
| apk `linux-virt` aarch64 (descarga, con módulos) | `AEGIS-OS/downloads/linux-virt-7.3.8-r0-aarch64.apk` | 43.258.262 B |

Contenido completo del rootfs actual (idéntico en ambas arch): `/init`,
`/bin/{aegis-shell,aegis-utils,busybox}` + 12 symlinks de applets a
`aegis-utils` (`cat df dmesg echo free hostname ls mount ps umount uname
uptime`) + `sh -> /bin/busybox`, `/etc/{passwd,group,shadow,hostname,
os-release}` (240 B en total) y directorios vacíos `dev mnt proc root run
sbin sys tmp usr/bin`. Los 4 binarios son ELF static-pie musl stripped
(`file`), sin `PT_INTERP`: por eso funciona sin libc compartida.

Hechos que condicionan el diseño:

- **`aegis-init` ya es un PID 1 capaz** (`staging/crates/aegis-init/src/main.rs`,
  650 líneas, cero dependencias): monta devtmpfs/proc/sysfs/devpts/tmpfs
  (`/run`, `/tmp`, `/dev/shm`) y cgroup2, fija hostname, lanza
  `/bin/aegis-shell` en sesión propia sobre `/dev/console`, la relanza si
  sale, reap de zombies, apagado limpio. No necesita OpenRC.
- **En el host no hay `apk`** (ni `mksquashfs`, `qemu-img`, `xorriso`,
  comprobado); sí hay `/usr/sbin/mkfs.ext4`. El bootstrap no puede ser
  `apk add --root` sin conseguir antes un apk estático.
- **Inconsistencia de versión a resolver**: los artefactos/descargas son
  Alpine **3.25** (ISO 3.25.0, kernel aarch64 7.3.8-r0), pero
  `AEGIS-OS/scripts/build.sh` fija Alpine **3.24.4** con sus SHA256.
  AEGIS-LINUX debe fijar una sola rama (recomendado: la de los artefactos
  que ya arrancan, v3.25) y pinear minirootfs + repos a esa rama.
- El doc previo `AEGIS-OS/docs/research/15-rootfs.md` ya diseñó una
  rootfs Alpine con OpenRC; este diseño lo sustituye en un punto clave:
  **sin OpenRC**, el init Rust hace de PID 1 también en la raíz real.

## 2. Decisión de arquitectura

Tres formas de tener «raíz Alpine con apk», en orden de recomendación:

1. **Disco ext4 rw (recomendada)**: imagen de disco dispersa (sparse) con
   el rootfs Alpine completo; un initramfs mínimo (el actual, 1,42 MB)
   monta la raíz y hace `switch_root` a `/sbin/aegis-init`. apk instala
   de verdad y persiste entre arranques. Es la única opción donde
   `apk add` se comporta como en una Alpine normal.
2. **squashfs ro + overlay tmpfs**: raíz inmutable estilo live; apk
   funciona pero lo instalado muere al apagar (salvo overlay en disco).
   Útil como variante «rescate/demo», no como raíz principal. Además
   `mksquashfs` no está en el host.
3. **Todo en initramfs** (diskless estilo Alpine): meter apk+musl en el
   cpio. Crece a ~6–9 MB comprimidos (estimación), consume RAM
   permanente y lo instalado se pierde. Solo si no hay disco virtual.

Se asume disco virtual (virtio-blk o similar; confirmar con el rol de
kernel/emulador que los drivers van built-in o en el initramfs, porque
sin ellos no se llega a la raíz).

## 3. Paquetes base (apk)

Mínimo para que apk sea funcional de verdad, nada más:

| Paquete | Para qué | Nota |
|---|---|---|
| `alpine-baselayout` | estructura `/etc`, passwd/group, directorios | el overlay propio pisa hostname/os-release |
| `musl` | libc + loader `/lib/ld-musl-*.so.1` | lo exige todo binario Alpine dinámico |
| `busybox` (dinámico) | `sh` de rescate, `udhcpc`, applets no cubiertos | sustituye al estático de 1.046.880 B en la raíz; el estático se queda solo en el initramfs |
| `apk-tools` | `/sbin/apk` + `/lib/apk/db` | con sus deps (libcrypto3/libssl3) para repos https |
| `alpine-keys` | claves de firma de paquetes | sin esto apk no verifica nada |
| `ca-certificates-bundle` | TLS para repos https | si se acepta http firmado, puede salir; recomendado dentro |

Fuera por defecto: `openrc` (PID 1 es Rust), `alpine-conf`, kernel y
firmware (fuera del rootfs; ver §7), `bash`, editores, man-pages,
locales, tzdata, `busybox-suid` (nada de setuid propio; si un día se
quiere `su`/`mount` de usuario, ese paquete ya viene auditado).

Repos fijados por rama, nunca `edge`:

```
# /etc/apk/repositories
https://dl-cdn.alpinelinux.org/alpine/v3.25/main
# https://dl-cdn.alpinelinux.org/alpine/v3.25/community   (opt-in)
```

`/etc/apk/world` debe listar solo los paquetes de arriba: es el contrato
de qué es «base» y qué añadió el usuario con `apk add`.

## 4. Estructura del rootfs

Layout clásico Alpine (sin usr-merge, para no pelear con apk):

```
/
├── bin/            aegis-shell, aegis-utils (+12 symlinks), busybox, sh -> busybox
├── sbin/           aegis-init (PID 1), apk, init -> aegis-init
├── lib/            ld-musl-*.so.1, libc.musl-*.so.1, libcrypto/libssl (deps apk)
│   └── apk/db/     base de datos de paquetes (imprescindible para apk)
├── usr/bin/        lo que instale apk (vacío de fábrica salvo deps)
├── usr/lib/        librerías de paquetes
├── usr/share/      mínimo: sin man/locale/doc de fábrica
├── etc/
│   ├── passwd group shadow(0600) hostname os-release hosts fstab
│   ├── resolv.conf        placeholder; lo escribe udhcpc si hay red
│   ├── apk/repositories, apk/world, apk/keys/
│   └── ssl/certs/         ca-certificates-bundle
├── dev/ proc/ sys/        puntos de montaje (devtmpfs/proc/sysfs)
├── run/                   tmpfs 0755 (tamaño dinámico, §6)
├── tmp/                   tmpfs 1777 (tamaño dinámico, §6)
├── var/cache/apk/         vacío; apk con --no-cache por defecto
├── var/log/ var/lib/      estado mínimo
├── root/                  0700
└── home/                  vacío hasta crear usuarios
```

Reglas:

- Los binarios Rust (`/init` del initramfs, `/sbin/aegis-init`,
  `/bin/aegis-shell`, `/bin/aegis-utils`) son **overlay propio, no
  paquetes apk**: `apk upgrade` no los toca ni los borra. Contrapartida:
  actualizarlos es re-ensamblar la imagen (o un futuro `aegis-*.apk`
  propio firmado; fuera de alcance v1).
- Ojo con `alpine-baselayout`: al actualizarse puede dejar
  `.apk-new` sobre `/etc/hostname`/`os-release` pisados por el overlay.
  Es el comportamiento estándar de apk (protege ficheros modificados);
  documentarlo, no luchar contra él.
- Permisos: todo root:root 0755/0644 salvo `shadow` 0600, `/root` 0700,
  `/tmp` 1777. Ningún setuid.
- `/etc/passwd`: root con shell `/bin/aegis-shell` (como hoy:
  `root:x:0:0:root:/root:/bin/aegis-shell`), shadow bloqueado (`!`).

## 5. Integración init/shell Rust

- **Etapa 1 (initramfs, se reutiliza tal cual)**: `/init` Rust monta
  devtmpfs/proc/sys, localiza la raíz (cmdline `root=` o etiqueta de
  filesystem), la monta en `/newroot`, mueve proc/sys/dev y
  `switch_root` ejecutando `/sbin/aegis-init`. Hoy el init **no** hace
  switch_root (vive en RAM): es la única pieza nueva que necesita.
  Si la raíz no aparece en N segundos → shell de rescate del initramfs
  (BusyBox estático ya incluido), nunca panic silencioso.
- **Etapa 2 (raíz Alpine)**: el mismo binario como PID 1 remonta
  proc/sys/dev/run/tmp, hostname, tareas de primer arranque (§6) y
  lanza `/bin/aegis-shell` con respawn, igual que hoy. `init=/sbin/aegis-init`
  en cmdline o symlink `/sbin/init -> aegis-init` para arranque directo
  sin initramfs cuando el kernel lleve los drivers built-in.
- **Red opt-in**: sin red, apk solo puede instalar desde caché local.
  Si hay NIC, `aegis-init` (o un builtin `net up` de la shell) lanza
  `udhcpc` de BusyBox sobre la primera interfaz y escribe
  `/etc/resolv.conf`. Nada de servicios escuchando por defecto: consola
  root sin login + red expuesta = compromiso total; la red es para
  salir (apk), no para entrar.
- La shell no cambia: prompt `aegis#`, externos por `$PATH`
  (`/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin`, ya
  fijado en el init actual), así `apk` se invoca como comando externo
  sin tocar la shell.

## 6. CPU/RAM dinámicos: una imagen, cualquier tamaño de guest

Principio: **nada de CPU ni RAM se hornea en la imagen**. La misma
imagen arranca con 1 vCPU/128 MiB o con 16 vCPU/16 GiB; todo se lee en
runtime de `/proc` y `/sys`, que el kernel ya rellena según el guest.

| Recurso | Fuente en runtime | Uso |
|---|---|---|
| RAM total | `/proc/meminfo` `MemTotal` | dimensionar tmpfs y zram (abajo) |
| CPUs online | `/sys/devices/system/cpu/online`, `nproc` vía `sched_getaffinity` | banner, `MAKEFLAGS=-j$(nproc)` si se compila, paralelismo de herramientas |
| Disco raíz | tamaño del bloque vs. filesystem | crecer el ext4 al primer arranque si el disco es mayor que la imagen |

Dimensionado de tmpfs como **porcentaje con suelo y techo**, calculado
por `aegis-init` al montar (hoy monta sin `size=`, es decir 50% de RAM
por defecto en cada tmpfs: con poca RAM eso sobrecompromete):

| Montaje | Regla propuesta |
|---|---|
| `/run` | 10% RAM, mín 8 MiB, máx 256 MiB |
| `/tmp` | 25% RAM, mín 16 MiB, máx 2 GiB |
| `/dev/shm` | 25% RAM, máx 1 GiB |

- **Swap**: sin partición swap. Opcional zram si RAM ≤ 2 GiB (50% de RAM,
  compresión del kernel): cuesta un módulo/built-in y un paso en init;
  decidir con el rol de kernel. Con RAM holgada, ni eso.
- **Hotplug**: devtmpfs crea nodos solo; CPU/memoria en caliente las
  gestiona el kernel. `aegis-utils free/ps` ya leen `/proc` en cada
  invocación, así que reflejan el tamaño actual sin reiniciar. No hace
  falta udev/mdev para esto.
- **Crecimiento de disco**: imagen ext4 inicial pequeña y sparse; si el
  disco virtual se agranda, al primer arranque `resize2fs` online
  (ext4 lo soporta montado). Requiere el binario: o se incluye
  `e2fsprogs` en la base (rompe el mínimo) o el resize lo hace la
  etapa 1 desde el initramfs antes de montar rw — **recomendado esto
  último**, mantiene la raíz mínima. Si no se implementa, el usuario
  recrea la imagen con el tamaño deseado: documentarlo como limitación.
- Mínimos de guest: **128 MiB RAM / 1 vCPU** para arrancar a shell;
  **256 MiB** recomendados si se va a usar `apk add` (descomprimir
  paquetes en tmpfs + db). Sin techo práctico.

## 7. Tamaño objetivo

Presupuesto con lo medido y lo estimado, por arquitectura:

| Pieza | x86_64 | Origen |
|---|---:|---|
| Base Alpine mínima (baselayout+musl+busybox+apk-tools+keys+CA+deps) | 8–12 MiB desempaquetada | estimación (doc 15 previo); a medir |
| Rust propio (init+shell+utils) | 1.525.912 B | **medido** (500.400+520.952+504.560) |
| BusyBox estático en raíz | 0 (solo initramfs) | ahorra 1.046.880 B medidos |
| Módulos del kernel en raíz | 0 de fábrica | el apk `linux-virt` aarch64 pesa 43.258.262 B **medido**: meterlo entero destruye el presupuesto; solo subconjunto si el rol kernel lo exige |
| **Rootfs total desempaquetado** | **≤ 16 MiB objetivo** | sin kernel ni módulos |
| Imagen ext4 inicial | 64 MiB sparse (crece con el disco, §6) | hueco para `apk add` sin re-imagen |
| Rootfs comprimido (tar.gz/zst) | ≤ 6 MiB objetivo | estimación |
| Initramfs etapa 1 | 1.423.949 B | **medido**, se reutiliza |

Si la base Alpine real supera los 12 MiB, los recortes en orden: fuera
`ca-certificates-bundle` (repos http firmados), poda de
`/usr/share` y de applets BusyBox no usados, y por último valorar
quitar `busybox` dinámico dejando solo el estático del initramfs
(perdiendo `udhcpc` cómodo en raíz).

## 8. Plan de ensamblado (sin ejecutar aquí)

El host no tiene `apk`: el bootstrap es por tarball, no por `apk --root`.

```sh
# 1. Descargar alpine-minirootfs-<ver>-<arch>.tar.gz de dl-cdn (rama v3.25),
#    verificar SHA256 oficial pineado. Contiene ya baselayout+musl+
#    busybox+apk-tools+keys: es exactamente la base de §3.
# 2. Extraer a staging/rootfs-<arch>/ (sin chroot, sin root en host).
# 3. Podar: var/cache/apk/*, usr/share/{man,doc,locale}, etc/motd…
# 4. Overlay propio: etc/{hostname,os-release,passwd,shadow,fstab,
#    apk/repositories}, sbin/aegis-init, bin/aegis-{shell,utils}
#    + symlinks de applets, sbin/init -> aegis-init.
# 5. Verificar que /lib/apk/db/installed y /etc/apk/world cuadran
#    (si se poda un paquete a mano, hay que sacarlo también de world
#    o apk lo reinstalará en el primer upgrade).
# 6. Imagen: mkfs.ext4 -d staging/rootfs-<arch> -L aegis-root \
#    artifacts/<arch>/rootfs.ext4 64M   (sparse; mkfs.ext4 sí está en host)
#    Alternativa tar: rootfs.tar.gz para quien monte su propia imagen.
# 7. Initramfs etapa 1: reutilizar scripts/make-initramfs.py de AEGIS-OS.
```

`scripts/rootfs-plan.sh` (en este proyecto) imprime este plan y comprueba
las entradas observadas sin construir nada.

## 9. Verificación al ensamblar (checklist)

- [ ] `file sbin/aegis-init bin/aegis-shell` → static-pie, sin `PT_INTERP`.
- [ ] Boot QEMU con disco: initramfs → switch_root → prompt `aegis#`.
- [ ] `apk update && apk add htop` (con red) instala y persiste tras reboot.
- [ ] `apk upgrade` no toca `/bin/aegis-*` ni rompe hostname/os-release.
- [ ] Misma imagen con `-smp 1 -m 128M` y `-smp 8 -m 4G`: arranca en
      ambos; `free`/`nproc` y tamaños de tmpfs reflejan cada guest.
- [ ] Disco agrandado → filesystem crecido al primer arranque (si §6 se
      implementa) o limitación documentada.
- [ ] Sin disco raíz: cae a shell de rescate del initramfs, no a panic.
- [ ] Permisos: `shadow` 0600, `/root` 0700, `/tmp` 1777, cero setuid.
- [ ] Tamaños reales vs. presupuesto de §7 anotados en este doc.

## 10. Riesgos y decisiones abiertas

- **Drivers para llegar a la raíz** (virtio-blk, ext4, consola): built-in
  en kernel o módulos en initramfs. Sin esto no hay switch_root. Rol kernel.
- **Red**: ¿NIC por defecto para que apk funcione «out of the box» o
  opt-in explícito? Seguridad empuja a opt-in; usabilidad, a DHCP auto.
- **Versión Alpine**: fijar v3.25 (artefactos) y corregir el pin 3.24.4
  heredado de `build.sh`, o bajar todo a 3.24. Una sola, con SHA256.
- **Persistencia vs. inmutabilidad**: ext4 rw (recomendado) implica que
  el usuario puede romper la raíz con apk; snapshot del disco virtual
  antes de `apk upgrade` como red de seguridad documentada.
- **Actualización de binarios Rust**: re-imagen completa en v1; un repo
  apk propio firmado es el paso natural si esto crece.
