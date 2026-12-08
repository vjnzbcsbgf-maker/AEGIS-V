# 05 — Init Rust: arranque mínimo, detección CPU/RAM y apk perezoso

Rol 5/15. Inspección de `aegis-init` de AEGIS-OS
(`staging/crates/aegis-init/src/main.rs`, ~600 líneas, cero dependencias,
FFI libc directo, musl estático, `opt-level=z` + LTO + `panic=abort`).
**Solo propuesta en papel**: no se ha modificado AEGIS-OS.

## Tiempos conocidos (no inventar ahorros)

| Medida | Valor | Qué es / qué no es |
|---|---:|---|
| Shell en Uno Q real | **1.90 ms** mediana (min 1.58, max 2.22) | `aegis-shell -c echo` sobre el Debian instalado de la Uno Q. Coste de arrancar el proceso shell, **no** un boot. |
| `aegis-init --check` en Uno Q | 2.09 ms mediana (min 1.64, max 2.84) | Proceso init en modo dev: banner + lecturas `/proc`. Sin montajes (no es PID 1). |
| Boot QEMU TCG x86-64 | mediana 4.022 s wall; uptime guest al prompt 2.130 s | Emulación sin KVM. Domina el kernel. |
| Boot QEMU TCG aarch64 | mediana 2.056 s wall; uptime guest 1.450 s | Ídem. |

Conclusión honesta: el tramo init+shell es del orden de **milisegundos**
frente a **segundos** de kernel en QEMU TCG. Recortar montajes no va a
mover el boot total de forma visible ahí; sí importa en hardware real
(kernel rápido) y para no bloquear la shell con trabajo innecesario
(red/apk). Todo ahorro de abajo es **a medir**, no prometido.

## Estado actual inspeccionado

Orden en PID 1: `umask` → consola temprana (`/dev/console` c 5:1, fds
0/1/2) → `mount_all()` → reabrir consola → hostname → handlers →
banner ASCII (6 líneas `println!` + kernel + uptime) → lanzar
`/bin/aegis-shell` (`setsid` + `TIOCSCTTY`, entorno limpio, rescue
`/bin/sh` si `ENOENT`) → bucle reap `waitpid(-1, WNOHANG)` con polling
de 100 ms, relanzamiento con backoff y anti crash-loop (5 salidas
< 2 s ⇒ poweroff). Señales tipo busybox init; apagado limpio
sync→TERM→KILL→`reboot()`. Modo dev (pid≠1) seguro: no monta ni apaga.

`mount_all()` hace **8 montajes antes de la shell**, todos con
`create_dir_all` previo aunque el directorio ya exista en el initramfs:

`devtmpfs:/dev`, `proc:/proc`, `sysfs:/sys`, `devpts:/dev/pts`,
`tmpfs:/dev/shm`, `tmpfs:/run`, `tmpfs:/tmp`, `cgroup2:/sys/fs/cgroup`.
Además 7 `ensure_char_device` (cada uno con `metadata`) y 4 symlinks
`/dev/{fd,stdin,stdout,stderr}`.

Observaciones:

1. **Nada de CPU/RAM**: no se lee `meminfo`/`cpuinfo`; los tres tmpfs
   van **sin `size=`**, es decir, cada uno puede crecer hasta el 50 %
   de la RAM por defecto del kernel. En un rootfs en RAM eso es
   sobrecompromiso real: `/tmp` + `/dev/shm` + rootfs compiten por la
   misma memoria física.
2. **Sin apk en absoluto**: el rootfs actual no trae `apk` (`/sbin`
   vacío, sin `/etc/apk`, sin claves, sin repos), ni red, ni DNS, ni
   loader musl (todo estático). "apk perezoso" no es solo diferir un
   comando: hay que decidir cómo llega apk a la máquina (ver abajo).
3. La shell y utils solo usan `/proc` (`uptime`, `loadavg`,
   `sys/kernel/*`, `meminfo`, `mounts`, `<pid>/stat`); **nadie usa
   `/sys`** hoy. `devpts` solo hace falta si algo abre ptys; la consola
   no es un pty.
4. `spawn_shell` reabre `/dev/console` y hace 3 `try_clone` en cada
   (re)lanzamiento, y reconstruye el entorno. Barato, pero evitable.
5. El banner son ~350 bytes: en serie a 115200 baudios (10 bits/byte)
   son **~30 ms solo de transmisión**, probablemente más que todos los
   montajes juntos. Es el coste pre-shell más fácil de recortar de
   verdad en consola serie.
6. El polling de 100 ms no retrasa el primer prompt; retrasa hasta
   100 ms la detección de salida de la shell (relanzamiento/apagado).

## Propuesta: arranque en dos fases

Principio: antes de la shell solo lo que la shell necesita para
existir; el resto, después de lanzarla (init sigue vivo supervisando,
así que puede montar mientras el usuario ya tiene prompt) o nunca.

### Fase 0 — antes de la shell (crítica)

1. `umask(022)`; **handlers de señal primero** (hoy van tras los
   montajes; como PID 1 el kernel solo entrega señales con handler,
   así que instalarlos pronto cierra la ventana de apagado ignorado).
2. Consola temprana + fds 0/1/2 (como hoy). Guardar el fd: se reusa
   para lanzar la shell, sin reabrir.
3. `devtmpfs` en `/dev` (`nosuid,mode=0755`). Si el montaje tuvo
   éxito, el kernel ya pobló `console/null/zero/full/tty/ptmx/
   random/urandom`: **saltarse los 7 `ensure_char_device`** y crear
   solo los 4 symlinks a `/proc/self/fd*`. Si devtmpfs falló
   (sin `CONFIG_DEVTMPFS`), fallback actual de nodos a mano.
4. `proc` en `/proc` (`nosuid,nodev,noexec,relatime`). Imprescindible:
   banner, detección HW, builtins de la shell, symlinks de `/dev`.
5. **Detección CPU/RAM** (sección siguiente): una pasada, sin asignar
   memoria, nunca bloquea ni aborta el arranque.
6. `tmpfs` en `/run` y `/tmp` **con `size=` según RAM detectada**.
   Se quedan en fase 0 porque cualquier programa puede esperarlos al
   primer comando; son 2 syscalls. (Si se busca el mínimo absoluto,
   `/tmp` puede pasar a fase 1: la shell no lo usa.)
7. `sethostname("aegis-os")`.
8. Banner de **una línea** (o ninguno con `aegis.quiet` en cmdline):
   `AEGIS-OS kernel=<rel> cpu=<n> ram=<MiB>MiB uptime=<s>s`.
   ~80 bytes ≈ 7 ms en serie frente a ~30 ms del ASCII. El arte ASCII
   puede quedar para `--check`/modo dev.
9. Lanzar la shell (sección siguiente).

### Fase 1 — tras lanzar la shell, antes del bucle reap

Montajes diferidos, en este orden, **log solo si fallan** (para no
ensuciar el prompt ya visible; un fallo sigue sin abortar nada):

| Montaje | Por qué puede esperar |
|---|---|
| `sysfs:/sys` | Nadie lo lee hoy; lo necesitarán drivers/hotplug futuros. |
| `devpts:/dev/pts` | Solo al abrir un pty (ssh/tmux/`script`). Carrera teórica: un comando en el primer instante que abra un pty fallaría; aceptable y documentado, o montar en fase 0 si molesta. |
| `tmpfs:/dev/shm` con `size=` | POSIX shm; ningún binario actual lo usa. |
| `cgroup2:/sys/fs/cgroup` | Solo para gestión de servicios futura. En perfil de poca RAM, ni montarlo. |

Y eliminar los `create_dir_all` redundantes: los directorios
`dev/proc/sys/run/tmp` ya existen en la imagen del initramfs; solo
hacen falta `mkdir` para `dev/pts`, `dev/shm`, `sys/fs/cgroup`
(tras montar sysfs). Cada `create_dir_all` evitado son varios
`stat`/`mkdir(EEXIST)` menos en la ruta crítica.

### Lo que no se toca

Política de relanzamiento + anti crash-loop, rescue shell, señales y
apagado limpio, modo dev seguro, cero dependencias. Funcionan y están
probados; esta propuesta solo reordena y recorta.

## Detección dinámica CPU/RAM vía /proc

Una sola pasada tras montar `/proc`, con buffer fijo en pila (sin
`read_to_string` de ficheros enteros), todo `Option` con fallback:

```rust
struct HwInfo {
    cpus: usize,            // >= 1
    mem_total_kib: u64,     // 0 = desconocido
    mem_avail_kib: u64,     // foto al arrancar; caduca enseguida
}

fn detect_hw() -> HwInfo {
    // CPU: sched_getaffinity vía std — respeta cpuset, cero parseo,
    // idéntico en x86_64/aarch64 (cpuinfo difiere entre arquitecturas).
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get()).unwrap_or(1);
    // RAM: MemTotal/MemAvailable están en las primeras líneas de
    // /proc/meminfo; leer 4 KiB basta. Ojo: la unidad dice "kB"
    // pero son KiB.
    let (mut total, mut avail) = (0, 0);
    let mut buf = [0u8; 4096];
    if let Ok(mut f) = File::open("/proc/meminfo") {
        if let Ok(n) = f.read(&mut buf) {
            let text = String::from_utf8_lossy(&buf[..n]);
            for line in text.lines() {
                if let Some(v) = line.strip_prefix("MemTotal:") {
                    total = parse_kib(v);
                } else if let Some(v) = line.strip_prefix("MemAvailable:") {
                    avail = parse_kib(v);
                }
            }
        }
    }
    HwInfo { cpus, mem_total_kib: total, mem_avail_kib: avail }
}
```

Fallback CPU si `available_parallelism` fallara: contar líneas
`cpuN` en `/proc/stat` (no `/proc/cpuinfo`: formato distinto en
aarch64 y más grande). No usar `/sys/devices/system/cpu/online`:
sysfs pasa a fase 1 a propósito.

### Para qué se usa (y para qué no)

1. **Tamaños tmpfs con techo**, el uso principal:

   | tmpfs | `size=` propuesto | Ejemplo Uno Q (3.6 GiB) | Ejemplo 256 MiB |
   |---|---|---:|---:|
   | `/run` | 5 % RAM, clamp 4–64 MiB | 64 MiB | 12 MiB |
   | `/tmp` | 25 % RAM, clamp 16–512 MiB | 512 MiB | 64 MiB |
   | `/dev/shm` | 10 % RAM, clamp 8–256 MiB | 256 MiB | 25 MiB |

   Sin detección (total=0): fijos conservadores 16/64/32 MiB. Nunca
   el 50 % por defecto en un sistema que vive en RAM.
2. **Perfil de memoria**: `mem_total < 512 MiB` ⇒ banner mínimo,
   sin cgroup2, techos tmpfs de la tabla baja. Sin perfiles de CPU:
   init no paraleliza nada y no debe crear hilos.
3. **Entorno de la shell** (informativo, para scripts y futuro
   instalador): `AEGIS_CPUS=<n>`, `AEGIS_MEM_TOTAL_MIB=<n>`,
   `AEGIS_ARCH=<cfg target_arch>`. No exportar `MemAvailable` como si
   fuera permanente: es una foto del arranque. No fijar `MAKEFLAGS`
   ni similares: eso es decisión del usuario, no de init.
4. **Banner de una línea** con cpu/ram (arriba).

Tests a añadir (mismo estilo que los 3 actuales): parseo de
`meminfo` (normal, sin `MemAvailable`, basura, vacío), clamps de
tamaño tmpfs en los bordes (0, 256 MiB, 3.6 GiB, 64 GiB).

## Lanzamiento de la shell

Se mantiene el mecanismo (sesión nueva, `/dev/console` como terminal
de control, señales a `SIG_DFL` en el hijo, entorno limpio, rescue
`/bin/sh`). Ajustes:

- **Reusar el fd de consola** abierto en fase 0 (tras devtmpfs) en vez
  de `open_console()` + 3 `try_clone` por lanzamiento: pasar
  `console_fd: CInt` a `spawn_shell` y que `pre_exec` haga
  `dup2(fd, 0/1/2)` + `TIOCSCTTY`. En relanzamientos, coste casi cero.
- Construir el entorno **una vez** (incluidos `AEGIS_CPUS` etc.) y
  reusarlo; hoy se reconstruye y se relee `TERM` en cada relanzamiento.
- Log de lanzamiento de una línea corta o ninguno en modo quiet:
  cada línea son ~5 ms de serie a 115200.
- Opcional fase 2, fuera de la ruta de arranque: sustituir el polling
  de 100 ms por espera bloqueante con señales bloqueadas +
  `sigwait` (reap y apagado instantáneos, cero wakeups). Ganancia:
  latencia de relanzamiento/apagado, no de primer prompt. Riesgo:
  más FFI (`sigset_t`); solo si se mide que importa. Alternativa
  barata: bajar el polling a 20 ms cuesta wakeups despreciables.

## apk perezoso (setup diferido, nunca en PID 1)

Regla dura: **init no ejecuta apk, ni red, ni nada que pueda tardar
segundos o fallar por red**. Bloquearía el reap de zombies y el
apagado por señal. El trabajo perezoso lo hace un helper invocado por
el usuario desde la shell (p. ej. builtin o `/bin/aegis-pkg setup`),
con init limitándose a exportar estado barato: `AEGIS_APK=absent|
dormant|ready` según exista `/sbin/apk` y `/etc/apk/repositories`
(dos `stat`, sin ejecutar nada).

Cómo llega apk, opciones:

| Opción | Coste | Veredicto |
|---|---|---|
| a) Incluir `apk-tools` + libs musl/ssl en el rootfs, dormido | Initramfs crece (hoy 1.4 MB); loader musl deja de ser "todo estático" | **Recomendada si apk es requisito**: cero red para el propio apk, setup = solo `apk update`. |
| b) Capa opcional (squashfs/segundo initramfs) montada bajo demanda | Complejidad de empaquetado y montaje | Buena si el tamaño del initramfs manda. |
| c) Descargar apk-tools-static por red en el primer uso | Huevo-y-gallina: verificar firma sin claves ni TLS fiables | **Descartada** como vía principal. |

Setup perezoso al primer `aegis-pkg setup` (explícito, con red ya
levantada por quien sea que la levante; hoy AEGIS-OS no tiene red por
defecto y eso es otro subsistema: DHCP, DNS en `/etc/resolv.conf` y
**reloj correcto** o la validación TLS de los repos HTTPS fallará):

1. Comprobar `MemAvailable` (releer `/proc/meminfo` en ese momento,
   no el valor de arranque) y avisar: **el rootfs es RAM (initramfs),
   lo instalado se pierde al reiniciar** y consume memoria. Sin
   overlay en disco, apk es efímero por diseño; decirlo en pantalla
   antes de instalar nada.
2. Crear `/etc/apk/keys` con las claves **incluidas en la imagen**
   (nunca descargadas sin verificar), `/etc/apk/repositories` con la
   versión Alpine fijada que coincida con kernel/rootfs (v3.25,
   `main`+`community`, nada de `edge`), `/var/cache/apk`.
3. `apk update` (segundos, con red) y a partir de ahí
   `apk add --no-cache <paquete>`. Marcar estado `ready` en
   `/run/aegis/apk-ready` (tmpfs: se resetea cada boot, correcto para
   un rootfs efímero).
4. Seguridad: la consola ya es root sin login; los scripts de paquetes
   corren como root. Solo repos firmados y fijados; no exponer a red
   tal cual (ya advertido en el README de AEGIS-OS).

Lo que init **sí** puede preparar en fase 1 sin coste: crear
`/run/aegis/` (para el marcador) junto al montaje de `/run`. Nada más.

## Orden propuesto completo

```
umask → handlers → consola+fds → devtmpfs → symlinks /dev
→ proc → detect_hw() → /run,/tmp (size según RAM) → hostname
→ banner 1 línea → spawn shell ──► prompt (1.90 ms de proceso en Uno Q)
→ [fase 1: sysfs, devpts, /dev/shm, cgroup2; log solo en error]
→ bucle reap/supervisión (sin cambios)
apk: jamás aquí; helper bajo demanda del usuario
```

## Plan de medición antes de dar nada por bueno

1. Instrumentación temporal tras flag de cmdline `aegis.debug=1`:
   marcas con `/proc/uptime` al entrar en init, tras fase 0, tras
   spawn y tras fase 1, impresas solo en debug. Sin flag, cero coste.
2. A/B en QEMU con la misma cmdline y método actual
   (`measure-boot.py`, warmup + N corridas, mediana): boot actual vs
   fases 0/1 vs banner corto vs quiet. Esperado: diferencias de
   milisegundos, posiblemente dentro del ruido TCG; si no se mide, no
   se afirma.
3. En Uno Q, repetir la medida de proceso (`init --check` 2.09 ms,
   shell 1.90 ms) tras los cambios de banner/detección; los montajes
   como PID 1 no se pueden probar sobre el Debian instalado sin
   namespace (`unshare -rmpf` serviría como harness en papel).
4. Verificar en QEMU que fase 1 no rompe nada: `ls /sys`, abrir un
   pty, `df` con los nuevos techos tmpfs, `free` coherente con
   `AEGIS_MEM_TOTAL_MIB`, y crash-loop/apagado intactos.

## Resumen de decisiones

- Pre-shell: solo devtmpfs, proc, `/run`, `/tmp` (con techo), hostname.
- sysfs/devpts/shm/cgroup2: después del prompt o nunca (poca RAM).
- CPU por `available_parallelism`, RAM por `/proc/meminfo`, una
  pasada sin asignaciones, con fallbacks que nunca abortan el boot.
- Banner de una línea: el mayor recorte medible en serie (~30→7 ms).
- apk: dormido en imagen o capa opcional, setup explícito fuera de
  PID 1, efímero mientras el rootfs sea RAM, claves nunca descargadas.
