# 06 — Shell unificada Linux / AEGIS

Rol 6/15 (Shell). Inspeccionado: shell Rust de AEGIS-OS
(`AEGIS-OS/staging/crates/aegis-shell/src/main.rs`, 1.080 líneas, cero
dependencias), `aegis-utils` (multicall), shell invitada
`AEGIS-QEMU/guest/shell.aegis` (285 líneas) y mini-OS invitado
`AEGIS-QEMU/guest/os.aegis` (1.668 líneas). Este documento define el
contrato; no se ha modificado código.

## Veredicto

Una sola experiencia de uso, **dos backends**, sin fingir que son lo mismo:

- **Linux** (`/bin/aegis-shell`, ya en la rootfs de AEGIS-LINUX y shell de
  root en `/etc/passwd`): shell real con procesos, `$PATH`, BusyBox
  (`sh -> /bin/busybox`) y `aegis-utils` como respaldo.
- **Guest AEGIS-V** (`guest/shell.aegis`): programa bytecode sin procesos,
  sin filesystem, sin entorno; solo ecalls `putc/getc/exit/ticks/puts`.

Lo que se unifica es el **contrato visible**: prompt, banner, nombres y
semántica de los comandos comunes, formato de `help`, formato de error,
códigos de estado y edición de línea. Lo que no existe en el guest
(`cd`, `ls`, pipes reales…) se declara no soportado con el mismo mensaje
que en Linux, nunca se simula con datos falsos.

Base guest elegida: **`shell.aegis`**, no `os.aegis`. Ya usa el prompt
`aegis# `, un solo `puts` (ecall 5) por mensaje, `.asciz` y comparación
`strcmp/strprefix` reutilizable. De `os.aegis` se portan comandos
(`version`, `info`, `clear`, `halt`, alias `?`/`quit`), no su técnica
(prompt `aegis> ` divergente, mensajes carácter a carácter con `putc`,
buffer de 64 B frente a 127 B, trampolines `relay_*`).

## Estado actual (honesto)

| Aspecto | Linux (Rust) | Guest (`shell.aegis`) | Guest (`os.aegis`) |
|---|---|---|---|
| Prompt | `aegis# `, 1 `write(2)` en ASM | `aegis# `, 1 `puts` | `aegis> `, 7 `putc` |
| Comandos | 17 builtins + externos por `$PATH` | `help echo uname uptime exit` | `help/? version/ver info ticks uptime echo clear halt exit/quit` |
| Sintaxis | comillas, `;`, `$VAR/${VAR}/$?`, `~`, `#`, `!!`/`!n` | línea literal; solo `echo` toma resto | línea literal; solo `echo` toma resto |
| Pipes/redirección | error explícito | `unknown command` (sin detectar operador) | idem |
| Edición | modo canónico tty (kernel: backspace, Ctrl-C) | manual: eco, backspace/DEL, Ctrl-C, Ctrl-D, tab→espacio, CRLF | manual similar + BEL si buffer lleno |
| Estado `$?` | sí (127 no encontrado, 126 no ejecutable, 128+señal) | no existe | no existe |
| Historial | en memoria, sin límite, sin flechas | no | no (sí cuenta comandos) |
| Salida | `exit` protegido si PID 1; EOF no mata a PID 1 | `exit`/Ctrl-D → ecall 3 | `exit/quit`, `halt` → opcode HALT |
| Datos | `/proc` real (`uname`, `uptime`) | `uname` fijo, `uptime` = ticks crudos | ticks reales, resto fijo |

Medido en Uno Q (log AEGIS-OS): arranque `aegis-shell -c echo` mediana
**1,90 ms**; binario aarch64 461.704 B, x86_64 en rootfs 520.952 B.

## Contrato unificado

1. **Prompt fijo `aegis# `** (7 bytes) en ambos. Sin cwd, usuario, color
   ni estado: cada adorno cuesta syscalls/formato en Linux y bytes/ecalls
   en el guest, y rompe los tests por consola serie. `AEGIS_SHELL_NO_PROMPT=1`
   se mantiene en Linux para scripts.
2. **Banner de una línea** al arrancar en interactivo:
   `AEGIS shell (help)` en guest; en Linux lo imprime el init, la shell no
   (así `-c` y pipes quedan limpios). No unificar a la fuerza.
3. **`help`** lista solo comandos que existen en ese backend, mismo
   formato `nombre<espacios>descripción`, en español. Hoy el guest está
   en inglés y Linux en español: unificar a español (ojo: en
   `shell.aegis` las longitudes de `puts` están escritas a mano con
   `addi r12`; cambiar textos exige recalcularlas o añadir al ensamblador
   una longitud de etiqueta).
4. **Errores** con prefijo único: `aegis: <comando>: <motivo>`.
   Desconocido: `aegis: <nombre>: comando no encontrado` (Linux ya casi;
   guest hoy dice `unknown command: <línea entera>`).
5. **Estado** interno en ambos: 0 ok, 1 error genérico, 2 sintaxis,
   127 no encontrado. En Linux además 126/128+señal. En el guest el
   estado solo se observa vía `$?` cuando se implemente (abajo).
6. **Edición**: backspace/DEL borra, Ctrl-C cancela la línea e imprime
   `^C` y reprompt, Ctrl-D con línea vacía sale (Linux: salvo PID 1),
   CR/LF/CRLF = un Enter, línea vacía solo reprompt. El guest ya lo
   cumple; Linux lo delega a la line discipline — hay que verificar que
   el init de AEGIS-LINUX deja la consola en modo canónico con eco, o el
   comportamiento divergirá.
7. **Operadores no soportados** (`| > < &` fuera de comillas) dan error
   explícito idéntico, nunca se ejecutan mal en silencio. Linux ya lo
   hace; al guest hay que añadirle la detección antes del dispatch.

## Comandos

### Núcleo común (misma semántica en ambos)

| Comando | Linux hoy | Guest hoy | Definición |
|---|---|---|---|
| `help [tema]` | sí | sí, sin tema | tema opcional; guest puede ignorar tema con error claro |
| `echo [-n] texto` | sí, también `-e` | resto literal, sin `-n` | guest: añadir `-n`; `-e` solo Linux |
| `uname [-a]` | `/proc` real | texto fijo | guest: `AEGIS-QEMU AEGIS-V <ver>`; no inventar kernel/host |
| `uptime` | `/proc/uptime` + load | ticks crudos | guest: `<n> ticks`; no convertir a segundos sin frecuencia de tick definida |
| `clear` | ANSI `ESC[2J ESC[H` | no (sí en `os.aegis`) | portar de `os.aegis`, con un solo `puts` |
| `version` | `--version`, no builtin | no (sí en `os.aegis`) | builtin en ambos: `aegis-shell <ver> (linux\|aegis-v)` |
| `true` / `false` | sí | no | guest: trivial, fija estado 0/1; necesarios para `&&`/`\|\|` y `$?` |
| `exit [código]` | sí, protegido PID 1 | sí, sin código | guest: aceptar código → ecall 3 |
| `history` | sí, `!!`/`!n` | no | guest: fase 2 (anillo 8×128 B = 1 KiB en memoria guest, viable) |

### Solo Linux (requieren procesos/FS/`/proc`/entorno)

`pwd`, `cd [-|~]`, `ls [-a] [-l]`, `cat`, `env`, `export`, `NOMBRE=valor`,
`poweroff`, `reboot`, y todo externo por `$PATH`: applets de
`aegis-utils` (`ps df free hostname mount umount dmesg` y versiones
completas de `ls/cat/echo/uname/uptime`) y BusyBox para el resto.
En el guest estos nombres responden `comando no encontrado`, no un
directorio fingido.

Conflicto a resolver: los builtins `ls/cat/echo/uname/uptime` **sombrean**
a los applets más completos de `aegis-utils` (`ls -h`, `cat -n`, `echo -E`
fallan en el builtin aunque el applet los soporta). Definición: el builtin
atiende solo el subconjunto que implementa; ante una opción no soportada,
**delega** ejecutando el applet externo en vez de dar error. Se conserva
el camino rápido sin fork para lo común y la compatibilidad total.

### Solo guest (sin equivalente honesto en Linux)

`info` (boot ticks, ticks actuales, comandos ejecutados, buffer),
`ticks`, `halt` (opcode HALT, sin código de salida) y alias `?`, `quit`,
`ver`. En Linux `info` puede ser alias de `uname -a; uptime` si se quiere
simetría de nombres, pero `halt` ≠ `poweroff`: no mapearlos.

## Sintaxis por niveles

- **Nivel A (garantizado en ambos, hoy casi)**: un comando por línea,
  espacios de sobra recortados, `echo` con resto literal.
- **Nivel B (Linux hoy; guest fase 2)**: `;` entre comandos, `$?`,
  `&&`/`||`. En el guest es viable pero exige reestructurar el dispatch:
  hoy compara la línea entera contra `.asciz`; hay que pasar a
  segmento (puntero+longitud) y un registro de estado. Es el cambio
  estructural principal del guest; hacerlo una vez y bien.
- **Nivel C (solo Linux)**: comillas simples/dobles, `$VAR`, `~`, `#`
  comentario, `!!`/`!n`, asignaciones. En el guest, sin entorno ni
  historial, aportarían poco; no portar salvo historial (arriba).

## Pipes: viabilidad

### Linux — sí, es la carencia principal

Hoy `ls | grep x` da error explícito; el rodeo actual es `sh -c '...'`
(BusyBox ash), que funciona pero saca al usuario de la shell propia.
Implementación definida, sin dependencias nuevas (mismo patrón
`extern "C"` ya usado para `signal/sync/isatty`):

1. Parser: la línea pasa a lista de pipelines; cada pipeline es lista de
   etapas (argv + redirecciones), separadas por `|` fuera de comillas;
   `;`, `&&`, `||` separan pipelines. Esto sustituye el rechazo actual
   de `| > < &` en `split_commands`.
2. Ejecución con `pipe2`/`fork`/`dup2`/`waitpid` crudos, no
   `Command::piped` encadenado: hace falta control de fds y de señales
   por etapa. Cada etapa es un hijo; la última hereda stdout.
3. **Builtins en pipeline corren en el hijo** (fork, `dup2`, ejecutar
   builtin, `_exit(estado)`): así `echo hola | cat` funciona y un
   `cd /tmp | cat` no cambia el cwd del padre, como en POSIX. Builtin
   único sin pipe sigue en proceso (imprescindible para `cd`/`export`).
4. Estado del pipeline = estado de la última etapa (POSIX; sin
   `pipefail` en v1). Ctrl-C: padre ignora SIGINT mientras espera,
   hijos con SIGINT por defecto — el patrón ya existe para externos.
5. **Corregir SIGPIPE**: el runtime de Rust lo pone en `SIG_IGN` y las
   disposiciones ignoradas sobreviven al `exec`, así que hoy los hijos
   externos heredan SIGPIPE ignorado. En el `pre_exec`/hijo hay que
   restaurar `SIGPIPE` a `SIG_DFL` (como ya hace `aegis-utils`), o
   `ps aux | head` no terminará limpio.
6. Redirecciones `>`, `>>`, `<`, `2>`, `2>&1` van en el mismo trabajo:
   es el mismo plumbing de fds en el hijo antes del exec. `&`/job
   control quedan fuera (exigen SIGCHLD, grupos de proceso y
   `tcsetpgrp`; no compensan en consola serie).

Coste: moderado y localizado (parser + ejecutor), con tests unitarios del
parser y de sesión (`echo a | cat`, `ls /nope | cat; echo $?`,
`cat < fichero > copia`). Riesgo principal: fugas de fds y zombies si un
`fork` falla a mitad; cerrar todos los extremos de pipe en padre e hijos
y `waitpid` por cada hijo creado, también en rutas de error.

### Guest — no como pipe Unix; no prioritario

No hay procesos ni fds: los comandos son rutinas que escriben directo a
la UART vía ecall. Un pipe real es imposible sin multitarea. Solo cabría
un **pseudo-pipe en memoria** (`echo x | cat` capturando la salida de una
rutina en un buffer y pasándola como entrada a la siguiente), lo que
exige refactorizar todos los comandos a un sumidero abstracto
(UART o buffer) y una fuente abstracta — reescritura grande en
ensamblador para un beneficio cosmético, con riesgo de romper la shell
verificada. **Decisión: el guest rechaza `|` con el error unificado** y
la composición se hace con `;` (nivel B). Si algún día se quiere, el
diseño es ese sumidero/fuente, y solo entre builtins puros
(`echo/help/uname/uptime` → `cat` y un futuro `grep`).

## Prompt rápido

Reglas que ya se cumplen y hay que proteger:

- Linux: prompt con `asm_write_all` — una syscall `write` cruda
  (x86-64 `syscall`, aarch64 `svc`), sin lock de stdout ni formato.
  No añadir cwd/usuario/color al prompt: `getcwd` + formato por reprompt
  es justo el coste que este diseño evita. El arranque (1,90 ms mediana
  en Uno Q) domina sobre el reprompt; optimizar ahí es tema de
  init/binario, no de prompt.
- Guest: un `puts` de 7 bytes por prompt y uno por banner. No volver al
  `putc` por carácter de `os.aegis` (7 ecalls por prompt, ~100 por
  banner). Eco por carácter sí es inevitable (1 `putc` por tecla).
- Medir **prompt-a-prompt** (Enter → siguiente prompt visible) además del
  arranque `-c`, en serie real y en QEMU; sin esa medida no afirmar
  latencias de reprompt. En el guest, el polling de `getc` quema pasos
  de VM en espera: es coste del host, no del prompt, pero conviene
  declararlo (sin interrupciones no hay alternativa en la SPEC actual).

## Qué falta (priorizado)

**P0 — unificar sin reescribir**
1. Guest: portar `clear`, `version`, `info`, `ticks`, `halt`, alias
   `?`/`quit`/`ver` desde `os.aegis` a `shell.aegis` (con `puts`).
2. Guest: errores y `help` en español con formato `aegis: …`;
   detección de operadores no soportados con el mensaje de Linux.
3. Linux: delegación de builtins a `aegis-utils` ante opciones no
   soportadas (`ls -h`, `cat -n`, `echo -E`).
4. Verificar modo canónico+eco de la consola en el init de AEGIS-LINUX
   y sesión guionizada idéntica en ambos backends (mismos comandos
   núcleo, misma salida salvo datos de plataforma).

**P1 — sintaxis y pipes**
5. Linux: pipes + redirecciones + `&&`/`||` según el diseño de arriba,
   con SIGPIPE restaurado en hijos.
6. Guest: dispatch por segmento, estado interno, `;`, `$?`,
   `true`/`false`, `exit [código]`, `echo -n`.
7. Linux: Ctrl-C en el prompt sin descartar la línea siguiente
   (`sigaction` sin `SA_RESTART` o `poll`+self-pipe; hoy `signal()`
   reanuda la lectura y se pierde una línea).

**P2 — comodidad**
8. Historial con flechas: Linux exige raw mode (`tcgetattr/tcsetattr`
   vía `extern "C"`, solo si stdin es tty, canónico como fallback);
   guest exige parsear `ESC [ A/B` + anillo de historial. Hacerlo en
   ambos o en ninguno para no divergir. Capar el historial Linux
   (hoy `Vec` sin límite) y valorar persistencia en `~/.aegis_history`
   solo si hay rootfs escribible.
9. Globbing básico y `~usuario` en Linux; completar texto con Tab en
   ambos (hoy el guest convierte tab en espacio; Linux lo deja al tty).
10. Guest: subir buffer de línea si se quiere paridad de uso (127 B
    basta para el núcleo; `os.aegis` con 64 B se queda corto para
    `echo` largo).

**Fuera de alcance declarado**: job control, sustitución de comandos
`$(...)`, funciones, scripting completo (para eso está `sh` de BusyBox
en Linux), pipes en el guest, y cualquier simulación de filesystem o
procesos dentro de la VM.
