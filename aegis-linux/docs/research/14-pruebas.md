# 14 · Pruebas QEMU + Uno Q — plan de medición (AEGIS-LINUX)

Plan, no resultados: en esta tarea **no se ejecutó QEMU ni se accedió a la
placa**. Diseña la matriz para cuando existan artefactos de AEGIS-LINUX
(`artifacts/{x86_64,aarch64}/`), reutilizando lo ya probado en AEGIS-OS.

## 0. Qué ya existe y qué falta

Revisado en `~/workspace/projects/AEGIS-OS/`:

| Pieza | Estado | Uso en este plan |
|---|---|---|
| `scripts/measure-boot.py` | Mide spawn de QEMU → prompt `aegis#` por serie (stdio), mediana/min/max/media/desv., warmup excluido, SHA-256 de kernel+initramfs, logs por run + `summary.json`, limpieza SIGTERM/SIGKILL, `--dry-run` | Herramienta principal de arranque; no reescribirla |
| `scripts/test-shell.py` | Smoke tests por PTY con marcador `__AEGIS_DONE_n__`, 7 casos (echo, uname, ls /, /proc/uptime, pwd, cd /, help), timeout por comando | Suite funcional tras el prompt |
| `docs/research/11-medicion.md` | Método y plantilla de reporte | Definiciones de §2 |
| `docs/pruebas.md` | Resultados 2026-12-07 (ver §1) | Línea base histórica, no comparable sin más |
| `docs/research/10-qemu.md` | QEMU 8.2.2, **sin `/dev/kvm`** (solo TCG), host 7,8 GiB RAM justa | Fija `accel=tcg`, secuencial, RAM modesta |

Brechas a cerrar antes de ejecutar (no en esta tarea):

1. **Sin corredor de matriz**: `measure-boot.py` mide una configuración por
   invocación; no entrelaza celdas ni agrega varios `summary.json`, y no
   calcula IQR/p95. Hace falta un script fino que lo invoque por celda y
   agregue los runs crudos, o ejecutar a mano siguiendo §3 y agregar con
   una hoja/script de análisis. Nunca promediar medianas entre bloques.
2. **Defaults inconsistentes entre scripts**: `measure-boot.py` usa 512M y
   cmdline sin `quiet`; `test-shell.py` usa 256M, `console=ttyS0` y **no
   tiene preset de arquitectura** (para aarch64 hay que pasar a mano
   `--qemu qemu-system-aarch64 --machine virt --accel tcg`,
   `--qemu-arg=-cpu --qemu-arg=cortex-a57` y `--append` con `ttyAMA0`).
   Este plan fija todos los valores explícitos; no confiar en defaults.
3. **Sin red ni apk en la imagen actual**: AEGIS-OS arranca sin red por
   defecto y su rootfs no lleva `/etc/apk`. La prueba apk de §5 exige
   trabajo previo de imagen (apk-tools, claves, repos, driver de red,
   DHCP); no es solo «lanzar un comando».
4. **Prompt único**: si `aegis#` aparece en el log de arranque antes de que
   la shell esté lista, la medida se corta ahí. Verificar en el primer log
   de cada arquitectura que la primera aparición es el prompt real.

## 1. Línea base histórica (referencia, no comparación)

AEGIS-OS, QEMU TCG, kernel directo (`-kernel`/`-initrd`, sin firmware):

| Serie | Config | Mediana spawn→prompt | Runs |
|---|---|---:|---|
| x86_64 | 1 vCPU, 256M, `quiet loglevel=3 tsc=reliable` | 4,022 s (min 3,890 / max 4,040) | 1 warmup + 5 |
| x86_64 sin `quiet` | igual, cmdline sin `quiet` | 4,137 s | 1 + 5 |
| aarch64 `virt`/`cortex-a57` | 1 vCPU, **512M**, `quiet loglevel=3` | 2,056 s (min 2,030 / max 2,121) | 3 |
| ISO x86_64 BIOS / UEFI | firmware + GRUB | ~12,2 s / ~11,0 s | 1 c/u |

Ojo: x86 y aarch64 **no** son comparables entre sí en esa tabla (distinta
RAM, distinto nº de runs, distinta cmdline, emulación TCG de dos ISA en el
mismo host x86). La matriz de §3 corrige eso igualando config y runs; aun
así, en TCG la cifra dice más del emulador que del sistema, y nunca es
comparable con KVM ni con hardware real.

## 2. Método de medición (definiciones fijas)

- **Arranque frío (guest)**: proceso QEMU nuevo en cada run, sin
  snapshot/restore ni VM reutilizada, kernel+initramfs directos. Es frío
  del guest pero «tibio» del host: el warmup deja kernel/initramfs en la
  caché de páginas del host. No se vacía la caché del host (exigiría
  privilegios y perturbaría la máquina compartida); se declara así.
- **Medida principal** `time_to_prompt_s`: `time.monotonic()` del host
  justo antes de `Popen(QEMU)` → primera lectura del prompt completo
  `aegis#` en la serie. Incluye spawn, init de la máquina virtual, carga/
  descompresión del kernel, desempaquetado del initramfs e init/shell.
  No incluye build, comandos tras el prompt ni apagado.
- **Run válido** solo si tras el prompt responden `echo aegis-boot-ok`,
  `uname -a` y `cat /proc/uptime` esperando prompt nuevo tras cada uno
  (lo que ya hace `measure-boot.py`). Ver el prompt sin shell viva no cuenta.
- **Titular: la mediana** de los runs válidos, acompañada de n, fallos,
  min, max y desviación. La media sola no se reporta (colas de ruido del
  host). Sin descartar outliers a posteriori: el warmup se declara antes.
- **Secundarias** (contraste, nunca sustituyen a la principal):
  `time_to_first_byte_s` y `guest_uptime_s` de `/proc/uptime` (su origen es
  el arranque del kernel dentro del guest).
- **Variables congeladas por serie**: accel, machine, cpu, RAM, vCPU,
  cmdline, artefactos (SHA-256 en el `summary.json`). Cambiar cualquiera
  abre serie nueva; lo único que debe variar entre series comparadas es
  lo que se quiere medir (arquitectura, config o artefacto).
- **Host**: una sola instancia QEMU a la vez (RAM justa, TCG satura CPU),
  sin builds ni otros subagentes pesados en paralelo durante la medición;
  registrar carga del host al inicio/fin de cada celda. Si
  `(max−min)/mediana > 15 %` o hay fallos, se repite la celda entera una
  vez y se reportan ambas; no se elige la mejor.

## 3. Matriz de arranque frío

Dos configuraciones aplicadas **igual a ambas arquitecturas**:

| Config | vCPU | RAM | Para qué |
|---|---:|---:|---|
| **C1 base** | 1 | 256M | Comparable con la línea base x86; suelo de recursos |
| **C2 ampliada** | 2 | 1024M | ¿Escala el arranque con SMP/RAM o manda el coste fijo TCG/kernel? |

Matriz: 2 arquitecturas × 2 configs = **4 celdas**, cada una
**1 warmup + 10 runs** medidos (mínimo publicable según `11-medicion.md`).
Total 44 arranques secuenciales. Orden anti-deriva del host: ejecutar en
dos bloques de 5 por celda, segundo bloque en orden inverso
(C1-x86, C2-x86, C1-arm, C2-arm → C2-arm, C1-arm, C2-x86, C1-x86) y
agregar los 10 runs crudos por celda; si se ejecuta a mano sin corredor,
aceptable un bloque de 10 por celda declarando el orden y la carga.

Fijo en todas las celdas: `-accel tcg` explícito (nunca `auto`: que no
cambie en silencio si un día aparece KVM; con KVM sería otra matriz),
`-nic none`, `-display none -monitor none -serial stdio -no-reboot`,
timeout 60 s al prompt, 10 s por comando.

Por arquitectura:

| | x86_64 | aarch64 |
|---|---|---|
| QEMU | `qemu-system-x86_64` | `qemu-system-aarch64` |
| Machine/cpu | `-machine q35 -cpu qemu64` | `-machine virt -cpu cortex-a57` |
| Consola | `console=ttyS0,115200` | `console=ttyAMA0,115200` |
| Cmdline | `… panic=-1 rdinit=/init quiet loglevel=3` | ídem con su consola |

Nota de comparabilidad: la línea base x86 se midió sin `-machine`
explícito (default de QEMU) y con `tsc=reliable`. Fijar `q35/qemu64` y
quitar `tsc=reliable` es más reproducible, pero abre serie nueva: la
cifra de 4,022 s queda como referencia orientativa, no como «antes» de
una resta. Si se quiere resta válida contra AEGIS-OS, añadir una celda
puente C0 que replique exactamente la config histórica.

Comandos tipo (desde la raíz de AEGIS-LINUX, ajustando rutas reales):

```bash
# C1 x86_64 (C2: --memory 1024M --smp 2)
scripts/measure-boot.py --arch x86_64 \
  --kernel artifacts/x86_64/vmlinuz-virt \
  --initramfs artifacts/x86_64/initramfs.cpio.gz \
  --machine q35 --cpu qemu64 --accel tcg \
  --memory 256M --smp 1 \
  --append-extra 'rdinit=/init quiet loglevel=3' \
  --qemu-arg=-nic --qemu-arg=none \
  --runs 10 --warmup 1 --log-dir logs/<fecha>/boot-C1-x86_64

# C1 aarch64 (C2: --memory 1024M --smp 2)
scripts/measure-boot.py --arch aarch64 \
  --kernel artifacts/aarch64/vmlinuz-virt \
  --initramfs artifacts/aarch64/initramfs.cpio.gz \
  --accel tcg --memory 256M --smp 1 \
  --append-extra 'rdinit=/init quiet loglevel=3' \
  --qemu-arg=-nic --qemu-arg=none \
  --runs 10 --warmup 1 --log-dir logs/<fecha>/boot-C1-aarch64
```

Antes de la primera celda: `--dry-run` de cada comando y un arranque
único de humo por arquitectura revisando el log serie completo (prompt
único, sin panic, `uname -m` correcto). Si C1-aarch64 fallara por memoria
(OOM/panic), eso **es** un resultado: se registra y no se sube la RAM en
silencio a mitad de matriz.

**Criterio de celda superada**: 10/10 runs válidos, mediana reportada con
min/max/desv., hashes de artefactos en el resumen. No hay umbral de
segundos prefijado: en TCG el número es comparativo entre celdas, no una
promesa de hardware. La comparación C1→C2 y x86↔aarch64 se hace solo
dentro de esta matriz.

## 4. Suite funcional por celda

Un arranque por celda (puede ser el warmup de §3 si se captura aparte, o
uno dedicado; no mezclar con los runs cronometrados):

```bash
scripts/test-shell.py --kernel artifacts/x86_64/vmlinuz-virt \
  --initramfs artifacts/x86_64/initramfs.cpio.gz \
  --append 'console=ttyS0,115200 panic=-1 rdinit=/init quiet loglevel=3' \
  --memory 256M --smp 1 --accel tcg --machine q35 \
  --qemu-arg=-cpu --qemu-arg=qemu64 --qemu-arg=-nic --qemu-arg=none \
  --require-prompt --json --log-file logs/<fecha>/shell-C1-x86_64.log
# aarch64: --qemu qemu-system-aarch64 --machine virt
#          --qemu-arg=-cpu --qemu-arg=cortex-a57
#          --append 'console=ttyAMA0,115200 panic=-1 rdinit=/init quiet loglevel=3'
```

Esperado: 7/7 casos. `--expect-uname` debe fijarse al hostname/nombre que
devuelva AEGIS-LINUX (el default busca `aegis`).

## 5. Prueba apk (funcional, no cronometrada como arranque)

Prerrequisitos de imagen (a verificar antes, §0.3): `apk-tools` en el
rootfs, `/etc/apk/repositories` con rama fijada (p. ej. `v3.25/main`,
nunca `edge` sin aprobación), claves de Alpine en `/etc/apk/keys/`,
`ca-certificates` si los repos van por HTTPS, driver virtio-net en el
kernel (builtin o módulo cargado) y cliente DHCP (udhcpc de BusyBox) o
IP estática. Prohibido `--allow-untrusted` y repos de terceros: si apk
rechaza firma/índice, la prueba falla y se investiga, no se relaja.

Red QEMU en serie aparte (esta celda lleva NIC; no mezclar con §3):
`-netdev user,id=net0 -device virtio-net-pci,netdev=net0` (slirp:
guest 10.0.2.15/24, gateway 10.0.2.2, DNS 10.0.2.3 si se usa estática).
Esperar a tener IP antes de apk (carrera DHCP→apk ya conocida en
`14-red.md` de AEGIS-OS).

Secuencia por arquitectura (en C2, para no confundir un OOM de C1 con un
fallo de apk; si pasa en C2, repetir en C1 como dato extra):

1. `apk --version` y `cat /etc/apk/repositories` — registrar versión y repos.
2. `apk update` — índice descargado y verificado; timeout declarado
   (red TCG lenta: 120 s).
3. `apk add --no-cache <paquete>=<versión fijada>` — paquete centinela
   pequeño, fijado por versión y con su SHA-256 registrado tras la
   primera descarga verificada. Elegirlo al ejecutar según la rama
   (candidato: una utilidad con binario comprobable, p. ej. `file` o
   `tree`); no fijar aquí un nombre/versión no verificado contra el índice.
4. `apk info -e <paquete>` y ejecutar el binario (`--version` o uso
   mínimo) con salida esperada exacta.
5. `apk del <paquete>` y verificar que el binario ya no está.
6. Reinicio frío y verificar el comportamiento declarado: con rootfs en
   initramfs, lo instalado **no persiste** (esperado, no fallo); si algún
   día hay disco persistente, esta expectativa se invierte y se reescribe.
7. Negativo: repetir `apk update` sin red (`-nic none`) → error limpio,
   prompt vivo, sin cuelgue.

Si se quiere tiempo de apk: mediana de 3 instalaciones en arranques
fríos separados, declarando que incluye red slirp+TCG y que no es
comparable entre días (índice y CDN cambian). No es titular.

Alternativa determinista sin red: repo local con `.apk` precargados en la
imagen o vía 9p. Preferible para CI; la variante con red prueba además
DNS/HTTPS/DHCP. Ideal: ambas, etiquetadas.

## 6. Programa Linux real

Objetivo: demostrar que corre un programa Linux que no es BusyBox ni
código propio. Por arquitectura, en C2 (y C1 si §5 pasó ahí):

| Caso | Qué prueba | Esperado |
|---|---|---|
| ELF dinámico musl instalado vía apk (§5.4) | Loader dinámico, libs, `PATH`, fork/exec de la shell | Salida exacta, prompt nuevo |
| Script con shebang `#!/bin/sh` creado en el guest | `execve` de scripts, intérprete | Salida exacta |
| Programa que lee stdin y escribe un fichero en `/tmp`, luego `cat` | Pipes/redirección si la shell los soporta; si no, fichero vía el propio programa | Contenido exacto |
| Programa que sale con código ≠ 0 (p. ej. `false` externo o el centinela con argumento inválido) | Propagación de exit code | Verificar cómo lo expone la shell (`echo $?` si existe; si no existe, registrarlo como brecha, no darlo por bueno) |
| Binario de la otra arquitectura | Rechazo limpio | Error de formato exec, shell viva |

Registrar `uname -m`, `ldd <binario>` (o equivalente) y la salida literal
en el log. Mismo programa/paquete en ambas arquitecturas, cada una con
su binario nativo; nada de ejecutar x86 en aarch64 vía binfmt salvo que
se declare como prueba aparte.

## 7. Uno Q real: snapshot de estado + ejecución no destructiva

La placa (uno-q-marioo, aarch64, Debian 13) **no se flashea ni se toca su
sistema** sin aprobación expresa de Mario; esta prueba requiere su
autorización previa para acceder, y no se hizo en esta tarea. Aquí
«snapshot» es inventario de estado antes/después, no snapshot de QEMU
(en hardware real no hay hipervisor que lo restaure; el snapshot/restore
de QEMU, si se prueba, es la serie opcional de §8).

1. **Snapshot previo** (solo lectura, sin sudo): fecha/hora, `uname -a`,
   `/proc/uptime`, `free`, `df -h` de la raíz y del home, listado del
   directorio de trabajo si ya existiera, y hash de los binarios a copiar.
   Guardar en `logs/<fecha>/unoq-snapshot-antes.txt`.
2. Directorio único nuevo `~/aegis-linux-test-<fecha>/` en la placa;
   copiar solo binarios aarch64 (shell/init `--check`/utils y el programa
   centinela si es portable a glibc/musl según corresponda — ojo: un ELF
   musl de Alpine no corre tal cual en Debian glibc sin loader musl;
   declarar qué se copia y por qué debería correr).
3. Ejecutar: smoke de shell (echo/uname/ls/cat /proc/uptime/help),
   programa Linux real (§6, variante placa) y arranque de proceso
   medido: 30 corridas, mediana, mismo método que la línea base
   (shell 1,90 ms, init `--check` 2,09 ms en 2026-12-07). Medir con
   reloj monotónico en la propia placa, no a través de SSH (la latencia
   de red no debe entrar en la cifra).
4. **Snapshot posterior** y diff contra el previo: fuera del directorio
   de trabajo, nada debe haber cambiado (uptime y memoria libre variarán
   por actividad normal de Debian: se registran, no cuentan como cambio
   atribuible; sí contarían ficheros/servicios/paquetes nuevos).
5. Limpieza: borrar solo el directorio creado en el paso 2, o dejarlo si
   Mario prefiere conservarlo, declarándolo en el reporte. Sin `apt`,
   sin reboot, sin tocar servicios.

Esto prueba userland aarch64 en silicio real; **no** prueba arranque del
OS completo en la placa (eso exigiría flashear/arrancar desde otro medio
y su aprobación específica).

## 8. Opcional P2: snapshot/restore de QEMU

Serie separada, nunca mezclada con el arranque frío de §3: restaurar un
estado guardado (`savevm`/`loadvm` o migración `-incoming`) y medir
restore→prompt con el mismo método de mediana (1 warmup + 10). Al
restaurar hay que refrescar reloj y entropía del guest y comprobar que
la shell responde (§2, run válido) y que la hora no queda congelada.
`-snapshot` a secas (disco desechable) no acelera el arranque: no
presentarlo como tal. Fuera de alcance hasta que §3–§7 estén verdes.

## 9. Evidencia y plantilla de resultados

```text
logs/<fecha>/
  boot-C{1,2}-{x86_64,aarch64}/   summary.json + run-*.log + warmup-01.log
  shell-C{1,2}-{x86_64,aarch64}.log
  apk-{x86_64,aarch64}.log        (transcripción serie completa)
  programa-{x86_64,aarch64}.log
  unoq-snapshot-{antes,despues}.txt, unoq-ejecucion.log
  RESULTADOS.md                    (tabla siguiente, rellenada)
```

| Celda | n/fallos | Mediana spawn→prompt | min–max | Desv. | Uptime guest med. | Artefactos SHA-256 |
|---|---|---:|---|---:|---:|---|
| C1 x86_64 | / | s | – s | s | s | |
| C2 x86_64 | / | s | – s | s | s | |
| C1 aarch64 | / | s | – s | s | s | |
| C2 aarch64 | / | s | – s | s | s | |

Más: fecha/host, versión QEMU, accel, cmdlines exactas, suite funcional
x/7 por celda, apk (paquete=versión, resultado de cada paso §5),
programa Linux (§6, caso a caso), Uno Q (diff de snapshots y medianas
de proceso), y todo fallo con su log. Un fallo se reporta como fallo;
«no probado» se escribe explícitamente, como en `docs/pruebas.md`.

## 10. Orden de ejecución sugerido

1. `--dry-run` + humo de 1 arranque por arquitectura (§3).
2. Matriz de arranque C1/C2 × x86/aarch64 (§3) y suite funcional (§4).
3. apk + programa Linux (§5–§6), primero aarch64 o x86 según qué imagen
   lleve antes apk/red; la otra arquitectura después, sin darla por
   probada por analogía.
4. Uno Q (§7), solo con autorización de Mario para esa sesión.
5. Snapshot QEMU (§8) solo si se pide expresamente.

Riesgos: host compartido y sin KVM (dispersión TCG), RAM justa (nada en
paralelo, C2=1 GiB es el techo prudente), red slirp lenta para apk,
deriva del índice Alpine entre sesiones (fijar rama y versión), y
confundir cifras TCG con rendimiento en hardware real.
