# 20 — Verificación final / toolchain musl (init/shell/utils en Rust estático)

Fecha: 2026-12-07 (verificado en esta máquina, Ubuntu 24.04.5 LTS x86_64).
Alcance: solo toolchain y plan de verificación. Sin apt, sin push, sin tocar AEGIS-V.

## Veredicto

**musl funciona ya, sin apt y sin musl-gcc.** Se añadió el target con rustup,
se compiló un hello-world Rust en `/tmp` y el binario resultante es
`static-pie linked`, sin segmento INTERP, ejecutable aislado (`env -i`, solo en
un directorio) con exit 0. Tamaño con perfil de tamaño: **381.624 bytes**
(373 KiB) stripped.

## Toolchain presente

| Pieza | Estado |
|---|---|
| rustc | 1.100.1 (20ddd0171, 2026-11-25), host `x86_64-unknown-linux-gnu`, LLVM 23.1.5 |
| cargo | 1.100.1 |
| rustup | 1.29.3, toolchain `stable-x86_64-unknown-linux-gnu` (default) |
| gcc / GNU ld | 13.3.0 / 2.42 (presentes, se usan como linker driver) |
| musl-gcc / musl-clang / clang | **ausentes** (y no hicieron falta, ver abajo) |
| qemu-system-x86_64 / /dev/kvm | **ausentes** en esta máquina (ver plan QEMU) |

⚠️ Gotcha: `~/.cargo/bin` **no está en el PATH** por defecto en esta VM
(`rustc: command not found`). Todo script de build debe empezar con:

```bash
export PATH="$HOME/.cargo/bin:$PATH"
```

## Target musl: cómo se añadió

Inicialmente solo estaba instalado `x86_64-unknown-linux-gnu`. Añadir musl
no requiere apt ni root, solo descarga el componente `rust-std` (~40 s aquí):

```bash
export PATH="$HOME/.cargo/bin:$PATH"
rustup target add x86_64-unknown-linux-musl   # ✅ hecho y verificado
rustup target list --installed
# x86_64-unknown-linux-gnu
# x86_64-unknown-linux-musl
```

El target ya quedó instalado en `~/.rustup`, así que los builds siguientes
no necesitan repetirlo (pero el comando es idempotente y conviene dejarlo en
el script de bootstrap para máquinas nuevas).

## ¿Hace falta musl-gcc?

**No para Rust puro.** El target `x86_64-unknown-linux-musl` de rustup es
*self-contained*: trae su propia libc musl y CRT en
`~/.rustup/toolchains/stable-.../lib/rustlib/x86_64-unknown-linux-musl/lib/self-contained/`
(`libc.a`, `crt1.o`, `Scrt1.o`, `rcrt1.o`, `libunwind.a`, …) y enlaza con el
`gcc`/`ld` del sistema. Por defecto `crt-static` está activado en este
target, así que el resultado es estático sin flags extra.

**Sí haría falta** (musl-gcc o un cross-compiler equivalente, vía apt
`musl-tools` o similar) si aparece alguna de estas:

- Crates con código C compilado por el crate `cc` (p. ej. `ring`, `openssl-sys`,
  `zstd-sys`, bindings con `build.rs` que compila C). En ese caso hay que
  apuntar `CC_x86_64_unknown_linux_musl=musl-gcc`.
- Enlazar contra librerías C externas `.a` compiladas contra glibc (no valen:
  ABI distinta; hay que recompilarlas contra musl).

Regla para AEGIS-OS: mantener init/shell/utils en **Rust puro + crates sin C**
(preferir implementaciones Rust: `rustls` en vez de OpenSSL, etc.) y musl-gcc
nunca será necesario. Si un crate con C se vuelve imprescindible, es una
decisión explícita que requiere instalar `musl-tools` (apt) — no asumirlo.

## Prueba realizada (hello-world en /tmp)

Programa mínimo con args + `std::fs::metadata("/proc/self/exe")` (toca std,
argv y filesystem, como harán init/shell). Perfil de tamaño en `Cargo.toml`:

```toml
[profile.release]
opt-level = "z"
lto = true
codegen-units = 1
panic = "abort"
strip = true
```

```bash
cargo build --release --target x86_64-unknown-linux-musl
```

Resultados medidos:

| Variante | Tamaño | file |
|---|---|---|
| musl, perfil tamaño (opt-z+LTO+strip+panic=abort) | **381.624 B** | ELF 64-bit LSB pie, **static-pie linked, stripped** |
| musl, release por defecto | 555.544 B | static-pie, not stripped |
| musl, release por defecto + `strip` | 443.144 B | static-pie, stripped |
| gnu, release por defecto (referencia) | 450.192 B | dynamically linked, interp `/lib64/ld-linux-x86-64.so.2` |

Verificaciones sobre el binario musl optimizado:

- `ldd` → `statically linked`
- `readelf -l | grep -i interp` → sin segmento INTERP (no necesita loader:
  puede ser `/init` en un initramfs sin ninguna librería)
- Ejecución normal: imprime args, exit 0.
- Ejecución aislada: copiado solo a `/tmp/isolated/init`, `env -i ./init solo`
  → funciona, exit 0. Es la condición real de un initramfs mínimo.

Notas de tamaño para presupuesto: ~380 KB es el suelo práctico de un binario
Rust+std estático con este perfil. Cada utilitario separado cuesta eso como
mínimo; si hay muchos utils, valorar un único binario multicall (estilo
busybox: dispatch por `argv[0]`) con symlinks, en vez de N binarios de 380 KB.
`panic = "abort"` ahorra el unwinding pero un panic mata el proceso: en el
PID 1 eso es un kernel panic ("Attempted to kill init"), así que init debe
capturar errores sin panicar nunca (nada de `unwrap` en rutas críticas) o
usar un supervisor mínimo. Alternativa: `panic = "unwind"` solo en init.

## Configuración recomendada para el proyecto

`.cargo/config.toml` en la raíz del workspace Rust de AEGIS-OS:

```toml
[build]
target = "x86_64-unknown-linux-musl"
```

Y el perfil de tamaño de arriba en el `Cargo.toml` del workspace. No usar
`-C target-feature=-crt-static`: produciría un binario dinámico musl que
exige `/lib/ld-musl-x86_64.so.1` en el initramfs, justo lo que se quiere evitar.

Pitfalls musl conocidos a tener en cuenta en shell/utils:

- Resolución DNS: musl no usa NSS ni plugins; lee `/etc/resolv.conf` y
  `/etc/hosts` directamente. Sin esos ficheros en el rootfs no hay DNS.
- `getaddrinfo` de musl es más estricto que el de glibc (p. ej. no acepta
  ciertos nombres cortos sin dominio de búsqueda).
- Locale: musl es prácticamente solo C/POSIX; no esperar locales glibc.
- Tamaños de stack por defecto menores que glibc en hilos; si un util usa
  recursión profunda, fijar stack explícito con `std::thread::Builder`.

## Plan de verificación final independiente (arranque QEMU)

Independiente = quien verifica no reutiliza artefactos ni logs del que
construyó: rebuild limpio, checks sobre los artefactos y arranque desde cero.

**Bloqueo actual:** `qemu-system-x86_64` no está instalado en esta máquina y
no hay `/dev/kvm`. Instalarlo requiere apt (`qemu-system-x86`), fuera del
alcance de esta tarea; el plan asume QEMU disponible (aquí tras aprobación de
apt, o en otra máquina). Sin KVM funcionará con emulación TCG, más lento pero
válido para verificación funcional.

1. **Rebuild limpio**
   - `export PATH="$HOME/.cargo/bin:$PATH"`, `cargo clean`, build release musl
     de init/shell/utils y del initramfs desde el script del proyecto.
   - Registrar hashes: `sha256sum` de kernel, initramfs y cada binario.
2. **Checks estáticos sobre artefactos** (antes de arrancar)
   - Cada binario: `file` = static-pie/static, `ldd` = statically linked,
     sin INTERP (`readelf -l`).
   - Contenido del initramfs: `cpio -t` / `lsinitramfs`; `/init` presente y
     ejecutable (0755), symlinks de utils si es multicall, sin librerías
     `.so` inesperadas.
   - Presupuesto de tamaño: initramfs total dentro del límite fijado.
3. **Arranque QEMU headless con serial**
   ```bash
   timeout 60 qemu-system-x86_64 \
     -kernel <bzImage> -initrd <initramfs.cpio.gz> \
     -append "console=ttyS0 panic=-1" \
     -nographic -serial mon:stdio -m 512M \
     -no-reboot 2>&1 | tee logs/qemu-verify.log
   ```
   (Añadir `-enable-kvm -cpu host` solo donde exista `/dev/kvm`.)
4. **Marcadores esperados en el log serial** (grep, no lectura a ojo)
   - Kernel: sin `Kernel panic`, sin `VFS: Unable to mount root`.
   - Init: banner/marcador propio de AEGIS-OS y prompt de shell alcanzado
     dentro del timeout.
   - Sin errores de loader (`No such file or directory` al ejecutar /init
     suele ser INTERP ausente = binario dinámico colado).
5. **Smoke test del shell** (inyectar comandos por stdin/serial o script
   `init` de test): `echo`, `ls /`, `cat /proc/cmdline`, `ps` o equivalente,
   crear/leer un fichero en tmpfs, ejecutar cada util al menos una vez y
   comprobar exit codes.
6. **Apagado limpio**: comando de poweroff/reboot del shell → QEMU termina
   solo antes del timeout (exit del proceso, no kill por `timeout`).
7. **Tests negativos**
   - Initramfs sin `/init` o con `/init` no ejecutable → debe fallar de forma
     visible (confirma que el test detecta fallos, no que siempre pasa).
   - Binario gnu dinámico como `/init` → debe fallar (confirma el check INTERP).
8. **Repetibilidad**: repetir 1–6 una segunda vez; mismos hashes de binarios
   (build reproducible salvo timestamps del cpio) y mismo resultado.
9. **Informe**: guardar log serial completo, hashes, tamaños y checklist
   marcada en `logs/`; cualquier marcador ausente = verificación fallida,
   no "casi pasa".

## Resumen para el orquestador

- ✅ musl funciona hoy: target añadido sin apt, binario static-pie de
  381.624 B stripped con perfil de tamaño, verificado con file/ldd/readelf
  y ejecución aislada.
- ✅ musl-gcc no necesario mientras todo sea Rust puro sin crates con C.
- ⚠️ `~/.cargo/bin` fuera del PATH: los scripts deben exportarlo.
- ⚠️ QEMU ausente en esta máquina: la verificación de arranque necesita
  instalar `qemu-system-x86` (apt, requiere aprobación) o ejecutarse fuera.
