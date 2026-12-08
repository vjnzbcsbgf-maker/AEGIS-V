# 11 · Medición de arranque (QEMU + serie)

Herramienta: [`scripts/measure-boot.py`](../../scripts/measure-boot.py)
(host, Python 3 stdlib, sin dependencias).

Objetivo: un número reproducible de «cuánto tarda AEGIS-OS en estar usable»
— Alpine + init/shell en Rust arrancados por QEMU con kernel e initramfs
directos, consola serie — y el método exacto para que dos mediciones sean
comparables.

## Método exacto

### Qué se mide (medida principal)

`time_to_prompt_s`, en segundos de reloj de pared (wall-clock) del host:

- **t0** = instante inmediatamente anterior a `subprocess.Popen()` que lanza
  QEMU, tomado con `time.monotonic()` (inmune a cambios de reloj del sistema).
- **t1** = instante en que el host lee por primera vez el prompt completo
  `aegis#` desde la salida serie de QEMU.
- **Resultado** = `t1 − t0`.

Incluye, por tanto: creación del proceso QEMU, inicialización de la máquina
virtual, carga y descompresión del kernel, desempaquetado del initramfs y
arranque del init/shell hasta que imprime el prompt y lo vacía (flush) a la
serie.

No incluye: compilar/generar kernel o initramfs, los comandos enviados
después del prompt, ni el apagado de la VM.

Detalles de detección:

- La serie va por stdio del proceso QEMU
  (`-display none -monitor none -serial stdio`): sin ventana, sin monitor
  multiplexado y sin sockets/pty intermedios.
- El host lee con `select()` + lecturas no bloqueantes (despierta en cuanto
  hay datos; no hay polling de granularidad fija) y busca el prompt sobre el
  buffer acumulado, así que un prompt partido entre dos lecturas
  (`aeg` + `is#`) también se detecta.
- La búsqueda es literal sobre el flujo serie. **El prompt debe ser único**:
  si `aegis#` apareciera antes en el log del kernel/init, la medida se
  cortaría ahí. No imprimir esa cadena en mensajes de arranque.
- Latencia de detección: la de planificación/lectura del host tras el último
  byte del prompt (normalmente ≪ 1 ms–pocos ms). Es parte del método y es la
  misma para todas las series comparadas.

### Comando QEMU (por defecto, x86_64)

```text
qemu-system-x86_64 -accel <kvm|tcg> -m 512M -smp 1 \
  -kernel <kernel> -initrd <initramfs> \
  -append 'console=ttyS0,115200 panic=-1' \
  -display none -monitor none -serial stdio -no-reboot
```

- Arranque directo de kernel (`-kernel`/`-initrd`): no hay firmware/BIOS ni
  bootloader en la medida. Si algún día se mide con disco/UEFI, es otra
  serie, no comparable con esta.
- `--arch aarch64` cambia a `qemu-system-aarch64 -machine virt
  -cpu cortex-a57` y `console=ttyAMA0,115200`.
- `--append` sustituye la cmdline completa; `--append-extra` añade al final
  (p. ej. `rdinit=/init` si el init no es el `/init` por defecto del
  initramfs, o la ruta del shell Rust si no vive en `/init`).
- `panic=-1` + `-no-reboot`: si el kernel entra en panic, QEMU sale y el run
  se marca fallido enseguida en vez de esperar al timeout.
- `--accel auto` (defecto) resuelve **una sola vez** antes de medir: `kvm`
  si `/dev/kvm` es accesible, si no `tcg`. Queda registrado en el resumen.
  TCG y KVM difieren en órdenes de magnitud: **nunca comparar ni mezclar**
  series con distinto accel (ni distinta memoria/vCPU/cmdline).
- Ojo con `quiet` en la cmdline: imprimir el log del kernel por serie es
  lento (sobre todo en TCG) y forma parte del arranque tal como se entrega.
  El defecto no lleva `quiet` (depurable); si se añade, es otra configuración
  y hay que declararla.

### Tras el prompt: comprobación de que la shell responde

Ver el prompt no basta (podría imprimirlo un init que luego muere). Tras
t1 se envían por la serie, esperando un prompt **nuevo** tras cada uno
(búsqueda desde el offset previo al envío, para no contar el prompt ya en
pantalla ni el eco del comando):

```text
echo aegis-boot-ok
uname -a
cat /proc/uptime
```

Un run solo es `ok` si los tres comandos completan. Se guarda la salida de
cada uno en el resumen JSON.

Datos complementarios por run:

- `time_to_first_byte_s`: spawn → primer byte serie (aproxima cuándo el
  kernel empieza a hablar por consola; la diferencia con t1 es, a grandes
  rasgos, kernel + initramfs + init/shell).
- `guest_uptime_s`: primer campo de `/proc/uptime`. Su origen es el arranque
  del kernel dentro del guest y se lee después de tres comandos, así que
  **no** es intercambiable con la medida del host; sirve como contraste
  (p. ej. `time_to_prompt_s − guest_uptime_s` aproxima el coste previo al
  reloj del kernel: spawn de QEMU + carga del kernel, menos el tiempo de los
  comandos posteriores al prompt).

### Repetición y estadística

- `--runs N` (defecto 5) repeticiones medidas y `--warmup W` (defecto 0)
  arranques previos de calentamiento excluidos de las estadísticas
  (caché de páginas del host para kernel/initramfs, etc.). El warmup se
  declara antes de medir; no se descartan runs a posteriori.
- Se reportan **mediana** (titular), mínimo, máximo, media y desviación
  típica de `time_to_prompt_s` sobre los runs correctos, y la mediana del
  uptime del guest. La mediana es el titular porque el ruido del host
  (planificación, E/S) produce colas largas que la media exagera.
- Los runs fallidos cuentan y se listan con su error y su log; la mediana se
  calcula solo sobre los correctos y el proceso sale con código 1 si hubo
  algún fallo (2 si falta QEMU o un artefacto, 0 si todo ok).
- Para un número publicable: `--runs 10 --warmup 1` como mínimo, host sin
  carga apreciable, y repetir la serie entera si se sospecha ruido.

### Timeout y limpieza

- `--timeout` (defecto 60 s): espera máxima del primer prompt.
  `--command-timeout` (defecto 10 s) por comando.
- Cada QEMU corre en su propio grupo de procesos
  (`start_new_session=True`). Al terminar un run —ok, fallo, timeout o
  Ctrl-C— se intenta primero el apagado amable (`poweroff -f` por la serie,
  gracia `--shutdown-timeout`, defecto 3 s; `--shutdown-command ''` lo
  omite) y después SIGTERM y, si hace falta, SIGKILL al grupo entero.
  No deben quedar procesos QEMU residuales entre runs.

### Salidas

Por defecto en `logs/boot-measure/<AAAAMMDD-HHMMSS>/` (relativo a la raíz
del proyecto; `--log-dir` lo cambia, `--no-logs` lo desactiva):

- `run-NN.log` / `warmup-NN.log`: cabecera con el comando QEMU exacto y el
  resultado, la serie completa tal como llegó y, si lo hubo, el stderr de
  QEMU.
- `summary.json`: definición de la medida, host, versión de QEMU, comando
  exacto, accel, memoria/vCPU, cmdline, y de kernel e initramfs ruta,
  tamaño y SHA-256 (una sola vez; `--no-hash` lo omite) para que la serie
  quede atada a unos artefactos concretos. Incluye cada run con sus tiempos,
  salidas de comandos, error y código de salida de QEMU, y las estadísticas.
  `--json <ruta>` escribe además una copia donde se pida.

## Uso

```bash
# Ver el comando exacto sin ejecutar nada (no exige QEMU ni artefactos):
scripts/measure-boot.py --dry-run \
    --kernel artifacts/vmlinuz \
    --initramfs artifacts/initramfs.cpio.gz \
    --append-extra 'rdinit=/init'

# Medición estándar:
scripts/measure-boot.py \
    --kernel artifacts/vmlinuz \
    --initramfs artifacts/initramfs.cpio.gz \
    --append-extra 'rdinit=/init' \
    --runs 10 --warmup 1
```

Requisitos del guest para que la medida sea válida:

1. La consola del kernel y la shell van a la serie (`console=ttyS0,...` y la
   shell sobre `/dev/console`).
2. El prompt es exactamente `aegis#` (o se pasa `--prompt`), aparece una
   sola vez antes de estar lista la shell, y se vacía a la serie sin esperar
   a un salto de línea (flush/`write` directo).
3. La shell acepta líneas terminadas en `\n` y responde a
   `echo`/`uname -a`/`cat /proc/uptime` (o se pasan otros `--command`), y
   `poweroff -f` apaga o al menos no cuelga (si no, `--shutdown-command ''`).

## Cómo reportar un resultado

Plantilla mínima (rellenar desde `summary.json`):

| Campo | Valor |
|---|---|
| Fecha / host | … |
| QEMU (versión) / accel | … / kvm·tcg |
| Kernel (SHA-256, tamaño) | … |
| Initramfs (SHA-256, tamaño) | … |
| Cmdline / memoria / vCPU | … |
| Runs (warmup) / fallos | 10 (1) / 0 |
| **spawn → `aegis#`: mediana** | **… s** |
| min / max / desv. | … / … / … s |
| uptime guest (mediana) | … s |
| Logs | `logs/boot-measure/<…>/` |

Comparaciones válidas solo entre series con igual accel, memoria, vCPU,
cmdline y método; lo que cambie (kernel, initramfs, init) es justo lo que se
quiere medir y queda identificado por su SHA-256.

## Validación de la herramienta

En el entorno donde se escribió (2026-12-07) **no hay QEMU instalado** ni
artefactos en `artifacts/`, así que no existe todavía una medición real de
AEGIS-OS. Lo que sí se probó:

- `--help` y `--dry-run` (x86_64 y aarch64): imprimen configuración y
  comando exacto sin exigir QEMU ni ficheros; exit 0.
- Sin QEMU / con kernel inexistente en modo real: error claro, exit 2, sin
  medir nada.
- Lógica completa contra un QEMU falso en `/tmp` (script que imprime log,
  entrega el prompt partido en dos lecturas `aeg`+`is#`, responde a los tres
  comandos y a `poweroff -f`): 1 warmup + 3 runs, mediana calculada sobre
  los 3 runs (0.449 s en esa prueba sintética; **no** es un arranque real),
  uptime parseado, logs y `summary.json` escritos, exit 0.
- Timeout contra un falso QEMU que nunca da prompt: run marcado fallido al
  vencer `--timeout 1`, log guardado, proceso limpiado sin residuales,
  exit 1.

Pendiente para la primera medición real: disponer de `qemu-system-x86_64`
(o aarch64), kernel e initramfs en `artifacts/`, y ejecutar la medición
estándar de arriba; el resultado se anota con la plantilla de este documento.
