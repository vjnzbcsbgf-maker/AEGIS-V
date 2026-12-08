# Guest OS mínimo (`guest/os.aegis`)

Un mini-OS invitado en ensamblador AEGIS-V64 para AEGIS-QEMU: banner de
arranque, inicialización mínima, bucle de comandos por UART, lectura del
timer y salida limpia. Es independiente del shell (`guest/shell.aegis`):
comparte la idea (prompt + comandos por ecall) pero no código ni estado.

## Qué es

- Un único programa guest autocontenido (1.441 words ya ensamblado) que corre
  sobre el intérprete de la SPEC usando solo cuatro ecalls:
  `1=putc`, `2=getc`, `3=exit`, `4=ticks`.
- Arranque (`_start`): fija el buffer de línea en `0x8000`, limpia el
  estado, captura los *boot ticks* con `ecall 4`, imprime el banner y el
  prompt `aegis> `.
- Bucle principal (`read_loop`): *polling* de `getc` (devuelve `-1` si no
  hay entrada; se reintenta), eco de caracteres imprimibles, edición
  básica de línea y despacho del comando al pulsar Enter.
- Despacho (`execute_command`): compara el buffer carácter a carácter
  contra cada comando conocido; si ninguno coincide, responde
  `unknown command: <línea>` y sugiere `help`.

## Qué no es (no es Linux)

- No es Linux ni un kernel real: no hay procesos, ni scheduler, ni
  memoria virtual, ni filesystem, ni red, ni drivers, ni ABI de syscalls
  tipo POSIX. Los únicos "dispositivos" son la UART y el timer que el
  host expone vía ecall.
- No hay interrupciones: la entrada se espera por *polling*, así que sin
  entrada el guest consume pasos de VM girando en `read_loop` (en un
  `run(max_steps)` eso termina en `StepLimit`, no en un cuelgue del host).
- No hay multitarea ni aislamiento: un solo hilo de ejecución, un solo
  buffer de línea, estado en registros fijos. No usa la tabla de
  capabilities; la única protección es la que dé el host (faults por
  acceso fuera de rango, verificador de bytecode).
- No carga programas: los comandos están compilados dentro del propio
  `os.aegis`. Añadir uno es editar el ensamblador, no instalar nada.

## Comandos

| Comando | Alias | Qué hace |
|---|---|---|
| `help` | `?` | Lista de comandos |
| `version` | `ver` | Banner de versión (`aegis-os 0.1 guest, not Linux`) |
| `info` | | Boot ticks, ticks actuales, comandos ejecutados y buffer |
| `ticks` | | Ticks actuales del timer (`ecall 4`), en decimal |
| `uptime` | | Ticks desde el arranque (ahora − boot ticks) |
| `echo TEXT` | | Imprime `TEXT` (todo lo que sigue a `echo `); `echo` solo imprime una línea vacía |
| `clear` | | Limpia la pantalla con secuencias ANSI (`ESC[2J ESC[H`) |
| `halt` | | Imprime `halting` y ejecuta el opcode `HALT` (para la VM sin código de salida) |
| `exit` | `quit` | Imprime `bye` y sale con `ecall 3`, código 0 |

Edición de línea:

- Backspace (`0x08`) y DEL (`0x7F`) borran el último carácter
  (eco `\b \b`).
- Ctrl-C cancela la línea actual, imprime `^C` y reprompt.
- Ctrl-D con la línea vacía sale (igual que `exit`); con texto, se ignora.
- CR, LF y CRLF cuentan como un solo Enter (un flag traga el LF tras CR).
- Solo se aceptan ASCII imprimibles (32–126); el resto se ignora.
- La línea admite 64 caracteres; al llenarse, cada carácter extra suena
  BEL (`0x07`) y se descarta.
- Una línea vacía solo reprompt; no cuenta como comando.

Ejemplo de sesión:

```text
AEGIS-OS guest 0.1 (AEGIS-V64)
init: uart ok, timer ok, buffer @32768
type 'help' for commands, 'exit' to quit

aegis> echo hola
hola
aegis> info
info:
  boot ticks:   5
  now ticks:    1864
  commands run: 2
  line buffer:  64 bytes @ 32768
aegis> exit
bye
```

## Requisitos y supuestos

- **Memoria guest ≥ 33.280 bytes** (recomendado 64 KiB): el programa vive
  en offset 0 según la SPEC y el OS usa direcciones fijas fuera de él:
  buffer de línea en `0x8000..0x803F` y buffer de dígitos de
  `print_u64` en `0x8100..0x811F`. Con menos memoria, el primer
  `store8` al buffer hará fault.
- **Sintaxis del ensamblador** según la SPEC: etiquetas, comentarios
  `#`, registros `r0..r31`, pseudos `li` / `mv` / `j` / `ret`, y los
  mnemónicos en minúscula del opcode (`add`, `addi`, `sub`, `mul`,
  `divu`, `xor`, `slt`, `load8`, `store8`, `jz`, `jnz`, `jal`, `ecall`,
  `halt`). `store8 rsrc, imm(rbase)` sigue la nota de la SPEC
  (el campo `rd` lleva el registro valor).
- **Saltos lejanos por trampolines**: el `imm9` de salto solo alcanza
  ±255 instrucciones y el programa es más largo, así que los saltos
  lejanos pasan por islas de relays (`relay_*`) insertadas cada ~110
  instrucciones. Un `jal` a un relay funciona porque el relay hace `j`
  y el `ret` del destino vuelve al llamante original (`r31` intacto).
  El peor salto del archivo queda en 217 (límite 255), ya contando la
  expansión real de los dos `li` (18 words cada uno: `li` construye el
  valor por bytes con `addi` + duplicaciones).
- **Mensajes con `putc` inmediato**, sin `.asciz`/`puts`: la SPEC no
  define un pseudo `la` para obtener la dirección de una etiqueta de
  datos, y los words de datos de un `.asciz` tendrían que pasar el
  verificador de bytecode como si fueran instrucciones (el propio
  ensamblador lo advierte en su documentación). Así todo el
  programa es código verificable, a cambio de un archivo largo
  (cada carácter es `addi` + `ecall 1`, comentado con el carácter).

## Convención interna

- `r10` retorno de ecall; `r11` argumento; `r13` argumento de
  `print_u64` / índice inicial de `print_buffer_from`; `r14–r19` scratch.
- `r20` base del buffer, `r21` longitud de línea, `r22` boot ticks,
  `r23` comandos ejecutados, `r28` flag CRLF, `r29` RA guardado de
  `execute_command` (único nivel anidado), `r31` dirección de retorno.
- Las rutinas hoja (`msg_*`, `print_*`) preservan `r20–r23`, `r28`, `r29`.
- `print_u64` imprime un `u64` en decimal dividiendo por 10 (`divu`),
  guardando los dígitos en `0x8100` y emitiéndolos al revés.

## Integración

El archivo es standalone: se ensambla con `assembler::assemble` igual que
el shell. La SPEC solo prevé `guest.rs` para el shell
(`shell_program()` / `SHELL_ASM`); exponer también el OS (p. ej.
`os_program()` con `include_str!("../guest/os.aegis")`) queda para el
coordinador, porque `src/guest.rs` no es archivo de este rol.

## Verificación hecha

Sin tocar otros archivos, el OS se probó con un simulador mínimo en
Python que sigue la semántica de la SPEC (ecalls, `getc = -1` sin
entrada, ticks crecientes), con entrada guionizada: `help`, `?`,
`version`/`ver`, `info`, `ticks`, `uptime`, `echo` con y sin texto,
`clear`, comando desconocido, línea vacía, backspace, Ctrl-C, Ctrl-D,
CRLF como un Enter, buffer lleno (BEL) y salidas por `exit`, `quit` y
`halt`. Todas las sesiones terminaron con el resultado esperado
(`exited(0)` / `halted`). Queda pendiente la prueba con el ensamblador e
intérprete reales del proyecto cuando el coordinador integre.
