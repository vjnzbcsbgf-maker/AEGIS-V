# 14 — Red mínima opcional (sin frenar el arranque)

> Alcance: AEGIS-OS sobre Alpine mínimo, arranque rápido, init/shell en Rust.
> Pregunta: cómo ofrecer red (virtio-net/e1000, DHCP o estático, DNS) sin que
> cueste tiempo de boot. Las cifras de tiempo son **estimaciones de orden de
> magnitud** a validar midiendo en QEMU (ver §8); no hay aún artefactos
> locales que medir.

## 1. Veredicto

**La red queda fuera de la ruta crítica. Por defecto no se levanta nada:
ni `eth0` up, ni DHCP, ni DNS. Se activa con un comando manual en la shell
(`net dhcp`), que lanza `udhcpc` de BusyBox en background y devuelve el
prompt al instante.** Quien necesite red de forma síncrona usa
`net dhcp --wait`. Opcionalmente, un parámetro de kernel
(`aegis.net=dhcp-bg`) puede pedir el mismo lanzamiento en background desde
init, sin esperar nunca la lease.

Razones en una línea cada una:

- Esperar DHCP en init añade ~10–500 ms en el caso bueno y **segundos o
  infinito** en el malo (sin servidor); es el clásico freno de arranque.
- BusyBox ya está en la imagen (shell/coreutils) y su applet `udhcpc`
  cuesta ~24 KiB según la ayuda de su propio Kconfig; un cliente Rust
  propio no ahorra nada hoy y añade superficie de bugs.
- `virtio-net` es el dispositivo a optimizar en QEMU; `e1000` solo como
  fallback de compatibilidad.

## 2. Dispositivo: virtio-net vs e1000

| | virtio-net | e1000 (emulado) |
|---|---|---|
| Naturaleza | Paravirtualizado: colas en memoria compartida (virtqueues), ~1 VM-exit por lote | Emulación de hardware real: registros MMIO, varios VM-exits por paquete |
| Rendimiento/CPU | Alto, baja CPU; con `vhost-net` aún mejor | Suficiente para DHCP/uso ligero, más CPU por paquete |
| Driver en guest | `virtio_net` (+ `virtio`, `virtio_ring`, `virtio_pci`) | `e1000` |
| Compatibilidad | Requiere que el hipervisor lo ofrezca (QEMU/KVM: sí) | Funciona en casi cualquier hipervisor, incluso sin drivers virtio |
| Coste de probe en boot | Despreciable si está built-in y el dispositivo existe; cero si no se presenta NIC | Igual de despreciable; la diferencia es en throughput, no en boot |

Recomendación de kernel:

- Perfil rápido (QEMU): `CONFIG_VIRTIO=y`, `CONFIG_VIRTIO_PCI=y`,
  `CONFIG_VIRTIO_NET=y` built-in. Sin módulos que cargar no hace falta
  infraestructura de `insmod`/udev para la red, y el probe ocurre en
  paralelo al resto del arranque del kernel.
- `CONFIG_E1000`: fuera del perfil rápido o como `=m` en un perfil
  "compat". Si es `=m` y nadie lo carga hasta que el usuario pide red,
  su coste de boot es cero, a cambio de llevar el `.ko` y cargarlo en el
  comando `net` (con sus dependencias). Medir el delta real con
  `size vmlinux` entre configs antes de decidir; el orden esperado es de
  decenas a pocos cientos de KiB por driver.
- Si ni siquiera se quiere red en una sesión: `-nic none` en QEMU elimina
  el dispositivo y todo probe. Presentar la NIC pero dejarla *down* no
  genera tráfico ni esperas; es el estado por defecto recomendado.
- IPv6: si AEGIS-OS es IPv4-only en esta fase, `CONFIG_IPV6=n` ahorra
  tamaño y evita esperas de DAD (~1 s típico de duplicate address
  detection) y de router solicitation al levantar la interfaz. Si se
  mantiene IPv6, no esperar a que termine: levantar y seguir.

Comandos QEMU de referencia:

```sh
# Principal (user-mode/slirp, sin privilegios en el host)
qemu-system-x86_64 ... -nic user,model=virtio-net-pci
# Fallback compatibilidad
qemu-system-x86_64 ... -nic user,model=e1000
# Sin red
qemu-system-x86_64 ... -nic none
```

## 3. Cuánto añade esperar la red al boot

El intercambio DHCP (DORA: Discover/Offer/Request/Ack, 4 mensajes UDP
broadcast) es rápido cuando hay servidor; el problema es el timeout
cuando no lo hay.

| Escenario (esperando en init) | Añade al tiempo hasta prompt |
|---|---|
| Sin red (recomendado) | 0 ms |
| IP estática aplicada en userspace (`ip addr add`) | ~1–5 ms (solo syscalls) |
| DHCP contra slirp de QEMU (servidor local) | ~10–50 ms típico (DORA + exec de `udhcpc` + script) |
| DHCP en LAN sana | ~50–500 ms típico |
| LAN con relay, switch con STP, servidor lento | 1–5 s |
| Sin servidor DHCP, `udhcpc -f -n` con defaults (`-t 3 -T 3`) | ~6–9 s hasta rendirse |
| Sin servidor, `udhcpc` en foreground sin `-n`/`-b` | **Indefinido**: reintenta con pausa `-A` (default 20 s) entre rondas |

Notas:

- Defaults de `udhcpc`: `-t 3` paquetes Discover, `-T 3` s de pausa entre
  ellos, `-A 20` s de espera tras fallar antes de reintentar. Por eso el
  peor caso acotado con `-n` ronda los 9 s.
- No implementar la espera aleatoria inicial de 1–10 s que sugiere
  RFC 2131 para desincronizar clientes: `udhcpc` no la hace y en QEMU/LAN
  pequeña solo sería latencia pura.
- La validación ARP de la dirección ofrecida (`udhcpc -a`) también añade
  espera; dejarla apagada en esta fase.
- En hardware real se sumaría la negociación de enlace físico
  (autonegociación Ethernet, ~0,5–2 s); en QEMU el enlace virtio/e1000 es
  instantáneo. Otra razón para no esperar: ese coste no es controlable.

Conclusión: incluso el caso bueno (decenas de ms) es evitable, y el caso
malo es inaceptable para un arranque que se quiere rápido y determinista.

## 4. DHCP en background vs estático vs manual

### 4.1 Manual desde la shell (recomendado)

Comando propio `net` (script o subcomando del binario Rust), nunca
invocado por init salvo opt-in explícito:

```sh
net dhcp          # levanta eth0 y lanza udhcpc desacoplado; prompt inmediato
net dhcp --wait   # foreground acotado, para scripts que necesitan red ya
net status        # ip addr / ip route / cat /etc/resolv.conf
net down          # mata udhcpc (pidfile) y baja eth0
```

Implementación de `net dhcp`:

```sh
ip link set lo up
ip link set eth0 up
# Guard de pidfile para no lanzar dos clientes sobre la misma interfaz
udhcpc -i eth0 -t 3 -T 2 -A 5 \
       -p /run/udhcpc.eth0.pid \
       -s /usr/share/udhcpc/default.script \
       >/run/udhcpc.eth0.log 2>&1 &
```

Detalles que importan:

- Lanzarlo con `&` de verdad (desacoplado) en vez de confiar en `-b`:
  `-b` significa "pasa a background **si** la lease no se obtiene de
  inmediato", es decir, el proceso sigue en foreground durante el primer
  intento y puede bloquear la shell varios segundos si no hay servidor.
  Con `&` el comando devuelve en ~ms siempre.
- Sin `-q`: `udhcpc` debe quedar como demonio para renovar la lease
  (T1 a mitad de lease). Con `-q` saldría tras obtenerla y la IP
  caducaría en silencio en redes con leases cortas. En slirp la lease es
  de 86400 s, pero no hay que diseñar solo para slirp.
- Carrera conocida: tras `net dhcp`, un `apk add` inmediato puede fallar
  porque la lease aún no llegó. Se resuelve con `net dhcp --wait` en
  scripts, o un `net wait [segundos]` que espera a que exista ruta por
  defecto. Documentarlo en la ayuda del comando.
- `default.script` de Alpine aplica IP, ruta por defecto y DNS
  (`/etc/resolv.conf`) a partir de las variables que `udhcpc` le pasa en
  los eventos `bound`/`renew`/`deconfig`. Requiere los applets
  `ip`/`ifconfig`/`route` de BusyBox habilitados y un `/etc/resolv.conf`
  escribible: en rootfs de solo lectura, symlink a `/run/resolv.conf`
  (tmpfs). La configuración se puede ajustar en `/etc/udhcpc/udhcpc.conf`
  (`RESOLV_CONF`, `NO_DNS`, `NO_GATEWAY`…).

### 4.2 DHCP en background desde init (opt-in)

Si más adelante se quiere "red sola sin pensar", init puede lanzar el
mismo comando desacoplado **antes** de dar la shell, sin `waitpid` sobre
él: el coste en ruta crítica es solo el `fork`/`exec` (~ms) y la lease
llega cuando llegue. Pero genera tráfico y muta `resolv.conf` sin que el
usuario lo pida; por eso debe ser opt-in (`aegis.net=dhcp-bg` en la
cmdline del kernel, leído por el init en Rust), no el defecto.

### 4.3 IP estática

- En QEMU user-mode la topología es fija y conocida: guest `10.0.2.15/24`,
  gateway/DHCP `10.0.2.2`, DNS `10.0.2.3`. Configurar eso a mano es
  instantáneo (~ms) y determinista:

  ```sh
  ip addr add 10.0.2.15/24 dev eth0
  ip link set eth0 up
  ip route add default via 10.0.2.2
  echo 'nameserver 10.0.2.3' > /etc/resolv.conf
  ```

  Útil como `net static-qemu` para depurar sin depender de DHCP. Fuera de
  slirp es frágil: en una LAN real una IP fija puede colisionar con otro
  equipo o quedar fuera de subred. No usar como defecto general.
- Parámetro de kernel `ip=<cliente>:<servidor>:<gw>:<máscara>:<host>:<dev>:off`
  (con `CONFIG_IP_PNP`): configura en el kernel antes de init. Funciona,
  pero mete la red en la ruta crítica del kernel y `ip=dhcp` ahí dentro
  bloquearía el arranque del kernel esperando DORA. Descartado: la
  configuración en userspace es igual de rápida y mucho más flexible.

## 5. Cliente: `udhcpc` (BusyBox) vs cliente Rust mínimo

| | `udhcpc` de BusyBox | Cliente Rust propio |
|---|---|---|
| Coste en imagen | ~24 KiB de applet; BusyBox ya está por la shell. Script de Alpine ya resuelve IP/ruta/DNS | Integrado en el binario Rust existente: decenas de KiB de código. Binario separado musl: cientos de KiB |
| Trabajo | Cero: probado en Alpine/OpenWrt/embedded desde hace años | Máquina de estados DORA + renew/rebind/NAK, parseo de opciones, socket broadcast `0.0.0.0:68` (raw/packet socket), aplicar config vía netlink, escribir `resolv.conf`, demonio/pidfile: ~500–1000 líneas para hacerlo bien |
| Riesgo | Parser en C expuesto a broadcasts de la LAN, corriendo como root; pero muy auditado por uso | Memoria segura frente a paquetes maliciosos; pero bugs propios de protocolo/renovación sin rodaje |
| Privilegios | Root (CAP_NET_RAW + CAP_NET_ADMIN) y ejecuta script como root | Los mismos; Rust no evita necesitar root para configurar la interfaz |

Sobre crates: `smoltcp` **no** es la herramienta aquí — es una pila
TCP/IP completa para `no_std`/bare-metal; en Linux el kernel ya tiene la
pila y solo falta hablar DHCP por UDP y aplicar el resultado con netlink.
Existen crates de cliente DHCPv4 para `std`, pero aun así queda toda la
glue (netlink, DNS, demonio) y se asume una dependencia poco rodada para
ahorrar 24 KiB.

Decisión: **`udhcpc` ahora**. Reconsiderar un cliente Rust solo si algún
día se elimina BusyBox de la imagen (entonces `udhcpc` dejaría de ser
"gratis"), y en ese caso como subcomando del binario existente
(`aegis net dhcp`), no como demonio separado.

## 6. DNS

- Sin demonio ni caché: el resolver de musl lee `/etc/resolv.conf` en
  cada proceso. Nada que arrancar, nada en la ruta crítica.
- La fuente normal es la opción 6 de DHCP, escrita por
  `default.script`. En slirp será `10.0.2.3`.
- No hardcodear un DNS público (1.1.1.1/8.8.8.8) por defecto: es una
  decisión de privacidad/política del usuario y puede estar bloqueado en
  la red donde corra. Si se quiere fallback, que sea opt-in
  (`net dhcp --dns 1.1.1.1` o variable de entorno).
- Síntoma típico a documentar: con IP pero sin `resolv.conf`, `ping
  10.0.2.2` funciona y los nombres no; `net status` debe mostrar el
  contenido de `resolv.conf` para diagnosticarlo de un vistazo.
- Verificación manual: `nslookup`/`getent hosts` de BusyBox tras
  `net dhcp --wait`.

## 7. Fallos y bordes

- **No hay `eth0`**: driver no compilado o `-nic none`. `net dhcp` debe
  decirlo claramente (`ip link` no muestra la interfaz) en vez de dejar a
  `udhcpc` reintentando contra una interfaz inexistente.
- **Sin servidor DHCP**: con el diseño manual+background, el prompt no se
  entera; el log en `/run/udhcpc.eth0.log` muestra los Discover sin
  respuesta y los reintentos cada `-A` s. `net down` lo para.
- **Rootfs solo lectura**: `/etc/resolv.conf` → symlink a
  `/run/resolv.conf`; pidfile y log en `/run` (tmpfs).
- **Doble lanzamiento**: guard por pidfile antes de lanzar otro `udhcpc`
  sobre la misma interfaz.
- **Lease perdida (NAK/expiración)**: `default.script` en `deconfig`
  limpia IP/ruta; la shell sigue viva, la red simplemente deja de estar.
  Nada de esto puede tumbar init porque init nunca espera a la red.

## 8. Validación pendiente (cuando haya imagen)

Medir tiempo hasta prompt (timestamp en init + `time` en shell) en QEMU:

1. `-nic none` (base).
2. `-nic user,model=virtio-net-pci`, red sin levantar (defecto).
3. Igual + `aegis.net=dhcp-bg`.
4. Igual + espera síncrona en init (`udhcpc -f -n`) con slirp.
5. Igual que 4 pero sin servidor DHCP (tap sin DHCP o red aislada):
   confirmar el peor caso ~6–9 s con defaults.
6. Repetir 2 y 4 con `model=e1000` para confirmar que el probe no difiere
   de forma apreciable y que el driver de compatibilidad funciona.

Criterio de aceptación: los casos 1–3 deben diferir en <10 ms hasta
prompt; el caso 5 es la demostración de por qué nunca se espera.

## 9. Resumen de la decisión

1. Boot sin red: interfaz presente pero *down*, cero esperas, cero tráfico.
2. `virtio-net` built-in como dispositivo principal; `e1000` solo en
   perfil compat (`=m` o fuera).
3. Activación manual con `net dhcp` → `udhcpc` de BusyBox desacoplado en
   background; `--wait` para quien necesite sincronía.
4. DNS vía opción DHCP → `/etc/resolv.conf` (symlink a tmpfs), sin demonio
   y sin DNS público hardcodeado.
5. Cliente Rust: no ahora; solo si BusyBox sale de la imagen.
6. Opt-in futuro `aegis.net=dhcp-bg` si se quiere red automática sin
   bloquear nunca el arranque.

## Fuentes

- Alpine Linux, wiki de `udhcpc` (cliente por defecto, `default.script`,
  `/etc/udhcpc/udhcpc.conf`): https://wiki.alpinelinux.org/wiki/Udhcpc
- BusyBox, Kconfig de udhcp (`udhcpc` ~24 KiB, script por defecto):
  https://coral.googlesource.com/busybox/+/refs/heads/release-chef/networking/udhcp/Config.src
- BusyBox, ayuda de `udhcpc` (defaults `-t 3`, `-T 3`, `-A 20`; `-b`, `-n`):
  https://mangoh.discourse.group/t/how-to-use-busybox-to-generate-udhcpd/9430
- QEMU, documentación de red user-mode/slirp (guest 10.0.2.15, gateway
  10.0.2.2, DNS 10.0.2.3):
  https://grok.openbmc.org/xref/openbmc/qemu/docs/system/devices/net.rst?r=1aa22ffee205f9b3be1c43bd2d5dea05ab2ddcff
