# 07 — Syscalls Linux sobre `ecall`/capabilities de AEGIS-QEMU

Rol 7/15. Inspección de `~/workspace/projects/AEGIS-QEMU` (código, no solo docs)
y diseño de compatibilidad Linux para: `write`, `read`, `exit`, `brk`, `mmap`,
`openat`, `close`, `fstat`, `uname`, `getpid`, `clock_gettime`.

## 0. Conclusión ejecutiva

- Hoy existen **5 ecalls nativos** (`putc/getc/exit/ticks/puts`), suficientes
  para una shell de juguete, insuficientes para una libc: no hay fds, ni
  filesystem, ni heap (`brk`/`mmap`), ni reloj real, ni identidad de proceso,
  ni convenio de errores `-errno`.
- La base aprovechable es real: despacho centralizado en `devices.rs`,
  memoria guest con rangos comprobados todo-o-nada en `puts`, UART por colas,
  timer monótono, y una tabla de capabilities de memoria con handles
  anti-ABA en `caps.rs`. Pero las capabilities **no están integradas** en
  `Vm`/`interp`/`devices` (solo viven en `snapshot.rs` como tabla vacía al
  lanzar y en tests): ningún load/store ni ecall las comprueba hoy.
- Diseño propuesto: **un único gateway `ecall 6` = syscall Linux**, con el
  número en un registro (no en el inmediato), personalidad por proceso
  (`x86_64` | `aarch64`) que selecciona tabla de números y layouts de
  structs, argumentos en `r11..r16`, retorno/`-errno` en `r10`, y autoridad
  expresada como capabilities de objeto (fd, directorio, memoria, reloj)
  además de las de rango ya existentes. Los ecalls 1–5 quedan como ABI
  nativa legacy, sin cambios.
- Alcance honesto: esto da una **ABI de syscalls para programas guest AEGIS**
  (p. ej. un port de musl o un shim de libc compilado a bytecode AEGIS).
  No ejecuta binarios ELF x86_64/aarch64: eso exigiría además traducción de
  ISA, loader ELF y modelo de memoria por páginas, fuera de este rol.

## 1. Qué existe hoy (verificado en código)

### 1.1 ISA y despacho

- `src/isa.rs`: `Ecall = 0x30`; el número de llamada va en `imm9`
  (con signo, rango `-256..=255`). 32 registros `r0..r31`, `r0 = 0`.
- `src/verifier.rs`: para `Ecall` solo exige `rd = rs1 = rs2 = 0`; **cualquier
  `imm` verifica**, incluidos números inexistentes (fallan en runtime).
- `src/interp.rs`: `Vm { regs, pc, mem, devices, program, steps }` delega
  `Ecall imm` entero en `devices.ecall(imm, &mut regs, &mem.data)`.
  `Ok(true)` → `Outcome::Exited(regs[11])`; `Err(msg)` →
  `Outcome::Fault(...)` (la VM muere). Cada instrucción hace
  `timer.tick(1)` antes de ejecutarse.
- `src/devices.rs`: `Devices { uart, timer }` y
  `ecall(&mut self, code: i16, regs: &mut [u64;32], mem: &[u8])
  -> Result<bool, String>`:

  | imm | Nombre | Convenio | Semántica exacta |
  |---|---|---|---|
  | 1 | `putc` | byte bajo de `r11` | a `Uart.output`; sin retorno |
  | 2 | `getc` | → `r10` | byte FIFO o `u64::MAX` (−1) si no hay entrada |
  | 3 | `exit` | código en `r11` | `Ok(true)`; código `u64` íntegro, sin truncar |
  | 4 | `ticks` | → `r10` | contador de instrucciones ejecutadas |
  | 5 | `puts` | ptr `r11`, len `r12` | copia `mem[ptr..ptr+len]` a UART; OOB/overflow = fault, todo-o-nada; `len=0` no-op aunque ptr sea inválido |
  | otro | — | — | fault `ecall desconocido` |

  Solo `getc`/`ticks` escriben un registro (`r10`); `r11/r12` se conservan.
  No hay convenio para argumentos 3.º–6.º ni para errores recuperables.

- **Limitación clave**: `mem: &[u8]` es inmutable. Ningún ecall puede escribir
  en memoria guest, así que hoy son imposibles `read` (rellenar buffer),
  `fstat`, `uname` y `clock_gettime` (rellenar structs), aunque se añadieran
  números nuevos. La firma tiene que cambiar (ver §5.1).
- Motores rápidos: `src/threaded.rs` (`run_fast`) solo acepta `ecall 3`
  (exit); los JIT (`src/jit_x86.rs`, `src/jit_aarch64.rs`) **rechazan todo
  programa con `Ecall`** (`compile -> None`). La compatibilidad Linux nace,
  por tanto, solo en el intérprete principal; threaded/JIT necesitarían
  bailout al intérprete ante `ecall 6` (ver §5.5).

### 1.2 Dispositivos

- `src/uart.rs`: salida = `Vec<u8>` acumulada que el host drena con
  `take_output()`; entrada = cola FIFO que el host rellena con
  `push_input()`. Sin E/S real, sin distinción stdout/stderr, sin EOF,
  sin bloqueo: "no hay byte" y "fin de entrada" son el mismo `-1`.
- `src/timer.rs`: `ticks: u64` saturante, avanzado por el intérprete a
  1/instrucción. Es un contador de pasos determinista, **no** un reloj:
  no tiene unidad temporal, ni origen, ni variantes realtime/monotonic.

### 1.3 Memoria

- `src/memory.rs`: `GuestMemory { data: Vec<u8> }` plana, tamaño fijo al
  crear la VM, inicializada a cero, accesos 8/64-bit little-endian sin
  alineación, fuera de rango → `None`/`false` sin escritura parcial.
- `src/interp.rs` (`Vm::new`/`new_image`): el programa se copia en el
  offset 0; código y datos comparten espacio, sin páginas ni permisos
  (los motores ejecutan desde el `Vec<Word>` verificado, no desde memoria,
  así que sobrescribir el código en memoria no cambia la ejecución).
  No hay noción de `.text/.data/.bss`, heap, stack, `brk` ni regiones:
  el guest usa offsets fijos pactados (la shell, p. ej., buffer en
  `0x2000`, memoria ≥ `0x20a0`; `main.rs` usa 9216 B para la shell y
  65536 B para el OS guest). `src/loader.rs` es binario crudo sin cabecera:
  sin metadatos de segmentos de los que derivar un heap.

### 1.4 Capabilities

- `src/caps.rs`: `CapabilityTable` de **rangos de memoria** `[base, base+len)`
  con permisos `read`/`write` (sin `exec`). Handle opaco
  `(generación << 32) | (slot+1)`, `0` inválido, generación incrementada al
  revocar ⇒ un handle revocado nunca resucita aunque el slot se recicle
  (anti-ABA); slot retirado si la generación agota `u32`. `issue/check/
  revoke` O(1), `revoke_all` O(n). `check` valida permiso, rango, acceso de
  longitud 0 en el extremo y no-envoltura de `u64`. Es una pieza sólida y
  reutilizable tal cual para memoria.
- **No integrada**: `Vm` no tiene tabla de capabilities; `interp` comprueba
  loads/stores solo contra los límites de `GuestMemory`; `devices.ecall`
  comprueba `puts` solo contra `mem.len()`. El único uso en producción es
  `src/snapshot.rs`: `LaunchedVm` nace con tabla vacía y `CapToken` ligado a
  `(program_id, generación, handle)`, revocada en cada reset. Es decir, hoy
  la autoridad efectiva del guest es "toda su memoria + UART + exit", y
  `caps.rs` es un mecanismo disponible, no una frontera aplicada.
- No existen capabilities de objeto (fichero, directorio, reloj, proceso),
  ni derivación/atenuación (emitir una cap hija con menos derechos), ni
  paso de handles al guest por ecall: el guest nunca ha visto un handle.

### 1.5 Guest actual

- `guest/shell.aegis` / `guest/os.aegis` usan solo los ecalls 1–5; el comando
  `uname` de la shell es una cadena fija en bytecode, no una syscall.
  `src/lang.rs` (AegisLang) emite `ecall 1/3/5`; `src/assembler.rs` acepta
  `ecall imm9`. Todo esto debe seguir funcionando: la ABI Linux es aditiva.

## 2. Números Linux: x86_64 vs aarch64

Las dos arquitecturas **no comparten numeración**. x86_64 tiene tabla propia;
aarch64 usa la tabla genérica (`asm-generic/unistd.h`), donde ni siquiera
existe `open` (solo `openat`).

| Syscall | x86_64 | aarch64 (genérica) | ¿Cabe en `imm9` (−256..255)? |
|---|---:|---:|---|
| `read` | 0 | 63 | sí / sí |
| `write` | 1 | 64 | sí / sí |
| `close` | 3 | 57 | sí / sí |
| `fstat` | 5 | 80 | sí / sí |
| `mmap` | 9 | 222 | sí / solo como −34 |
| `brk` | 12 | 214 | sí / solo como −42 |
| `getpid` | 39 | 172 | sí / sí |
| `exit` | 60 | 93 | sí / sí |
| `uname` | 63 | 160 | sí / sí |
| `clock_gettime` | 228 | 113 | solo como −28 / sí |
| `openat` | 257 | 56 | **no** / sí |
| `exit_group` (extra, ver §6) | 231 | 94 | solo como −25 / sí |

Consecuencias de diseño:

1. **El número no puede ir en el inmediato.** `openat` x86_64 (257) no cabe
   en `imm9`; y los valores 128–255 llegarían a `devices.rs` como negativos
   (`i16`), obligando a reinterpretar `imm as u8` con semántica confusa y
   colisión conceptual con futuros ecalls nativos negativos. Además, el
   mismo `imm` significaría cosas distintas según personalidad
   (`imm=63` = `uname` en x86_64, `read` en aarch64) y chocaría con la ABI
   nativa (`imm=1` ya es `putc`, pero en x86_64 es `write`; `imm=3` es
   `exit` nativo y `close` en x86_64).
2. Por tanto: gateway único `ecall 6`, número en registro, traducción por
   personalidad a un enum canónico interno (§3). El ensamblador puede ofrecer
   pseudo-instrucción `syscall write` que expande a cargar el número de la
   personalidad elegida y emitir `ecall 6`; el bytecode no codifica la tabla.

### 2.1 Convenio de registros de referencia (Linux real)

| | x86_64 | aarch64 |
|---|---|---|
| nº syscall | `rax` | `x8` |
| args 1–6 | `rdi, rsi, rdx, r10, r8, r9` | `x0..x5` |
| retorno | `rax` | `x0` |
| error | `rax = -errno` (−4095..−1) | `x0 = -errno` |
| clobbered | `rcx, r11` | — (solo `x0`) |

El guest AEGIS no tiene esos registros; lo que se copia es la **semántica**
(números, orden de args, `-errno`, layouts), no el convenio físico. El
convenio físico AEGIS se define en §3.2 extendiendo el actual
(`r10` retorno, `r11` arg1, `r12` arg2) en vez de inventar otro.

## 3. Diseño ABI propuesto

### 3.1 Gateway y personalidad

- `ecall 6` = syscall Linux. `r10` = número de syscall a la entrada;
  `r11..r16` = argumentos 1–6; a la salida `r10` = retorno o `-errno`
  (como `u64` en complemento a dos). Ningún otro registro se modifica
  (salvo la memoria guest que la syscall deba rellenar).
- Cada proceso guest declara una **personalidad** al lanzarse
  (`Personality::LinuxX86_64 | LinuxAarch64`), fijada por el host/loader,
  no cambiable por el guest. Determina: tabla de números, layouts de
  `struct stat`/`utsname`/`timespec`, valores de flags que difieren
  (p. ej. `O_DIRECTORY`: `0x10000` x86_64 vs `0x4000` aarch64;
  `MAP_ANONYMOUS = 0x20`, `PROT_*`, `AT_FDCWD = -100`, `CLOCK_*` coinciden)
  y el campo `machine` de `uname`.
- Traducción en una sola tabla por personalidad:
  `fn translate(pers, nr: u64) -> Option<Sys>` con
  `enum Sys { Read, Write, Exit, Brk, Mmap, Openat, Close, Fstat, Uname,
  Getpid, ClockGettime, /* futuros */ }`. Número desconocido o no
  implementado → `-ENOSYS` (38), **nunca fault**: así una libc puede probar
  syscalls opcionales y degradar, como en Linux.
- Alternativa descartada: números canónicos aarch64 directos en `imm`
  (caben casi todos). Se descarta por §2.1: colisión con la ABI nativa,
  negativos para ≥128, y dos superficies de despacho que mantener en
  intérprete/threaded/JIT/verifier.

### 3.2 Errores: `-errno`, no fault

Hoy todo error de ecall mata la VM (`Outcome::Fault`). Para Linux eso es
incompatible: un puntero malo es `-EFAULT`, un fd malo `-EBADF`, y el
programa sigue. Regla propuesta:

- Errores **del guest** (args, fds, rutas, rangos) → `-errno` en `r10`,
  ejecución continúa. Errnos usados por este subconjunto:
  `ENOENT 2, EIO 5, EBADF 9, EAGAIN 11, ENOMEM 12, EACCES 13, EFAULT 14,
  EINVAL 22, EMFILE 24, ENOSYS 38, ENOTDIR 20, EISDIR 21`.
- `Outcome::Fault` queda para lo que ya era fault de máquina (opcode
  inválido, salto fuera, ecall nativo desconocido) y para bugs del host.
- Validación de punteros: reutilizar el patrón de `puts` (comprobar rango
  completo con `checked_add` antes de tocar nada) pero devolviendo
  `-EFAULT` y, donde Linux admite parciales (`read`/`write`), transfiriendo
  solo el prefijo válido (ver §4). Ninguna syscall escribe en memoria guest
  fuera del rango validado, y ninguna lee rutas/buffers sin validar antes.

### 3.3 Capabilities: de rangos a objetos

Extender el modelo sin romper `caps.rs`: la tabla actual sigue siendo la de
**memoria**; se añaden tablas de objeto con la misma disciplina
(handle = `(generación, slot)`, revocación anti-ABA, fallo cerrado):

```rust
// Esbozo, no código final.
struct Process {
    personality: Personality,
    pid: u32,
    fds: FdTable,          // fd (i32 pequeño) -> Cap<FdObject> con derechos
    cwd: DirCap,           // autoridad para rutas relativas / AT_FDCWD
    mem_caps: CapabilityTable, // la de caps.rs, ahora sí consultada
    brk_base: u64, brk_cur: u64,
    arena: MmapArena,      // regiones mmap vivas + permisos
    exit_code: Option<u64>,
}
enum FdObject { ConsoleIn, ConsoleOut, ConsoleErr, File(FileRef), Dir(DirRef), Null }
struct FdRights { read: bool, write: bool, append: bool, seek: bool }
```

- **El fd es el capability handle visible**: entero pequeño índice en la
  tabla del proceso, como en Linux/Unix y en sistemas de capabilities tipo
  Capsicum/WASI. El guest nunca ve fds ni rutas del host. Cerrar revoca;
  reabrir puede reutilizar el número de fd (como Linux exige: el menor libre)
  pero la generación interna impide que una referencia vieja del host
  resucite — mismo truco anti-ABA de `caps.rs`, aplicado dentro de la tabla.
- Fds 0/1/2 nacen preabiertos sobre la consola (UART): 0 lectura, 1 y 2
  escritura. Para que `write(2,…)` sea distinguible hace falta separar la
  salida de la UART en dos buffers (stdout/stderr) o etiquetar los bytes;
  hoy hay un solo `output` (§4, `write`).
- `openat(dirfd, path, flags, mode)`: `dirfd` debe ser una `DirCap` del
  proceso (o `AT_FDCWD` = la `cwd` preabierta por el host). La resolución
  queda confinada bajo ese directorio: rutas absolutas solo si el host
  concedió una raíz, `..` que escape del dirfd → `-EACCES`/`-ENOENT`
  (estilo `openat2 RESOLVE_BENEATH`). Sin cap de directorio concedida por
  el host, `openat` devuelve `-ENOENT`/`-EACCES`: el guest no puede inventar
  autoridad, que es exactamente la tesis de AEGIS-V.
- Memoria: `brk`/`mmap` emiten/ajustan capabilities de rango en
  `mem_caps` con los `PROT_*` pedidos (añadir bit `exec` a `Slot` si se
  quiere modelar `PROT_EXEC`; hoy solo hay read/write). Toda copia
  syscall↔guest (`read`, `write`, `fstat`, `uname`, `clock_gettime`,
  lectura de `path`) se valida con `mem_caps.check(handle_del_proceso,
  ptr, len, write)` además de contra los límites físicos. Para que eso sea
  una frontera real y no decorativa, `interp` también debería consultar
  `mem_caps` en `Load/Store` — decisión mayor (coste por acceso, qué cap
  usa cada instrucción si el guest no pasa handles en loads) que este rol
  recomienda resolver como "cap implícita del proceso sobre sus regiones
  mapeadas": el proceso solo puede tocar lo que `brk`/`mmap`/loader le
  mapearon, comprobado contra la lista de regiones, no contra un handle
  por instrucción. Mientras eso no exista, hay que documentar que
  `PROT_NONE`/solo-lectura de `mmap` es **asesorativo** (ver §4, `mmap`).
- Reloj y pid no necesitan cap visible en la ABI Linux (son syscalls sin
  handle), pero internamente el host puede denegarlas por política del
  proceso (`-ENOSYS`/`-EPERM`); por defecto se conceden.

### 3.4 Layout de memoria del proceso

Sin esto, `brk`/`mmap` no tienen dónde crecer (programa en offset 0,
memoria fija). Propuesta mínima sobre la memoria plana actual:

```
0x0000_0000  imagen (código+datos, como hoy; futuro: segmentos ELF)
   ...       hueco / guard (sin mapear)
brk_base     heap brk  ── crece hacia arriba hasta brk_limit
   ...       arena mmap ── asignador bump por páginas de 4096, crece hacia abajo
mem_len      techo de la memoria guest (fijo al crear la VM)
   stack     región fija reservada por el loader (hoy: convención del guest)
```

- El loader/host fija `brk_base` (fin de imagen redondeado a página),
  tamaño de arena y stack al crear el proceso; `GuestMemory` sigue siendo
  un `Vec<u8>` de tamaño fijo: `brk`/`mmap` administran **subrangos** de ese
  vector, no piden memoria al host. Crecer más allá → `-ENOMEM` (o `brk`
  devuelve el límite actual, ver §4). Esto mantiene el determinismo y el
  coste de lanzamiento que AEGIS-QEMU ya mide, a cambio de un techo fijo
  declarado al lanzar.
- Página = 4096 en ambas personalidades (aarch64 Linux admite 16K/64K;
  4096 es el denominador común y lo que asume musl por defecto vía
  `AT_PAGESZ` cuando exista auxv).

## 4. Mapeo syscall a syscall

Resumen (detalle debajo):

| Syscall | Base actual | Estado | Falta principal |
|---|---|---|---|
| `write` | `puts` (5) + `putc` (1) | parcial | fd, retorno = bytes, parciales, stderr, `-EFAULT/-EBADF` |
| `read` | `getc` (2) | parcial débil | buffer (mem mutable), fd, EOF vs `EAGAIN`, retorno = bytes |
| `exit` | `exit` (3) | casi completo | truncar a 8 bits; alias `exit_group` |
| `brk` | — | ausente | layout, heap, cero-relleno, cap de rango |
| `mmap` | — | ausente | arena, permisos, `munmap` compañero |
| `openat` | — | ausente | VFS, dir caps, tabla de fds, rutas |
| `close` | — | ausente | tabla de fds |
| `fstat` | — | ausente | struct stat por personalidad, metadatos |
| `uname` | cadena en shell | ausente | struct utsname en memoria guest |
| `getpid` | — | ausente | identidad de proceso (trivial) |
| `clock_gettime` | `ticks` (4) | parcial débil | reloj real ns, `timespec` en memoria, ids de reloj |

### `write(fd, buf, count) -> ssize_t` — x86_64: 1, aarch64: 64

- Existe: `puts` ya valida `[ptr, ptr+len)` todo-o-nada y vuelca a UART;
  `putc` cubre el caso 1 byte. Es el 80 % de `write(1,…)`.
- Falta: (a) despachar por fd (1/2 → consola, fichero → VFS) con derecho de
  escritura en la cap, si no `-EBADF`; (b) devolver bytes escritos en `r10`
  (hoy `puts` no devuelve nada); (c) semántica parcial: si el buffer cruza
  el fin de una región válida, Linux escribe el prefijo y devuelve su
  longitud, y solo da `-EFAULT` si el primer byte ya es inválido — hay que
  decidir entre eso o mantener todo-o-nada documentando la desviación
  (recomendado: parcial, es lo que espera una libc); (d) separar stderr;
  (e) `count = 0` → 0 sin tocar el puntero (coherente con `puts` len 0).

### `read(fd, buf, count) -> ssize_t` — x86_64: 0, aarch64: 63

- Existe: `getc` saca 1 byte FIFO de la UART.
- Falta casi todo: (a) escribir en memoria guest ⇒ firma `mem: &mut [u8]`
  (§5.1); (b) leer hasta `count` bytes de golpe; (c) distinguir tres casos
  que hoy son uno: datos → n>0, EOF → 0, sin datos pero no EOF →
  bloquear o `-EAGAIN`. La UART necesita un flag `input_closed` (EOF) que
  el host active, y el bucle de ejecución una salida `Outcome::Blocked`
  (o equivalente) para que el host alimente entrada y reanude, en vez de
  quemar pasos con `-EAGAIN` en bucle; con `O_NONBLOCK` en el fd sí se
  devuelve `-EAGAIN` (11). (d) fd/derecho de lectura → `-EBADF`;
  buffer inválido → `-EFAULT` sin consumir entrada.

### `exit(status)` — x86_64: 60, aarch64: 93 (+ `exit_group` 231/94)

- Existe: `ecall 3` con código en `r11`, `Outcome::Exited(u64)`.
- Falta: truncar `status & 0xFF` como Linux (hoy un guest puede salir con
  código `2^40` y `main.rs` lo castea a `i32`); aceptar también
  `exit_group` como alias exacto (proceso monohilo: son idénticos, y es la
  que llama musl al salir de `main` vía `exit`). No retorna nunca.

### `brk(addr) -> void*` — x86_64: 12, aarch64: 214

- Existe: nada. Memoria fija, sin heap ni metadatos.
- Diseño: `brk(0)` devuelve `brk_cur`; `brk(nuevo)` si
  `brk_base ≤ nuevo ≤ brk_limit`, ajusta, pone a cero lo crecido (Linux lo
  garantiza; nuestro `Vec` ya nace a cero pero al encoger y re-crecer hay
  que re-ceroar para no filtrar datos viejos del propio proceso), emite/
  ajusta la cap de rango del heap y devuelve `nuevo`. Si no puede, devuelve
  `brk_cur` sin cambiar nada (**no** `-ENOMEM`: así es la ABI real, la libc
  lo detecta comparando). Encoger por debajo de `brk_base` se ignora
  devolviendo el actual.

### `mmap(addr, len, prot, flags, fd, off) -> void*` — x86_64: 9, aarch64: 222

- Existe: nada (ni siquiera hay `mmap` del host: `snapshot.rs` documenta que
  sin crates no se usa; el guest tampoco tiene regiones).
- Diseño por fases: **fase 1, solo `MAP_PRIVATE|MAP_ANONYMOUS`** (lo que usa
  un malloc/musl para arenas y stacks de hilo): `len` redondeado a página,
  asignador bump descendente en la arena (§3.4) con lista de regiones
  libres para reusar huecos, cero-relleno, cap de rango con `prot`,
  retorno = dirección o `-ENOMEM/-EINVAL` (len 0, flags no soportados).
  `addr` sin `MAP_FIXED` = pista ignorada; `MAP_FIXED` solo sobre arena
  libre o región propia, si no `-EINVAL` (no pisar imagen/heap/stack).
  **Fase 2**: file-backed `MAP_PRIVATE` sobre fd con derecho de lectura
  (copia al mapear; sin páginas no hay COW perezoso real) y `MAP_SHARED`
  solo si hay VFS compartida que lo respalde — si no, `-ENOSYS`/`-EINVAL`
  honesto en vez de fingirlo.
- Honestidad: sin MMU ni chequeo de caps en `Load/Store`, `PROT_NONE` y
  solo-lectura **no se fuerzan** en accesos directos del guest; sí se
  fuerzan en copias de syscall. Documentarlo como limitación hasta que
  `interp` consulte regiones (§3.3). Compañeros imprescindibles aunque no
  estén en la lista del rol: `munmap` (11/215) y `mprotect` (10/226);
  sin `munmap`, la arena solo crece y cualquier libc se ahoga.

### `openat(dirfd, path, flags, mode) -> fd` — x86_64: 257, aarch64: 56

- Existe: nada. No hay filesystem ni rutas en todo AEGIS-QEMU
  (`docs/architecture.md` §6: "el guest no puede abrir ficheros").
- Diseño: VFS mínima tras un trait del host con dos backends: memoria
  (mapa ruta→bytes, para tests y guest autónomo) y directorio del host
  concedido como `DirCap` (para uso real, confinado §3.3). `path` se copia
  de memoria guest con límite (p. ej. 4096) y validación de rango y de
  NUL; sin NUL → `-ENAMETOOLONG`/`-EFAULT`. Flags: `O_RDONLY/WRONLY/RDWR`,
  `O_CREAT`, `O_TRUNC`, `O_APPEND`, `O_DIRECTORY`, `O_CLOEXEC` (aceptado,
  sin efecto monoproceso), `O_NONBLOCK` (afecta a `read`); desconocidas →
  `-EINVAL` o ignoradas según riesgo (recomendado: `-EINVAL` solo para las
  que cambian semántica, p. ej. `O_DIRECT`). Errores: `-ENOENT`, `-ENOTDIR`,
  `-EISDIR`, `-EACCES`, `-EMFILE` (tabla llena; límite declarado, p. ej.
  64 fds). Devuelve el menor fd libre ≥ 0. `mode` se acepta y se guarda
  como permisos del fichero creado (para `fstat`), sin umask al principio.
- Nota de personalidad: en aarch64 no existe `open`; en x86_64 `open` (2)
  puede aceptarse como `openat(AT_FDCWD,…)` gratis una vez exista esto.

### `close(fd) -> int` — x86_64: 3, aarch64: 57

- Existe: nada (no hay fds que cerrar).
- Diseño: revoca la cap del slot (generación++, anti-ABA interno), libera
  el número para reuso, devuelve 0; fd inexistente o ya cerrado →
  `-EBADF`. Cerrar 0/1/2 es legal (la consola sigue existiendo como objeto;
  se cierra la referencia del proceso) y un `openat` posterior puede
  reutilizar ese número, como en Linux.

### `fstat(fd, statbuf) -> int` — x86_64: 5, aarch64: 80

- Existe: nada; y requiere escribir struct en memoria guest.
- Diseño: serializar según personalidad — `struct stat` x86_64 = 144 B,
  aarch64 = 128 B, campos y offsets distintos: **no** se puede volcar un
  struct de Rust; hay que escribir campo a campo little-endian en el
  buffer validado (tamaño exacto; si el rango no cabe entero → `-EFAULT`
  sin escritura parcial). Contenido mínimo creíble: `st_mode` (consola:
  `S_IFCHR|0666`; fichero: `S_IFREG|permisos`; dir: `S_IFDIR|0755`),
  `st_size`, `st_nlink = 1`, `st_blksize = 4096`, `st_blocks`, tiempos
  (del VFS o cero/`clock` de arranque), `st_dev`/`st_ino` estables por
  objeto (la libc los usa para identidad; un ino único por fichero del
  VFS basta), `st_uid/gid = 0` o 1000 fijos documentados. fd malo →
  `-EBADF` antes de tocar memoria.

### `uname(buf) -> int` — x86_64: 63, aarch64: 160

- Existe: solo la cadena del comando `uname` en la shell guest.
- Diseño: `struct utsname` = 6 campos × 65 B = 390 B en ambas
  personalidades (mismo layout, buena noticia). Rellenar con NUL-padding:
  `sysname = "Linux"` (es la compatibilidad que se promete; si se pusiera
  "AEGIS", software que hace `strcmp(sysname,"Linux")` se rompería — la
  identidad AEGIS puede ir en `version`), `nodename = "aegis"`,
  `release = "6.0.0-aegis"` (o la que se fije), `version = "#1 AEGIS-QEMU"`,
  `machine = "x86_64" | "aarch64"` según personalidad, `domainname = ""`.
  Buffer que no cabe entero → `-EFAULT` sin parciales.

### `getpid() -> pid_t` — x86_64: 39, aarch64: 172

- Existe: nada; no hay concepto de proceso.
- Diseño: pid asignado al crear el `Process` (1 para el primer/único guest,
  como init; contador del host si hay varios). Constante durante la vida
  del proceso. Gratis una vez existe `Process`; sin él, ni siquiera hay
  dónde guardar el valor. (Vecinos que pedirá una libc: `gettid`,
  `getppid`, `getuid/getgid` → constantes documentadas.)

### `clock_gettime(clockid, tp) -> int` — x86_64: 228, aarch64: 113

- Existe: `ticks` (instrucciones), monótono y determinista pero sin unidad.
- Diseño: fuente de reloj **del host** inyectada en `Devices`/`Process`
  (trait `Clock { fn now(clockid) -> Timespec }`, para poder usar un reloj
  falso determinista en tests y en modo reproducible): `CLOCK_REALTIME (0)`
  y `CLOCK_MONOTONIC (1)` como mínimo; `CLOCK_MONOTONIC_RAW (4)`,
  `CLOCK_BOOTTIME (7)` como alias de monotonic; id desconocido →
  `-EINVAL`. Escribir `struct timespec { i64 tv_sec; i64 tv_nsec }`
  (16 B, mismo layout en ambas personalidades) en memoria validada.
  `ticks` se conserva como ecall nativo para benchmarks/determinismo, pero
  **no** debe disfrazarse de `CLOCK_MONOTONIC`: su ritmo depende del motor
  (intérprete vs threaded vs JIT) y rompería cualquier timeout. Si se
  quiere un modo 100 % determinista, el reloj falso avanza con `ticks`
  a una frecuencia declarada (p. ej. 1 tick = 1 µs) y se documenta.

## 5. Cambios de arquitectura necesarios (orden sugerido)

### 5.1 Firma de despacho y propiedad del estado

```rust
// Hoy:  Devices::ecall(code: i16, regs, mem: &[u8]) -> Result<bool, String>
// Propuesta:
pub enum Flow { Continue, Exited(u64), Blocked } // Blocked: read sin datos
pub fn ecall(ctx: &mut SyscallCtx, code: i16) -> Result<Flow, String>;

pub struct SyscallCtx<'a> {
    pub regs: &'a mut [u64; 32],
    pub mem: &'a mut GuestMemory,   // &mut: read/fstat/uname/clock escriben
    pub devices: &'a mut Devices,   // UART (stdin/stdout/stderr), reloj
    pub process: &'a mut Process,   // personalidad, fds, caps, brk, arena
}
```

`Vm` gana un campo `process: Process` (o el proceso vive fuera y `Vm` lo
referencia; ojo: `snapshot.rs` y otros módulos construyen `Vm` con literal
— `interp.rs` ya advierte de ello —, así que hay que actualizar esos
constructores y el reset: un reset debe revocar fds/caps y reabrir 0/1/2,
igual que hoy limpia UART y timer). El préstamo `&mut mem` + `&mut devices`
+ `&mut regs` exige partir el préstamo de `Vm` en `interp` (campos
disjuntos: viable sin `unsafe`).

### 5.2 Módulo nuevo `src/linux.rs` (o `src/syscall.rs`)

Tabla de traducción por personalidad, `enum Sys`, implementación de cada
syscall sobre `SyscallCtx`, serializadores `stat`/`utsname`/`timespec`,
constantes de errno/flags por personalidad. `devices.rs` queda como
despacho nativo 1–5 y delega el 6; o al revés: un despachador único en
`interp`. Lo importante: **una sola** ruta de validación de punteros
(`copy_from_guest`/`copy_to_guest` con chequeo de rango + cap) reutilizada
por todas.

### 5.3 VFS y tabla de fds

Trait mínimo `Vfs` (abrir, leer, escribir, stat, cerrar) con backend en
memoria primero; backend de directorio host después, siempre tras `DirCap`.
Tabla de fds con generación interna reutilizando el patrón de `caps.rs`.

### 5.4 UART: EOF, stderr y bloqueo

`Uart` gana `input_closed: bool`, salida separada `output`/`error_output`
(o un enum de destino al drenar) y la noción de "read bloquearía" para
`Outcome::Blocked`. `main.rs` debe conectar stdin/stdout/stderr reales a
esas colas y reanudar tras `Blocked` (hoy lee líneas y las encola por
adelantado; con `read` de verdad conviene alimentar bajo demanda).

### 5.5 Motores rápidos y verifier

- `threaded::run_fast`: ante `ecall 6` (y 1/2/4/5, como hoy) salir con un
  resultado distinguible "necesita intérprete" en vez de fault genérico,
  para que el integrador reanude en `interp` sin perder estado; o
  documentar que programas Linux corren solo en `interp`. Los JIT ya
  rechazan todo `Ecall`: sin cambio, pero el mensaje/documentación debe
  decir que un programa con syscalls no compila a JIT (bailout futuro).
- `verifier.rs`: restringir `Ecall imm` a `{1,2,3,4,5,6}` para cazar en
  verificación lo que hoy es fault en runtime (cambio de comportamiento:
  programas con ecall desconocido pasarían de fault a no verificar;
  es más estricto y más honesto, pero hay que decidirlo a conciencia).
- `assembler.rs`: pseudo `syscall <nombre>` según personalidad elegida por
  directiva (`.personality x86_64|aarch64`), expandiendo a `li r10, nr` +
  `ecall 6`. Sin esto, escribir guest Linux a mano es propenso a error de
  tabla.

### 5.6 Tests

Por syscall: camino feliz, fd malo, puntero malo (inicio/fin/cruce),
`count=0`, y equivalencia de números entre personalidades (mismo programa
guest, dos tablas). Específicos: `read` EOF vs `EAGAIN` vs `Blocked`;
`write` parcial; `brk` crecer/encoger/re-crecer cero-rellenado y techo;
`mmap` anon + `munmap` + reuso de hueco; `openat` escape con `..` y ruta
absoluta sin cap raíz (debe fallar); `close` + reuso de fd + handle viejo
muerto; `fstat`/`uname` layouts exactos por personalidad (comparar bytes);
`clock_gettime` monótono no decreciente con reloj falso. Y regresión: los
ecalls 1–5 y la shell/OS guest intactos.

## 6. Fases y lo que una libc pedirá después

1. **Fase A (consola + proceso)**: gateway `ecall 6`, personalidad,
   `-errno`, `write/read/exit(+exit_group)/getpid/uname/clock_gettime`
   sobre UART con EOF/stderr/`Blocked`. Ya permite un "hello world" estilo
   Linux y programas interactivos.
2. **Fase B (memoria)**: layout §3.4, `brk`, `mmap` anónimo + `munmap`/
   `mprotect`, caps de rango consultadas en copias de syscall.
   Habilita un malloc real.
3. **Fase C (ficheros)**: tabla de fds completa, VFS en memoria,
   `openat/close/fstat` (+ `lseek`, `read`/`write` sobre fichero).
   Backend de directorio host tras `DirCap` cuando se quiera persistencia.
4. **Fuera de la lista pero bloqueantes para musl real** (documentar como
   `-ENOSYS` hasta entonces): `ioctl` (TCGETS para isatty), `lseek`,
   `gettid/set_tid_address`, `rt_sigaction/rt_sigprocmask`,
   `arch_prctl` (x86_64, TLS) / lectura de `TPIDR_EL0` (aarch64),
   `prlimit64`, `getrandom`, `futex` (hilos), `clone/fork/execve`
   (multiproceso: hoy un `Vm` = un proceso, sin scheduler ni interrupciones;
   `timer.rs` ni siquiera genera interrupciones). Sin TLS ni señales, el
   objetivo realista inicial es una libc mínima propia o musl en modo
   estático monohilo con shims, no binarios Linux sin modificar.

## 7. Archivos inspeccionados

- `src/isa.rs` — encoding, `Ecall=0x30`, `imm9`, convenio 1–5.
- `src/devices.rs` — despacho ecall, firma con `mem: &[u8]`, semántica exacta.
- `src/interp.rs` — `Vm`, `Outcome`, delegación, timer por instrucción,
  programa en offset 0, loads/stores sin caps.
- `src/uart.rs`, `src/timer.rs` — colas FIFO/salida única; ticks ≠ reloj.
- `src/memory.rs` — memoria plana fija, accesos comprobados.
- `src/caps.rs` — tabla de capabilities de rango anti-ABA (no integrada).
- `src/snapshot.rs` — único uso de caps en producción (tabla vacía, tokens).
- `src/verifier.rs` — `Ecall` acepta cualquier `imm`.
- `src/threaded.rs`, `src/jit_x86.rs`, `src/jit_aarch64.rs` — ecall solo-exit
  en threaded, rechazado en JIT.
- `src/assembler.rs`, `src/lang.rs`, `src/guest.rs`, `src/loader.rs`,
  `src/main.rs`, `guest/shell.aegis`, `guest/os.aegis` — superficie guest
  actual y tamaños de memoria en uso.
- `docs/architecture.md` §6–§7 — confirma: sin ficheros/sockets, caps como
  mecanismo aún no auditado como frontera.

Único archivo escrito por este rol: este documento.
