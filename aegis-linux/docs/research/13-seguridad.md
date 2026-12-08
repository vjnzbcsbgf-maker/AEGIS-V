# 13 — Seguridad y capabilities

## Veredicto en una frase

AEGIS-LINUX puede ser razonablemente seguro como **appliance monousuario de
consola física, sin red por defecto y ejecutando solo código confiable**; deja
de serlo en cuanto se combinan consola root expuesta, código no confiable,
`mitigations=off`, paquetes sin verificar o snapshots clonados con secretos.
Esas combinaciones no se compensan con capabilities: son líneas rojas (§8).

## 0. Modelo de amenaza y supuestos

Activos: datos del usuario, claves/credenciales, integridad del kernel y del
rootfs, disponibilidad de la máquina, y —si hay snapshot— todo lo que vivía en
RAM al congelarla.

Actores considerados:

1. **Persona con acceso físico o a la consola de la VM** (teclado, serie,
   consola del hipervisor, BMC/IPMI, consola cloud, USB-serie). Con root sin
   password, este actor *es* root: no hay frontera que defender dentro.
2. **Código no confiable o comprometido** ejecutándose en userland (un binario
   descargado, un parser de archivos/red, un script de paquete, código de un
   tercero). Aquí sí deben actuar capabilities, seccomp, Landlock y bajada de
   privilegios.
3. **Red**: solo si se activa. Sin red ni servicios, este actor no existe; con
   red, cualquier servicio es una puerta a un sistema cuyo único usuario es
   root.
4. **Cadena de suministro**: kernel, initramfs, paquetes `apk`, snapshot
   plantilla. Quien controla cualquiera de estos controla la máquina al
   arrancar o al restaurar.
5. **Atacante de canal lateral** (Spectre/Meltdown y familia): solo importa si
   en la misma CPU corre código de otro dominio de confianza o se guardan
   secretos ajenos. Es el actor que `mitigations=off` deja entrar.

Supuesto central, heredado de AEGIS-OS y que hay que declarar en el README, no
esconder: **consola = root**. La seguridad real es entonces (a) que nadie más
llegue a esa consola, (b) que el código que corre *sin* ser la consola tenga
la mínima autoridad posible, y (c) que ni la imagen ni el snapshot filtren
secretos a quien no debe.

| Riesgo | Impacto | Sección |
|---|---|---|
| Podar el kernel quitando hardening junto con drivers | Escalada a kernel más fácil, sin señal visible | §1 |
| `mitigations=off` con código no confiable o multi-tenant | Fuga de memoria kernel/ajena por canal lateral | §2 |
| Consola root alcanzable por red/serie remota | Root remoto sin autenticación | §3 |
| `apk --allow-untrusted` o claves sustituidas | Ejecución de código root en la instalación | §4 |
| Handle reutilizado tras revocar (ABA) | La capability revocada vuelve a valer, sobre otro objeto | §5 |
| Snapshot clonado con secretos/entropía | Claves compartidas, RNG repetido, revocaciones deshechas | §6 |

## 1. Kernel podado: menos superficie, pero podar no es endurecer

### Qué se gana

Quitar subsistemas que no se usan (drivers, filesystems, protocolos,
compatibilidad 32 bits, etc.) elimina código alcanzable por syscalls, ioctls,
parsers de filesystem y paquetes de red. Es la reducción de superficie más
honesta que hay: lo que no está compilado no tiene CVEs explotables.

### Qué se puede romper sin darse cuenta

1. **Hardening que se va con la poda.** Al generar la config desde cero es
   fácil perder opciones que Alpine/distro traen por defecto y que no se echan
   en falta hasta que hay un exploit: KASLR (`CONFIG_RANDOMIZE_BASE`,
   `CONFIG_RANDOMIZE_MEMORY`), `CONFIG_STRICT_KERNEL_RWX`,
   `CONFIG_STACKPROTECTOR_STRONG`, `CONFIG_FORTIFY_SOURCE`,
   `CONFIG_HARDENED_USERCOPY`, `CONFIG_INIT_ON_ALLOC_DEFAULT_ON`,
   `CONFIG_SLAB_FREELIST_HARDENED/RANDOM`, `CONFIG_VMAP_STACK`,
   `CONFIG_LIST_HARDENED`, `CONFIG_REFCOUNT_FULL`, CFI/IBT o
   pointer-authentication según arquitectura. La referencia a contrastar es
   la lista del Kernel Self-Protection Project, no el tamaño final.
2. **Mecanismos de confinamiento que luego se necesitan.** Si la poda quita
   `CONFIG_SECCOMP_FILTER`, Landlock (`CONFIG_SECURITY_LANDLOCK` + entrada en
   la lista LSM), namespaces o `CONFIG_AUDIT`, la capa de capabilities de §5
   se queda sin segunda muralla. Podar "porque hoy todo es root" hipoteca el
   diseño: la shell es root, pero los procesos que lance no deberían serlo.
3. **Cripto y entropía.** Quitar drivers de RNG/hardware o algoritmos que usa
   el propio sistema (verificación de firmas, dm-crypt, TLS) degrada o rompe
   funciones de seguridad de forma silenciosa o con fallback inseguro.
4. **Todo built-in, nada actualizable por piezas.** Un kernel monolítico sin
   módulos no puede cargar un driver malicioso (bien), pero tampoco parchear
   un driver sin recompilar y redistribuir el kernel entero (mal si no hay
   cadencia de actualización). El riesgo no es técnico, es de proceso: un
   kernel podado a mano tiende a quedarse congelado en una versión vieja con
   CVEs conocidos, mientras Alpine ya publicó el parche.
5. **Config que deriva.** Sin la config versionada y un diff automático
   contra la config base de Alpine y contra la lista de hardening, cada
   regeneración puede reintroducir superficie (p. ej. `CONFIG_DEVMEM`,
   `CONFIG_DEVKMEM`, `CONFIG_PROC_KCORE`, debugfs, `CONFIG_MAGIC_SYSRQ`
   completo, `CONFIG_KEXEC`, eBPF sin restricciones, `io_uring`,
   user namespaces sin límite, `CONFIG_LEGACY_PTYS`…) o quitar una defensa.
   Algunos de esos son directamente "root puede leer/escribir memoria del
   kernel", aceptable solo si se asume que root ya es total — pero entonces
   que sea una decisión escrita, no un accidente de `olddefconfig`.
6. **Módulos sin firmar.** Si quedan módulos cargables, sin
   `CONFIG_MODULE_SIG_FORCE=y` (o lockdown de Secure Boot) un módulo sin
   firmar carga y solo marca el kernel como *tainted*: con consola root eso
   no añade riesgo, pero con cualquier proceso que gane `CAP_SYS_MODULE` es
   game over. O no hay módulos (`CONFIG_MODULES=n`, lo más simple y rápido
   de auditar), o los hay firmados y forzados.
7. **Parsers que quedan.** Filesystems montables desde USB, imagen de disco o
   red son parsers en ring 0 de datos no confiables. Podar filesystems
   exóticos y montar medios extraíbles con `nosuid,nodev,noexec` (y ro si se
   puede) vale más que quitar drivers de red que nunca se cargan.

### Reglas para la poda

- Config **allowlist versionada** en el repo + script de CI que falle si
  desaparece una opción de la lista de hardening obligatoria o aparece una de
  la lista prohibida. El diff contra la config de Alpine se revisa como
  código.
- **Cadencia de parcheo comprometida**: seguir una rama con soporte (LTS o la
  de Alpine) y reconstruir ante CVEs del kernel; si no hay cadencia, es más
  seguro usar el kernel de Alpine sin podar que uno propio congelado.
- Kernel e initramfs **firmados** y verificados por Secure Boot (o UKI
  firmada) si la máquina lo soporta; sin eso, quien escribe el disco/USB
  escribe el kernel, y da igual la poda.
- Build reproducible o, al menos, hashes publicados y SBOM de qué entró: sin
  eso no se puede saber si el binario corresponde a la config auditada.
- Sysctls de endurecimiento aunque todo sea root hoy:
  `kernel.kptr_restrict=2`, `kernel.dmesg_restrict=1`,
  `kernel.unprivileged_bpf_disabled=1`, `kernel.yama.ptrace_scope=1` (o 2),
  `kernel.modules_disabled=1` tras cargar lo necesario si hay módulos,
  `fs.protected_hardlinks/symlinks=1`, `kernel.perf_event_paranoid=3`.

## 2. `mitigations=off`: cuándo es defendible y cuándo no

`mitigations=off` desactiva las mitigaciones **opcionales de CPU** contra
ejecución especulativa (Spectre v1/v2, Meltdown/KPTI, MDS, L1TF, SSB,
Retbleed, etc., según arquitectura y microcódigo). No desactiva KASLR, stack
protector, seccomp ni el resto del hardening de §1 — no hay que confundirlo
con "kernel sin defensas", pero tampoco minimizarlo: reabre fugas de memoria
entre procesos y hacia el kernel por canal lateral, explotables por código
que ya corre en la máquina.

Defendible solo si se cumplen **todas**:

- Un único dominio de confianza: todo el código que corre es del dueño, sin
  navegador con JS ajeno, sin contenedores/VMs de terceros, sin ejecutar
  binarios o scripts descargados sin revisar.
- Sin secretos ajenos en la máquina (nada de claves de producción de otros,
  tokens multi-tenant, datos de clientes).
- Sin red expuesta ni servicios que procesen entrada remota con código que
  pueda ser inducido a especular sobre secretos (el caso clásico es el
  navegador; un servicio comprometido también sirve de trampolín).
- La ganancia está **medida en esa CPU y esa carga**, no asumida: en CPUs
  modernas muchas mitigaciones ya son por hardware o baratas, y en AArch64
  (Uno Q) el conjunto aplicable es otro. Si la mejora es ruido, no hay trato.
- Es un perfil explícito y visible: parámetro en una entrada de arranque
  separada ("perfil rendimiento/laboratorio"), banner en consola y log al
  arrancar, nunca el default silencioso de la imagen distribuible.

No defendible: imagen pública para terceros, snapshot plantilla que se clona
para sesiones de otros, cualquier uso multiusuario/multi-tenant, o máquina
con red y servicios. En esos casos `mitigations=auto` (default) y, si el
modelo es multi-tenant serio, valorar `mitigations=auto,nosmt`.

Alternativa preferida a todo-o-nada: desactivar solo la mitigación concreta
que la medición señale (p. ej. `pti=off` si KPTI es el coste y la CPU no es
vulnerable a Meltdown según `/sys/devices/system/cpu/vulnerabilities/*`), y
documentar cuál y por qué. Ese directorio es la fuente de verdad del estado
real; la checklist de §9 lo comprueba.

## 3. Root sin password en consola

### Qué significa exactamente

No hay autenticación: quien alcanza la consola es root, con todo lo que eso
implica (leer cualquier dato, instalar persistencia, pivotar si hay red). El
control de acceso es físico y del hipervisor. Esto es aceptable como decisión
de producto para un appliance personal; es inaceptable presentarlo como
"sistema seguro" sin ese matiz, y es catastrófico si la consola se expone sin
darse cuenta.

### Superficies que cuentan como "consola" (y se olvidan)

- Consola serie (`ttyS0`/`ttyAMA0`): si el puerto serie está conectado a otro
  equipo, a un adaptador USB-serie compartido o a un concentrador de consolas
  en red, root sin password = root remoto sin autenticación.
- Consola de VM/hipervisor y consola cloud (serial console de AWS/GCP/Azure,
  VNC/SPICE/QEMU monitor con acceso al guest): quien tenga acceso al panel
  tiene root en el guest, sin dejar rastro dentro del guest.
- BMC/IPMI/iDRAC y KVM-over-IP: misma consecuencia, y a menudo con
  credenciales por defecto propias.
- Shell de emergencia del initramfs y edición de la línea de comandos del
  kernel: si el bootloader permite editar parámetros sin password, cualquiera
  con teclado arranca con `init=/bin/sh` o `rdinit=/bin/sh` y es root aunque
  la shell normal tuviera lock. El lock de pantalla sin proteger el arranque
  es decoración.
- Gadget USB serie/red, getty en cualquier tty extra, `console=` duplicado.

### Mitigaciones que sí aportan (en orden)

1. **No exponerla**: sin servicios de red, sin getty en ttys no usados, serie
   solo si se necesita y sabiendo a dónde va el cable.
2. **Cifrado de disco con passphrase al arrancar** (LUKS): es la única medida
   que protege los datos si roban la máquina/disco, y convierte la passphrase
   en el login que el sistema no tiene. Sin ella, root sin password + disco
   sin cifrar = datos legibles por quien tenga el hardware, arranque o no.
3. **Arranque protegido**: Secure Boot con kernel/initramfs firmados (o UKI),
   password de firmware/bootloader, desactivar arranque desde USB/red si no
   se usa. Sin esto, el acceso físico breve permite persistencia permanente.
4. **Lock de pantalla** con passphrase (hash argon2id/bcrypt, nunca texto
   plano, límite de intentos) y autobloqueo por inactividad, para la máquina
   desatendida ya arrancada. Útil, pero subordinado a 2 y 3.
5. **Root bloqueado en shadow** (`root:!:::::::`), sin cuentas de usuario, sin
   passwords vacías o por defecto, sin claves SSH preinstaladas. "Sin
   password" debe significar *login por password imposible*, no *password
   vacía que cualquier login acepta*. Si algún día se añade sshd, este punto
   es lo que evita el desastre inmediato.
6. **Confinar a los hijos aunque la shell sea root**: la shell lanza comandos
   con el mínimo privilegio que necesiten — bajar a un UID sin privilegios
   cuando no haga falta root, `no_new_privs`, bounding set de capabilities
   POSIX recortado, seccomp/Landlock para parsers y herramientas de red. Que
   el operador sea root no obliga a que cada binario que ejecuta lo sea; un
   `cat` de un archivo hostil o un cliente de red comprometido no deberían
   heredar la máquina entera. Cero binarios SUID en la imagen.
7. **Confirmación en operaciones destructivas** (`poweroff`, `reboot`,
   formateo, borrado recursivo) y `sync` antes de apagar: el riesgo más
   probable en un appliance monousuario es el propio usuario, no un atacante.

## 4. `apk` y firmas: la cadena de confianza

Instalar un paquete es ejecutar código como root: los scripts de
pre/post-instalación corren con privilegio total. Por tanto la firma de `apk`
no es un trámite, es **la** frontera entre "repositorio comprometido o MITM"
y "root en tu máquina".

Cómo funciona la cadena: las claves públicas confiables viven en
`/etc/apk/keys` (y `/lib/apk/keys`) dentro de la imagen; el índice del
repositorio (`APKINDEX.tar.gz`) va firmado con una de esas claves, y cada
paquete se verifica contra el índice/clave antes de instalarse.
`--allow-untrusted` instala paquetes con firma no confiable o sin firma: es
exactamente apagar esa verificación.

Reglas:

- **Nunca `--allow-untrusted`** en producción, en scripts, ni "solo esta vez"
  para salir de un `UNTRUSTED signature`. Ese error significa clave rotada,
  repositorio equivocado o ataque; las tres cosas se investigan, no se
  saltan. La salida correcta ante rotación es actualizar `alpine-keys` por un
  canal verificado fuera de banda (imagen nueva firmada, hash publicado),
  no confiar a ciegas en la clave que ofrece la red.
- **Las claves de la imagen son la raíz de confianza**: si la imagen se
  construye descargando claves sin verificar, todo lo demás es teatro. Las
  claves entran en build desde una fuente verificada (hash fijado en el repo)
  y su cambio es un commit revisado.
- **HTTPS como defensa en profundidad, no como sustituto**: la firma protege
  aunque el mirror sea HTTP o esté comprometido; HTTPS protege metadatos y
  añade una segunda barrera. Nunca `--no-check-certificate` ni equivalentes.
- **Repositorios fijados**: rama estable concreta, sin mezclar `edge`/
  `testing` en una imagen que se dice estable, sin repositorios de terceros
  sin su clave revisada y su riesgo asumido por escrito. Un repo propio se
  firma con clave privada **fuera** de la máquina de build compartida y fuera
  del snapshot (§6), y su clave pública se distribuye con la imagen.
- **La firma prueba origen e integridad, no bondad**: un paquete firmado puede
  tener CVEs o scripts peligrosos. Fijar versiones/hashes en un lockfile,
  revisar qué scripts trae lo que se instala, y considerar `--no-scripts`
  cuando el paquete funciona sin ellos (sabiendo que algunos lo necesitan).
- **Ataque de congelación/rollback**: un mirror malicioso puede servir un
  índice viejo, correctamente firmado, con versiones vulnerables conocidas.
  La firma no da frescura. Mitigación: fijar versiones mínimas/hashes en el
  lockfile, actualizar con cadencia, y no aceptar downgrades silenciosos.
- **Paquetes locales `.apk`** (fuera de repo): verificar con `apk verify`
  contra una clave confiable antes de instalar; un `.apk` suelto descargado
  es código root sin verificar hasta que se demuestre lo contrario.
- **Caché y snapshot**: la caché de `apk` dentro de un snapshot plantilla es
  código que se instalará en cada clon; o se limpia antes de congelar, o se
  trata con el mismo nivel de confianza que la imagen.
- Sin red por defecto, `apk` no puede usarse hasta que el usuario active la
  red explícitamente: mantener esa propiedad, porque convierte la instalación
  de paquetes en un acto deliberado del operador root, no en algo que un
  proceso comprometido pueda hacer solo.

## 5. Syscalls de Linux con capabilities anti-ABA

### Primero, desambiguar "capabilities"

En Linux conviven tres cosas con el mismo nombre:

1. **Capabilities POSIX** (`CAP_SYS_ADMIN`, `CAP_NET_RAW`, …): trozos del
   privilegio root por proceso. Útiles para recortar hijos (§3.6), pero
   `CAP_SYS_ADMIN` es en la práctica "casi root" y no son capabilities sobre
   objetos: no dicen *sobre qué archivo* puedes actuar.
2. **File descriptors**: ya son capabilities de facto — un fd abierto es
   autoridad sobre ese objeto concreto, no falsificable desde userland sin
   que te lo pasen. `dirfd` + `openat2`, `pidfd`, `memfd`, sockets: la
   dirección correcta en Linux es "autoridad = descriptor que posees", no
   "autoridad = nombre que conoces" (ruta, PID, puerto).
3. **Capabilities AEGIS-V** (slot + generación + derechos + cotas, derivación
   monótona, revocación en cascada): el modelo a portar sobre syscalls de
   Linux mediante un broker/supervisor que posee los fds reales.

La capa AEGIS sobre Linux, por tanto, no sustituye al kernel: un proceso
supervisor (o la propia shell) guarda los objetos reales (fds, dirfds,
pidfds) y entrega a cada aplicación handles opacos; cada operación pasa por
el supervisor, que valida el handle y ejecuta la syscall él mismo o entrega
un fd ya acotado. Si la aplicación puede hacer syscalls arbitrarias sin pasar
por el broker (es root, o tiene los fds), las capabilities son consultivas,
no una frontera.

### El problema ABA, en concreto

ABA: un identificador vale A, se revoca/libera, y el mismo identificador se
reutiliza para B; quien guardó el identificador viejo ahora actúa sobre B
creyendo que es A. En Linux aparece en:

- **PID reutilizado**: `kill(pid)` tras la muerte y reuso del PID golpea a
  otro proceso. Solución del kernel: `pidfd` (referencia al proceso concreto,
  no al número), creado atómicamente con el hijo vía `CLONE_PIDFD`/`clone3`
  — `pidfd_open(pid)` sobre un PID leído de un fichero viejo sigue pudiendo
  abrir el proceso equivocado, porque la carrera está antes.
- **Número de fd reutilizado** dentro de un proceso: cerrar fd 7 y abrir otra
  cosa devuelve 7; un hilo/async que guardó "7" escribe en el objeto nuevo.
- **Slot de capability reutilizado** en la tabla AEGIS: si al revocar se
  libera el slot y se reemite para otro objeto con la misma generación, el
  handle viejo resucita apuntando a otro objeto.
- **Inodos, ids de timer, tuplas de socket, handles de `name_to_handle_at`**:
  todos reutilizables tras liberación; ninguno es identidad duradera sin una
  generación o una referencia viva.

### Diseño anti-ABA obligatorio

- **Handle = (slot, generación) como mínimo**, con generación monótona por
  slot que se incrementa **antes** de republicar el slot, y validación de
  (slot vivo ∧ generación exacta ∧ ancestros vivos ∧ derechos ∧ cotas) en
  la misma sección crítica que toma la referencia al objeto. Validar y luego
  usar sin retener referencia es TOCTOU: entre el check y la syscall, una
  revocación concurrente puede cerrar/reutilizar el objeto.
- **La generación nunca da la vuelta**: con `u64` y `wrapping_add`, tras
  2⁶⁴ revocaciones el handle viejo vuelve a ser válido (ABA teórico). La
  regla práctica: al acercarse al límite, el slot se retira para siempre y
  la operación falla cerrada; nunca se envuelve en silencio. (La tabla actual
  de AEGIS-V es append-only —no reutiliza slots—, lo que evita el ABA por
  reuso a cambio de crecer; si se pasa a reutilizar, entra esta regla.)
- **Retener el objeto durante la operación**: el broker duplica el fd
  (`dup`/`F_DUPFD_CLOEXEC`) o mantiene la referencia mientras ejecuta la
  syscall, de modo que revocar a mitad no cambia el objeto bajo sus pies:
  la operación o se hace sobre el objeto original o falla, nunca sobre otro.
- **Revocar no es cerrar**: si a la aplicación se le entregó el fd real, la
  revocación no lo recupera — quedan los `dup`, los fds heredados por
  `fork`, los pasados por `SCM_RIGHTS`, los `mmap` ya establecidos y los
  ficheros registrados en `io_uring`. Por eso: si una capability debe ser
  revocable, **no se entrega el fd**; el broker media cada operación. Si se
  entrega el fd (por rendimiento, p. ej. lectura de un fichero), se documenta
  como autoridad irrevocable hasta que el proceso muera, con derechos ya
  acotados en el momento de abrir (`O_RDONLY`, dirfd raíz, etc.).
- **Derivación monótona**: derivar solo puede reducir derechos y cotas,
  nunca ampliarlos; revocar un padre revoca todo el subárbol derivado, y un
  handle cuyo ancestro murió no resuelve aunque su slot siga marcado vivo
  (defensa en profundidad ya presente en AEGIS-V).
- **Sin autoridad ambiental**: nada de rutas absolutas como autorización.
  Abrir relativo a un `dirfd` con `openat2` y
  `RESOLVE_BENEATH|RESOLVE_NO_MAGICLINKS` (y `RESOLVE_NO_SYMLINKS` donde
  aplique), `O_CLOEXEC` en todo, `close_range` al lanzar hijos para no
  filtrar fds, entorno saneado sin `LD_PRELOAD`.
- **Segunda muralla del kernel**: seccomp con allowlist de syscalls para el
  proceso confinado (denegar por defecto `mount`, `pivot_root`, `ptrace`,
  `process_vm_readv/writev`, `bpf`, `init_module/finit_module`,
  `kexec_load`, `reboot`, `swapon`, `setns`, `keyctl`, `perf_event_open`,
  `open_by_handle_at`, `io_uring_*` si no se necesita…), Landlock para
  filesystem/red, namespaces cuando aporten, `no_new_privs` y bounding set
  vacío. Ojo: seccomp-BPF **no puede** autorizar por contenido de punteros
  (rutas, buffers) de forma segura — eso es trabajo del broker y de
  Landlock/`openat2`, no del filtro.
- **Handles no adivinables ni enumerables**: slot+generation secuenciales
  bastan si el broker solo acepta handles del proceso dueño (tabla por
  proceso/sesión, comprobación de propietario en cada uso); si un handle
  puede presentarlo otro proceso, necesita además un componente aleatorio
  amplio o ligadura criptográfica a la sesión. Nunca aceptar un handle
  "porque el número existe".
- **Errores que no filtran**: handle inválido, revocado y ajeno devuelven el
  mismo error; nada de distinguir "existe pero no es tuyo".

### Tests que deben existir antes de fiarse

Reusar slot tras revocar y presentar el handle viejo; revocar concurrentemente
con una operación en curso; `fork` + `SCM_RIGHTS` intentando escapar de la
revocación; `mmap` e `io_uring` tras revocar; derivar con más derechos/cotas;
handle de otro proceso; generación cerca del límite; y el de §6: restaurar
snapshot y presentar handles emitidos después del snapshot.

## 6. Snapshot: congelar una máquina es copiar sus secretos

Distinguir dos cosas que se llaman igual:

- **Snapshot de filesystem/disco**: vuelven los ficheros, arranque nuevo,
  procesos nuevos. Riesgos: rollback (§6.3) y secretos en disco.
- **Snapshot completo (RAM + estado de CPU/dispositivos)**: la máquina
  continúa donde estaba. Todo lo que estaba en RAM —claves de sesión TLS,
  tokens en entornos de proceso, datos descifrados, estado del RNG, layout
  ASLR/KASLR, canarios, tabla de capabilities con sus generaciones— queda
  escrito en un fichero y resucita en cada restauración. Un snapshot de RAM
  es un volcado de memoria que además se ejecuta: tratarlo con la misma
  sensibilidad que la memoria misma.

### 6.1 Clonar ≠ reanudar

Reanudar una vez la propia máquina (suspender/despertar) conserva identidad y
es el caso seguro. **Clonar** —restaurar el mismo snapshot varias veces, o
seguir usando el original y además un clon— duplica todo lo que debía ser
único:

- **Entropía**: el estado del CRNG del kernel y los pools de RNG en userland
  se repiten entre clones; claves, nonces y tokens generados tras restaurar
  pueden coincidir entre clones, rompiendo la criptografía que los usa.
  Linux resiembra el CRNG al detectar cambio de VM Generation ID (desde
  5.18, si el hipervisor lo expone), pero eso no arregla los RNG cacheados
  en procesos ni los identificadores ya generados.
- **Identidad**: `machine-id`, claves de host SSH, UUIDs, MAC/IP, hostname:
  dos clones son indistinguibles y comparten claves privadas.
- **Sesiones y leases**: tokens, cookies, conexiones TLS, bloqueos de
  fichero/leases de red y secuencias TCP duplicados; dos clones pueden
  escribir el mismo recurso creyendo tener el bloqueo en exclusiva.
- **Capabilities y generaciones (ABA por restauración)**: restaurar rebobina
  la tabla de capabilities y sus contadores de generación. Un handle emitido
  *después* del snapshot, revocado, puede volver a ser válido tras restaurar;
  y dos clones aceptan los mismos handles. Es el ABA de §5 con el tiempo
  como atacante: la generación monótona deja de serlo si el reloj de la
  máquina se rebobina.

### 6.2 Reglas para snapshot plantilla (clonable)

- Congelar **antes de que exista identidad**: sin claves de host, sin
  `machine-id` definitivo, sin tokens, sin sesiones de red, sin secretos en
  entorno, sin fichero de semilla RNG reutilizable, caché de `apk` limpia o
  verificada (§4). La plantilla es un sistema que aún no es nadie.
- **Inyectar identidad tras restaurar**, desde fuera (hipervisor/host):
  entropía fresca, `machine-id`, claves de host, red/MAC, credenciales de la
  sesión. Nada de eso viaja dentro del snapshot.
- **Época de restauración**: cada restauración recibe una época nueva e
  impredecible del host (VMGenID o equivalente) que invalida handles,
  sesiones y tokens anteriores; la tabla de capabilities incluye la época en
  la validación o se reemite entera tras restaurar. Sin época externa, no
  hay anti-ABA que sobreviva a un rollback.
- Resembrar RNG (kernel y procesos que cacheen), regenerar lo que deba ser
  único, resincronizar hora, revalidar leases antes de escribir nada.
- Si el diseño no puede garantizar lo anterior, el snapshot solo se reanuda
  **una vez** y se destruye; clonarlo queda prohibido por diseño, no por
  convención.

### 6.3 Integridad, rollback y protección en reposo

- **Restaurar es ejecutar código**: solo se restaura un snapshot firmado/
  autenticado (AEAD o firma sobre manifiesto + hashes), con la clave fuera
  del propio snapshot. Un snapshot manipulado es un kernel manipulado con
  pasos extra.
- **Cifrado en reposo** con clave que no viva junto al snapshot: el fichero
  contiene RAM, es decir, secretos en claro; permisos `600` y tratarlo como
  material de claves. Publicar/compartir un snapshot plantilla sin auditar
  qué llevaba en RAM equivale a publicar un volcado de memoria.
- **Anti-rollback**: restaurar un snapshot viejo deshace revocaciones,
  cambios de password, actualizaciones de seguridad de `apk`/kernel y logs
  de auditoría. Si eso importa, hace falta un contador monótono fuera del
  snapshot (host, TPM) y una versión mínima aceptable firmada en el
  manifiesto; sin ancla externa, el rollback es indetectable desde dentro.
- **Compatibilidad y mitigaciones**: un snapshot creado con
  `mitigations=off` o en otra CPU/microcódigo no debe restaurarse en un
  contexto que asume mitigaciones activas o viceversa; el manifiesto debe
  declarar kernel, cmdline relevante y características de CPU, y la
  restauración debe fallar cerrada si no coinciden con la política.

## 7. Perfiles: qué combinación es defendible

| Perfil | Consola root sin password | `mitigations=off` | Red/servicios | Snapshot clonable | Código no confiable |
|---|---|---|---|---|---|
| Laboratorio personal, sin red | Sí, asumido | Solo medido y visible | No | Solo reanudar 1 vez | No |
| Appliance personal con datos | Sí + LUKS + lock + Secure Boot | No por defecto | Solo opt-in, sin escucha | Plantilla pre-identidad (§6.2) | Confinado (§5) |
| Imagen distribuible a terceros | Documentado como riesgo; ofrecer login/lock | **No** | Cerrado por defecto | Plantilla pre-identidad | Confinado |
| Multi-tenant / sesiones de otros | **No** | **No** | Con autenticación real | Solo con época + resiembra (§6.2) | Aislamiento fuerte (VM) |

## 8. Líneas rojas (no negociables)

1. **Nada de `mitigations=off` por defecto** en imagen distribuible, ni con
   código no confiable, multi-tenant, navegador o secretos ajenos en la
   máquina. Solo perfil laboratorio explícito, medido y anunciado en consola.
2. **Nada de consola root alcanzable por red o serie remota** sin
   autenticación: ni getty en serie conectada a red, ni consola cloud/BMC
   abierta, ni shell de emergencia accesible a quien no tenga ya acceso
   físico total.
3. **Nada de password vacía o por defecto**: "sin password" = login por
   password bloqueado (`!` en shadow) y sin cuentas extra; nunca credencial
   conocida horneada en la imagen.
4. **Nada de `--allow-untrusted`** ni desactivar verificación de firmas de
   `apk`, de módulos o del kernel/initramfs, ni en scripts ni "temporalmente".
   Un `UNTRUSTED signature` se investiga; no se salta.
5. **Nada de podar el hardening**: la poda elimina subsistemas, no defensas.
   Si una opción de la lista obligatoria (KASLR, RWX estricto, stack
   protector, fortify, usercopy, init-on-alloc, seccomp, Landlock…) no puede
   estar, se documenta como riesgo aceptado con nombre y apellidos, no se
   pierde en un `olddefconfig`.
6. **Nada de kernel propio sin cadencia de parcheo**: sin reconstrucción ante
   CVEs, se usa el kernel de Alpine. Un kernel podado y congelado es menos
   seguro que uno grande y parcheado.
7. **Nada de entregar el fd real si la capability debe ser revocable**, ni
   autorizar por ruta/PID/número reutilizable: handle (slot, generación,
   época), validación y retención del objeto en la misma sección crítica,
   derivación solo reductora, revocación en cascada.
8. **Nada de generación que envuelve o se rebobina**: al límite, slot
   retirado y fallo cerrado; tras restaurar snapshot, época nueva externa o
   handles reemitidos. Un handle viejo nunca vuelve a valer.
9. **Nada de clonar snapshots con identidad o secretos dentro**: plantilla
   pre-identidad, identidad inyectada tras restaurar, RNG resembrado,
   sesiones invalidadas. Sin eso, reanudar una vez y destruir.
10. **Nada de snapshot sin autenticar ni cifrar en reposo**, ni restaurarlo
    si su manifiesto (kernel, mitigaciones, CPU, versión mínima) no cumple
    la política. El snapshot es RAM con secretos y código a la vez.
11. **Nada de secretos horneados** en imagen o plantilla: claves privadas,
    tokens, host keys y semillas RNG se generan por máquina o se inyectan
    tras el arranque/restauración.
12. **Nada de presentar el conjunto como "seguro" sin el modelo**: consola =
    root, sin red por defecto y código confiable son supuestos del diseño;
    si un uso los rompe, ese uso está fuera del modelo y hay que decirlo.

## 9. Checklist de verificación (CI de imagen y arranque)

```sh
# Kernel y mitigaciones
grep . /sys/devices/system/cpu/vulnerabilities/*   # sin "Vulnerable" no asumido
cat /proc/cmdline                                  # sin mitigations=off/nokaslr salvo perfil lab
zcat /proc/config.gz | grep -E 'RANDOMIZE_BASE|STRICT_KERNEL_RWX|STACKPROTECTOR_STRONG|FORTIFY_SOURCE|HARDENED_USERCOPY|SECCOMP_FILTER|SECURITY_LANDLOCK|MODULE_SIG_FORCE'
cat /proc/sys/kernel/tainted                       # 0; si no, saber por qué
# Consola y cuentas
grep '^root:' /etc/shadow                          # root:!… bloqueado, sin hash
ss -tulnp                                          # vacío: nada escuchando
ip -br link                                        # solo lo UP por defecto
find / -xdev -perm -4000                           # vacío: cero SUID
# apk
ls /etc/apk/keys                                   # solo claves esperadas, hashes fijados en repo
grep -r allow-untrusted /etc /usr/local/bin 2>/dev/null   # vacío
apk verify <paquete-local>.apk                     # antes de instalar cualquier .apk suelto
```

Pruebas manuales: editar cmdline en el bootloader no debe dar shell sin
password si se promete arranque protegido; matar la shell la relanza sin caer
a `getty`/`sh` genérico; handle revocado y slot reutilizado no resuelve;
handle anterior a un snapshot no resuelve tras restaurar con época nueva; dos
clones de la plantilla no comparten `machine-id`, host keys ni salidas de RNG;
restaurar un snapshot con un byte alterado falla la autenticación.

## 10. Decisiones para el coordinador

1. Declarar el perfil objetivo (§7) antes de decidir `mitigations=off`,
   consola y snapshot: las tres decisiones dependen de él.
2. Kernel: módulos firmados forzados o `CONFIG_MODULES=n`; lista de hardening
   obligatoria y prohibida en CI; cadencia de parcheo con responsable.
3. Consola: LUKS + Secure Boot + lock como paquete si hay datos que proteger;
   serie y consolas remotas inventariadas.
4. `apk`: claves fijadas en build, lockfile de versiones/hashes, prohibición
   de `--allow-untrusted` en cualquier script del repo (grep en CI).
5. Capabilities: broker que media operaciones revocables, handles
   (slot, generación, época), tests anti-ABA de §5 como requisito de merge.
6. Snapshot: plantilla pre-identidad con inyección post-restauración y época
   externa, o reanudar-una-vez; manifiesto firmado con versión mínima
   anti-rollback.

## Fuentes

- Kernel Self-Protection Project, ajustes recomendados:
  https://kspp.github.io/Recommended_Settings
- Firma de módulos del kernel (permisivo vs. forzado):
  https://docs.kernel.org/5.3/admin-guide/module-signing.html
- `apk(8)`: `--allow-untrusted`, directorios de claves confiables:
  https://man.archlinux.org/man/apk.8.en.txt
- Mitigaciones de CPU y `mitigations=off`:
  https://wiki.bitsy.services/wiki/cs/speculative-execution/transient-execution/checking-mitigations/
- `pidfd` frente a reuso de PID:
  https://dixon.cx/blog/linux-pidfds-closing-pid-reuse-race.html
- `openat2` y `RESOLVE_BENEATH`:
  https://rodhat.com/tips/2026-09-12-openat2-resolve-flags/
- Snapshot de microVM: unicidad, entropía y secretos:
  https://aiwithghost.com/news/news-what-a-microvm-snapshot-really-contains-and-the-three-ways-restoring-one-goes-wr/
  y https://www.pandastack.ai/blog/firecracker-snapshot-secrets-security/
