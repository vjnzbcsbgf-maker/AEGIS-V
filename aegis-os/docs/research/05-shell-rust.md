# 05 — Shell principal en Rust (aegis-shell)

Subagente 5/20. Crate standalone en `staging/crates/aegis-shell/`, sin tocar
AEGIS-V, sin push, sin apt.

## Qué se construyó

`aegis-shell` 0.1.0: un solo `src/main.rs` (~1080 líneas con tests), edición
2021, **cero dependencias** — no hay sección `[dependencies]` en el
`Cargo.toml`. Solo `std`, más tres símbolos de libc declarados con
`extern "C"` (`signal`, `sync`, `isatty`); en musl estático forman parte del
propio binario, no añaden dependencia dinámica.

- Prompt `aegis# ` (siempre, también por pipe, para que la consola serie y
  las pruebas se vean igual; `AEGIS_SHELL_NO_PROMPT=1` lo suprime).
- Lee líneas de stdin. En consola serie la tty trabaja en modo canónico:
  backspace/Ctrl-U/Ctrl-C los resuelve la line discipline del kernel, sin
  necesidad de raw mode.
- Al arrancar fija valores por defecto si faltan: `PATH=/bin:/usr/bin`,
  `HOME=/root`, `SHELL=/bin/aegis-shell`, `PWD`.
- Modos extra: `aegis-shell -c "comando"` (sale con el status del comando),
  `--help`, `--version`.

## Builtins

| Builtin | Notas |
|---|---|
| `help [tema]` | lista o detalle de un builtin |
| `echo [-n] [-e]` | `-e` interpreta `\n \t \\` |
| `pwd` | directorio actual real |
| `cd [dir\|-\|~]` | sin arg → `$HOME`; `-` → `$OLDPWD` y lo imprime; mantiene `PWD`/`OLDPWD` |
| `ls [-a] [-l] [ruta...]` | builtin propio (no BusyBox): ordenado, sufijos `/` dir, `@` symlink, `*` ejecutable; `-l` tipo+tamaño+destino de symlink. Opciones no soportadas → error que sugiere el `ls` de BusyBox por ruta |
| `cat [fichero...\|-]` | binario-seguro (`io::copy`); sin args lee stdin |
| `uname [-a\|-s\|-n\|-r\|-v\|-m]` | de `/proc/sys/kernel/{ostype,hostname,osrelease,version}`; `-m` es `env::consts::ARCH` (arquitectura del binario) |
| `uptime` | `/proc/uptime` + load average de `/proc/loadavg` |
| `clear` | ANSI `ESC[2J ESC[H` |
| `env` | entorno ordenado |
| `export [NOMBRE=valor...]` | sin args lista como `export K='v'`; valida identificadores. También `NOMBRE=valor` suelto asigna |
| `true` / `false` | status 0 / 1 |
| `history [-c]` | en memoria, numerado; `!!` y `!n` repiten (se imprime la expansión) |
| `exit [código]` | ver protección PID 1 abajo |
| `poweroff` / `reboot` | ver abajo |

Los builtins `ls/cat/uname/uptime/...` **sombrean** a los applets de
BusyBox; para forzar BusyBox: `/bin/ls` (si es el symlink) o `busybox ls`.

## Comandos externos

fork/exec vía `std::process::Command`, heredando stdin/stdout/stderr (la
consola serie). Si el nombre no lleva `/`, se busca un ejecutable en
`$PATH` (defecto `/bin:/usr/bin`); con `/` se ejecuta tal cual. Códigos
convencionales: **127** no encontrado, **126** no ejecutable, **128+señal**
si el hijo muere por señal. Ojo: con el `PATH` por defecto no se encuentran
herramientas de `/sbin` y `/usr/sbin`; si el init quiere exponerlas, que
exporte `PATH=/bin:/usr/bin:/sbin:/usr/sbin` antes de lanzar la shell
(`poweroff`/`reboot` builtin no dependen de eso, buscan en `/sbin`
directamente).

## Sintaxis

- Comillas simples literales, dobles con expansión y escapes `\" \\ \$`,
  `\` escapa el siguiente carácter fuera de comillas.
- `;` separa comandos (respetando comillas). Si un comando es interrumpido
  con Ctrl-C, no se ejecuta el resto de la línea.
- Expansión `$VAR`, `${VAR}`, `$?` (status anterior) fuera de comillas
  simples; `~` inicial → `$HOME`; `#` al inicio de token = comentario.
- Comilla sin cerrar → error, no se ejecuta nada de ese segmento.
- **No soportado todavía, con error explícito** (no se ejecuta mal en
  silencio): pipes `|`, redirecciones `> <`, `&`/`&&`/`||`, globbing,
  job control, sustitución de comandos, flechas de historial (no hay raw
  mode), historial persistente en fichero.

## Ctrl-C

Sin crates de señales: handler C mínimo que solo hace un store atómico.

- Mientras corre un hijo, la shell pone `SIGINT` en `SIG_IGN` y el hijo lo
  restaura a `SIG_DFL` vía `pre_exec` (patrón clásico): Ctrl-C en la tty
  mata al hijo, la shell imprime `^C`, status 130, y sigue viva.
  **Verificado** enviando SIGINT al grupo de procesos durante un `sleep 30`
  externo: volvió al prompt al instante con `status=130`.
- En el prompt es básico: `signal()` en glibc/musl usa `SA_RESTART`, así
  que la lectura se reanuda; la línea siguiente se descarta con `^C` y
  status 130. Mejora futura: `sigaction` sin `SA_RESTART` o lectura con
  `poll` + self-pipe.
- `SIGQUIT` se ignora en la shell y se restaura en los hijos.

## Si la shell es PID 1

Salir como PID 1 = kernel panic, así que:

- `exit` sin `--force` se niega con explicación (usar `poweroff`/`reboot`).
- EOF en stdin no mata el proceso: espera 1 s y reintenta (la consola serie
  puede reabrirse). Fuera de PID 1, EOF termina con el último status.

## poweroff / reboot

1. `sync()`.
2. Primer ejecutable de `/sbin/<acción>`, `/bin/<acción>`, `/usr/bin/<acción>`
   con `-f` (imprescindible si somos PID 1: sin `-f`, BusyBox solo señalaría
   al init, que somos nosotros).
3. Fallback magic sysrq: `o` (poweroff) / `b` (reboot) en
   `/proc/sysrq-trigger` — requiere root y `CONFIG_MAGIC_SYSRQ`.
4. Si todo falla: error claro y la shell **sigue viva** (nunca sale dejando
   el sistema sin shell). No se probaron en el host, obviamente.

## Integración en el Alpine mínimo (propuesta, no aplicada)

```sh
# en el rootfs
install -m 0755 aegis-shell /bin/aegis-shell
echo "/bin/aegis-shell" >> /etc/shells
# root con esta shell en /etc/passwd:  root:x:0:0:root:/root:/bin/aegis-shell
```

- Como shell de login tras getty en serie: `ttyS0::respawn:/sbin/getty -L ttyS0 115200 vt100`
  en `/etc/inittab` (BusyBox init), con root usando aegis-shell.
- O directa sin login (consola serie = acceso root físico, asumirlo):
  `ttyS0::respawn:/bin/aegis-shell` en inittab, o `exec /bin/aegis-shell`
  desde el init propio. La protección PID 1 cubre este caso.
- Requiere `/proc` montado para `uname`/`uptime` (y sysrq); sin `/proc`,
  `uname` imprime `unknown` y `uptime` da error, el resto funciona.

## Build musl estático

```sh
rustup target add x86_64-unknown-linux-musl   # o aarch64-unknown-linux-musl
RUSTFLAGS='-C target-feature=+crt-static' \
  cargo build --release --target x86_64-unknown-linux-musl
file target/x86_64-unknown-linux-musl/release/aegis-shell  # "statically linked"
```

Perfil release ya ajustado para tamaño: `opt-level="s"`, LTO,
`codegen-units=1`, `panic="abort"`, `strip=true`.
**No ejecutado aquí**: el host solo tiene instalado
`x86_64-unknown-linux-gnu` y no se instaló nada (sin apt; tampoco se tocó el
toolchain). Hay que verificar el build musl y el arranque en QEMU/serie en
la fase de integración.

## Verificación (host, target gnu)

`cargo` no está en el `PATH` del host: está en `~/.cargo/bin`
(rustc/cargo 1.100.1). Con `export PATH="$HOME/.cargo/bin:$PATH"`:

- `cargo check` — limpio, sin warnings.
- `cargo clippy` — limpio.
- `cargo test` — 6/6 (split por `;` con comillas, operadores no soportados,
  comillas+expansión+`$?`, escapes/comentarios, comilla sin cerrar,
  asignaciones).
- Prueba pedida, echo por pipe:
  ```
  $ printf 'echo hola aegis\n' | ./target/debug/aegis-shell
  aegis# hola aegis
  aegis#        (exit=0)
  ```
- Pipe amplio: `help`, comillas simples/dobles con `$HOME`, `;`,
  `export` + `$VAR`/`${VAR}`, `cd /tmp; pwd; cd -`, `uname -a`,
  `uptime`, `ls -l`, `cat Cargo.toml`, `false/true` + `$?`, `history` +
  `!!`, comando inexistente → 127, externo por PATH (`id -u`, `basename`),
  externo por ruta (`/bin/echo`), `ls | grep x` → error explícito, `env`,
  `clear`, `exit 3` → el proceso sale con 3. Todo correcto.
- Ctrl-C: SIGINT al grupo durante `sleep 30` externo → `^C`, prompt
  inmediato, `status=130`, shell viva.
- `cargo build --release` (gnu, host): binario de **413K** stripped;
  referencia de tamaño, el musl estático hay que medirlo al construirlo.

## Limitaciones y siguiente paso sugerido

1. Pipes y redirecciones (fork manual con `pipe2`/`dup2` vía `extern "C"` o
   `Command` con `Stdio::piped` encadenado) — es lo que más se echará en
   falta frente a BusyBox `ash`.
2. Edición de línea con flechas/historial: raw mode con `tcgetattr/tcsetattr`
   vía `extern "C"`, solo cuando stdin es tty; mantener el modo canónico
   como fallback serie.
3. `&&`/`||`, globbing básico, historial en `~/.aegis_history`.
4. Verificar build musl estático + arranque real (QEMU `-serial stdio` o
   hardware) y tamaño final en el rootfs.
