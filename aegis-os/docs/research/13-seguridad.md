# 13 — Seguridad: Alpine mínimo + shell Rust local como root

## Decisión de base y modelo de amenaza

AEGIS-OS es un **sistema monousuario tipo appliance**: quien tiene acceso a la
consola local (teclado/pantalla, consola serie, consola de la VM, VNC/SPICE,
consola cloud) **es root, sin login**. Esto no es un descuido a "arreglar"
después: es la decisión de producto, y todo el modelo cuelga de ella.

Consecuencias que el coordinador debe asumir explícitamente:

- **No hay frontera de seguridad entre "usuario de consola" y root.** No hay
  identidad, ni auditoría por persona, ni sesiones. Un log solo puede decir
  "alguien en consola hizo X".
- **El control de acceso real es físico/de hipervisor**: quién puede encender
  la máquina, ver su consola, adjuntar un ISO/USB o leer su disco. Si eso no
  está controlado, nada dentro del sistema lo compensa.
- Por tanto, el objetivo de seguridad **no** es proteger root de la consola,
  sino: (1) no exponer root a nadie más (red, servicios, cuentas), (2) reducir
  lo que un atacante con consola puede hacer *más allá* de la sesión (persistir,
  exfiltrar por red, pivotar), y (3) evitar accidentes destructivos del propio
  usuario.

### Riesgos principales

| Riesgo | Impacto | Mitigación (abajo) |
|---|---|---|
| Acceso físico/VM a consola = root total | Total | Bloqueo de arranque, cifrado de disco, lock de pantalla opcional |
| Servicio de red escuchando (sshd, telnet…) | Root remoto | Ningún servicio ni red por defecto |
| Contraseña por defecto/débil o cuenta extra | Entrada remota o local | Root bloqueado en shadow, sin cuentas |
| BusyBox completo como respaldo | Herramientas de ataque listas (`nc`, `wget`, `httpd`…) | BusyBox recortado por compilación, sin applets de red |
| Binarios SUID | Escalada si algún día hay usuario no-root; superficie innecesaria | Cero SUID; no instalar `busybox-suid` |
| Shell Rust como PID 1 o sin respawn | Pánico del kernel / consola muerta si crashea | Init (BusyBox/OpenRC) como PID 1, shell con `respawn` |
| Borrado/apagado accidental | Pérdida de datos | Confirmación en comandos destructivos, `sync` antes de apagar |
| Persistencia tras acceso breve a consola | Backdoor permanente | Raíz de solo lectura o verificada (ver §7, opcional) |

## 1. Shell root sin login en consola

- Lanzar la shell desde init, **nunca como PID 1**:
  ```
  # /etc/inittab (BusyBox init)
  tty1::respawn:/usr/bin/aegis-shell
  ```
  PID 1 debe ser init (recoge zombies, maneja señales, respawnea la shell si
  crashea o el usuario hace `exit`). Si la shell fuera PID 1 y muere, el
  kernel entra en pánico.
- `exit`/`logout` en la shell = init la relanza limpia. No debe caer nunca a
  un `getty`/`login` (no hay contraseñas que validar; ver §3) ni a una shell
  de rescate distinta con más superficie (ver §6).
- Entorno fijo y saneado, definido por init/la shell, no heredado:
  `PATH=/usr/bin:/bin:/usr/sbin:/sbin`, `HOME=/root`, `SHELL=/usr/bin/aegis-shell`,
  `umask 022` (o `077` si todo lo que cree el usuario debe ser privado por
  defecto; decidir una vez y documentarlo). Sin `LD_PRELOAD`/`LD_LIBRARY_PATH`.
- La shell ejecuta comandos externos con `execve` y argv separado, **sin pasar
  por `/bin/sh -c`** salvo que el usuario lo pida explícitamente. Así se evita
  inyección por metacaracteres en builtins y en rutas de archivo.
- Historial: o no se persiste, o se guarda en `/root/.aegis_history` con modo
  `600`. Nunca en un directorio legible por otros.
- **Lock de pantalla opcional** (recomendado si la máquina queda desatendida):
  builtin `lock` que exige una passphrase cuyo hash (argon2/bcrypt, nunca texto
  plano) vive en `/root/.aegis-lock` modo `600`, más bloqueo automático tras
  N minutos de inactividad. Sin esto, "dejar la consola abierta" = dejar root
  abierto. Si no se implementa, documentar que la consola debe tratarse como
  una sesión root permanente.
- Ctrl-C/Ctrl-Z deben afectar al comando en primer plano, no matar la shell.
  La shell ignora `SIGINT`/`SIGQUIT` en el prompt.

## 2. Sin red ni servicios por defecto

Estado por defecto al arrancar, verificable (ver §8):

- Solo interfaz `lo` levantada. Ethernet/Wi-Fi **abajo**, sin DHCP, sin
  IP estática, sin credenciales Wi-Fi guardadas, sin DNS configurado.
  No habilitar `networking`/`dhcpcd`/`wpa_supplicant` en el runlevel por defecto.
- **Cero puertos escuchando.** Nada de `sshd`, `telnetd`, `ftpd`, `httpd`,
  `avahi`, `dbus`, `crond`/`atd` (cron es persistencia programada: fuera por
  defecto), `syslogd` remoto, etc. En Alpine, revisar `rc-status` y dejar solo
  lo imprescindible (`devfs`, `dmesg`, `mdev`/`udev` mínimo, `hostname`,
  `bootmisc`, `sysctl`).
- Si en el futuro se activa red, que sea **opt-in explícito** desde la shell
  (builtin tipo `net on`), con cortafuegos por defecto cerrado antes de levantar
  la interfaz: `nftables` con política `drop` en `input`/`forward`, y solo
  abrir lo que el usuario pida. Activar red nunca debe arrancar servicios de
  escucha automáticamente.
- Sin NTP por defecto (implica red): aceptar que la hora puede derivar y que
  los logs locales no son evidencia fiable de tiempo. Si se activa red, NTP
  solo como cliente saliente.
- Módulos del kernel: cargar solo drivers necesarios. Considerar
  `kernel.modules_disabled=1` tras el arranque si el hardware es fijo, y
  sysctls de endurecimiento: `kernel.kptr_restrict=2`,
  `kernel.dmesg_restrict=1`, `kernel.unprivileged_bpf_disabled=1`,
  `kernel.yama.ptrace_scope=1`, `net.ipv4.ip_forward=0`. (Hoy todo es root,
  pero esto protege si algún día hay procesos sin privilegios y reduce fuga de
  información a cualquier proceso comprometido.)

## 3. Sin contraseñas débiles (sin contraseñas, punto)

- **No existe contraseña de root ni de ningún usuario.** En `/etc/shadow`:
  ```
  root:!:::::::
  ```
  El `!` bloquea el login por contraseña. Nada de `root:root`, `alpine`,
  hashes conocidos publicados en la imagen, ni "cámbiala en el primer arranque"
  (la gente no lo hace y la imagen es pública).
- **Sin cuentas de usuario.** Solo las cuentas de sistema imprescindibles
  (§4). Cada cuenta extra es una superficie que mantener.
- Sin claves SSH preinstaladas, sin `authorized_keys`, sin host keys de SSH
  generadas en build (si algún día hay sshd, las host keys se generan en el
  primer arranque en cada máquina, nunca se comparten entre instalaciones).
- Si más adelante se añade login o lock (§1): passphrase elegida por el usuario
  en el primer uso, hash fuerte (argon2id/bcrypt), sin opción de dejarla vacía,
  y límite de intentos con espera creciente. Nunca una contraseña por defecto
  documentada.

## 4. `/etc/passwd` mínimo y permisos

Contenido objetivo (ajustar solo si un servicio imprescindible exige su cuenta;
si no hay servicios, no las exige):

```
# /etc/passwd
root:x:0:0:root:/root:/usr/bin/aegis-shell
nobody:x:65534:65534:nobody:/nonexistent:/sbin/nologin
```

```
# /etc/group
root:x:0:
tty:x:5:
nobody:x:65534:
```

Notas:

- `nobody` existe para poder bajar privilegios en cualquier proceso auxiliar
  futuro; su shell es `/sbin/nologin` y su home no existe.
- No incluir cuentas de Alpine que no se usen (`bin`, `daemon`, `adm`, `lp`,
  `sync`, `shutdown`, `halt`, `mail`, `news`, `uucp`, `operator`, `man`,
  `postmaster`, `ftp`, `sshd`, `ntp`…): cada una es un UID con el que algo
  podría correr o ser dueño de archivos sin que lo notemos.
- La shell de root en passwd es la shell Rust: si algún día algo hace login
  como root, cae en AEGIS, no en un `sh` genérico.

Permisos (propietario `root:root` salvo indicación):

| Ruta | Modo | Motivo |
|---|---|---|
| `/etc/passwd`, `/etc/group` | `644` | Legibles (los programas resuelven UID→nombre); escribibles solo root |
| `/etc/shadow`, `/etc/gshadow` | `600` | Hashes/bloqueos: solo root. (Alpine usa `640 root:shadow`; sin grupo shadow, `600` es más simple y seguro) |
| `/root` | `700` | Home de root privado |
| `/etc/inittab` | `600` | Define qué corre como root en consola |
| `/usr/bin/aegis-shell` | `755` | Ejecutable por todos, escribible solo root; **nunca SUID** |
| Config de la shell en `/root/` | `600` | Puede contener el hash del lock |
| `/tmp` | `1777`, tmpfs `nosuid,nodev,noexec` | Sticky bit + sin ejecución ni dispositivos |
| `/home` | — | No crear si no hay usuarios |
| `/etc/fstab`, `/etc/hostname`, `/etc/sysctl.conf` | `644` | Config no secreta |

- Ningún archivo del sistema escribible por grupo/otros:
  `find / -xdev -perm -022 -not -type l` debe salir vacío (salvo `/tmp`).
- Montajes: `/` con `nodev` si es posible; `/tmp` y `/dev/shm` con
  `nosuid,nodev,noexec`. `/proc` con `hidepid=2` es opcional (todo es root hoy).

## 5. Apagar y reiniciar

- Builtins `poweroff` y `reboot` (y alias `shutdown` si se quiere) que:
  1. Piden confirmación (`¿Apagar? [s/N]`) — un tecleo accidental no debe
     tumbar la máquina. Confirmación también para `reboot`.
  2. Hacen `sync()` y remontan/desmontan limpio vía el mecanismo de init
     (BusyBox `poweroff`/`reboot` o `openrc-shutdown`), no un `reboot(2)`
     crudo sin sync: se perderían datos y se corrompería el FS.
  3. Registran el evento en el log local antes de apagar.
- **Ctrl-Alt-Del**: por defecto BusyBox init lo mapea a reinicio. En una
  consola root sin login, cualquiera con teclado puede reiniciar sin pasar por
  la confirmación. Decisión recomendada: **desactivarlo** (quitar la línea
  `::ctrlaltdel:` de inittab o apuntarla a un aviso) y que apagar/reiniciar
  solo ocurra desde la shell con confirmación. Si se deja activo por comodidad,
  documentarlo como riesgo físico aceptado.
- Botón ACPI de encendido: si se maneja (`acpid`), que haga apagado limpio
  igual que el builtin, no corte seco. Si no se maneja, documentarlo.
- La shell no debe poder ser suspendida ni matada desde el prompt dejando la
  consola en un estado intermedio: `exit` → respawn limpio (§1).

## 6. Superficie de BusyBox como respaldo

BusyBox es necesario (init y utilidades base en Alpine), pero es la mayor
superficie oculta del sistema:

- **Quitar symlinks de applets NO es seguridad.** Aunque no exista
  `/usr/bin/nc`, cualquiera puede ejecutar `busybox nc …`. La única reducción
  real es **compilar BusyBox con solo los applets necesarios** (config propia)
  o, si se usa el paquete de Alpine tal cual, asumir que todos sus applets
  están disponibles para quien tenga consola — que ya es root, así que el
  riesgo no es escalada, sino *herramientas listas para exfiltrar/persistir/
  pivotar* en un acceso breve.
- Applets a **excluir** en una compilación propia (red y servicios):
  `nc`, `wget`, `telnet`, `telnetd`, `httpd`, `ftpd`, `tftp`/`tftpd`,
  `udhcpc`/`udhcpd` (si no hay red por defecto), `ping`/`ping6` (opcional),
  `nslookup`, `ftpget`/`ftpput`, `sendmail`, `inetd`.
  Y de cuentas/sesión: `login`, `getty`, `su`, `passwd`, `adduser`, `deluser`,
  `addgroup` (no hay cuentas que gestionar; si se necesitan, se añaden a
  propósito, no por defecto).
- **No instalar `busybox-suid`.** Ese paquete aporta los applets SUID
  (`su`, `passwd`, `mount`, `ping`, `crontab`…). Objetivo: `find / -perm -4000`
  vacío en todo el sistema.
- Mantener la lista de applets como parte del repo (config de BusyBox
  versionada) y revisarla en cada actualización: un applet nuevo que aparezca
  en una actualización debe ser una decisión, no una sorpresa.
- Si la shell Rust crashea en bucle, el respaldo **no** debe ser "caer a
  BusyBox `sh` como root con todo": eso convierte un bug en una shell genérica
  permanente. Mejor: init respawnea la shell Rust; si falla N veces seguidas,
  mostrar un mensaje de error en consola y esperar (o reiniciar), pero no
  ofrecer una shell alternativa más capaz. Un modo rescate, si existe, debe
  requerir una acción física deliberada (p. ej. parámetro de arranque) y estar
  documentado como acceso root total.

## 7. Qué NO incluir en la imagen

- **Servicios**: `sshd`/dropbear, telnet, FTP, HTTP, Samba/NFS, Avahi/mDNS,
  D-Bus, cron/at, Bluetooth, X11/Wayland.
- **Escalada de privilegios**: `sudo`, `doas` (ya somos root; solo añaden
  binarios SUID y config que puede quedar mal puesta).
- **Herramientas de red/ataque**: `curl`/`wget`, `netcat`, `nmap`, `tcpdump`,
  `strace`, `gdb`, compiladores (`gcc`, `rustc` en la imagen final),
  intérpretes genéricos (`python`, `perl`) salvo necesidad demostrada.
  Cada uno es capacidad de exfiltración/persistencia para un acceso breve.
- **`apk` y repositorios**: decisión a tomar. Sin `apk`, no hay actualizaciones
  fáciles; con `apk`, quien tiene consola puede instalar cualquier cosa (ya es
  root) y la imagen puede derivar. Recomendación: mantener `apk` solo si hay
  un flujo de actualización firmado y pensado (repositorios oficiales de
  Alpine, verificación de firmas activa, nunca `--allow-untrusted`), y sin red
  por defecto no se puede usar hasta activarla explícitamente (§2).
- **Secretos en la imagen**: ninguna clave privada, token, contraseña ni
  certificado de cliente horneado en la imagen; todo secreto se genera en la
  máquina en el primer arranque o lo introduce el usuario.
- **Datos de build**: sin `.git`, sin rutas de build, sin símbolos de debug en
  la shell Rust (`strip`), sin logs de la máquina de build.

Opcional, si el hardware/uso lo justifica (no bloqueante para v1):
raíz de solo lectura con overlay tmpfs (la persistencia de un atacante dura
hasta reiniciar; el coste es que los cambios del usuario también), Secure Boot
con kernel firmado, y cifrado de disco (LUKS) con passphrase al arrancar —
esto último es lo único que protege los datos si roban el disco, y combina bien
con "sin login": la passphrase de disco *es* el login.

## 8. Verificación (checklist para el coordinador/CI de imagen)

En la imagen arrancada, todo esto debe cumplirse:

```sh
ss -tulnp                 # vacío: ningún puerto escuchando
ip -br link               # solo lo UP; resto DOWN
rc-status                 # solo servicios base, ninguno de red
grep '^root:' /etc/shadow # root:!… (bloqueado, sin hash)
wc -l /etc/passwd         # 2 líneas (root, nobody)
ls -l /etc/passwd /etc/shadow /etc/inittab   # 644 / 600 / 600, root:root
find / -xdev -perm -4000  # vacío: cero SUID
find / -xdev -perm -022 -not -type l -not -path /tmp  # vacío
busybox --list            # solo applets aprobados; sin nc/wget/httpd/login/su
ps                        # PID 1 = init; shell Rust como hija con respawn
```

Y pruebas manuales: `exit` en la shell la relanza; matar la shell la relanza;
Ctrl-Alt-Del no reinicia (si se desactivó); `poweroff` pide confirmación y
apaga limpio; sin red, `ping`/`wget` ni existen o no resuelven nada.

## Resumen de decisiones para el coordinador

1. Consola = root sin login, asumido y documentado; la protección es física.
2. Init como PID 1, shell Rust con `respawn`, `exit` relanza, sin caída a
   `getty`/`login`/`sh` de rescate.
3. Sin red y sin servicios por defecto; red solo opt-in con firewall cerrado.
4. Root bloqueado en shadow (`!`), sin contraseñas ni cuentas de usuario,
   sin claves preinstaladas.
5. `/etc/passwd` con solo `root` + `nobody`; permisos según tabla §4; cero SUID.
6. `poweroff`/`reboot` con confirmación y sync; Ctrl-Alt-Del desactivado.
7. BusyBox compilado con applets mínimos (sin red ni login/su), sin
   `busybox-suid`; quitar symlinks no cuenta como medida.
8. Fuera de la imagen: sshd, sudo/doas, curl/wget/nc, compiladores, cron,
   D-Bus, secretos horneados. `apk` solo con flujo de actualización firmado.
9. Opcional v1+: lock de pantalla con passphrase, LUKS, raíz solo-lectura,
   Secure Boot.
