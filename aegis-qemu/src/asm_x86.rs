//! Primitivas de bajo nivel tuneadas para x86-64 (sin crates).
//!
//! - [`raw_write`]: `write(2)` crudo. En Linux x86-64 es la instrucción
//!   `syscall` directa (nº 1), sin pasar por libc ni por el lock/formato de
//!   `std::io`. Pensado para el camino caliente de salida del guest
//!   (Ecall `putc`/`puts` -> fd 1): un byte o un buffer por llamada, sin
//!   asignaciones ni cerrojos.
//! - [`cycles`]: contador de ciclos del TSC (`lfence; rdtsc`) para medir
//!   benchmarks del intérprete/JIT con resolución de ~1 ciclo, mucho más
//!   barato que `Instant::now()` (que es una llamada vDSO/clock_gettime).
//! - [`spin_pause`]: instrucción `pause` para bucles de espera activa
//!   (reduce consumo y contención de memoria en SMT; en otras
//!   arquitecturas equivale a `std::hint::spin_loop()`).
//!
//! En cualquier otra arquitectura/SO hay un *fallback* seguro con la misma
//! API: `write(2)` de libc vía FFI en Unix, nanosegundos monotónicos de
//! `Instant` para [`cycles`], y `spin_loop` para [`spin_pause`]. El código
//! llamante no necesita ningún `cfg`.
//!
//! # Ganancia esperada / medida
//!
//! Medido de forma aislada (harness en `/tmp`, `rustc -O`, mediana de 7
//! tandas, AMD EPYC 9D25 en VM compartida y con carga: cifras ruidosas,
//! tómalas como orden de magnitud, no como benchmark fino):
//!
//! - `raw_write(fd, 1 byte)` a `/dev/null`: ~0,65-1,15 µs/llamada;
//!   `File::write_all` de 1 byte: ~0,96-1,05 µs. Ambos pagan el mismo
//!   `syscall`, que domina: la ganancia de `raw_write` no es el kernel,
//!   es evitar lock, formato y manejo de errores de `std::io` en el
//!   camino caliente, y poder escribir un buffer entero (`puts`) en una
//!   sola llamada.
//! - Ojo: `stdout().lock()` + `write_all`/`print!` de 1 byte midieron
//!   ~60/141 ns, pero porque el `LineWriter` de std *bufferiza* y no
//!   hace syscall por byte. Para `putc` en bucle, bufferizar en la UART
//!   y volcar con un solo `raw_write` gana a cualquier variante por byte.
//! - [`cycles`]: ~82-161 ns/llamada frente a ~118-181 ns de
//!   `Instant::now()` en esta VM (el `rdtsc` virtualizado sale caro; en
//!   metal desnudo la ventaja suele ser mayor). Aun así es la opción más
//!   barata y con resolución de ciclo para medir el intérprete/JIT.
//! - [`spin_pause`]: ~120-223 ns/llamada aquí (inflado por la VM/carga);
//!   su valor es energético/de contención, no de latencia.

/// Escribe `buf` en el descriptor `fd` con una única llamada `write(2)`.
///
/// Devuelve el nº de bytes escritos (`>= 0`, puede ser menor que
/// `buf.len()`: escritura parcial, p. ej. en pipes) o un errno negativo
/// (`-EBADF`, `-EINTR`, `-EAGAIN`, ...) al estilo Linux. No reintenta ni
/// completa escrituras parciales: eso es decisión del llamante (para la
/// UART del guest, fd 1 bloqueante, una llamada basta casi siempre).
///
/// Es una función segura: un `fd` inválido simplemente devuelve error.
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
pub fn raw_write(fd: i32, buf: &[u8]) -> isize {
    let ret: isize;
    // SAFETY: syscall write(1) de Linux x86-64: rax=nº, rdi=fd,
    // rsi=ptr, rdx=len; devuelve bytes o -errno en rax y destruye rcx
    // (dirección de retorno) y r11 (RFLAGS). `buf` es un slice válido
    // durante toda la llamada; el kernel solo lee `len` bytes de él.
    // Sin `preserves_flags`: no asumimos nada sobre RFLAGS tras `syscall`.
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") 1isize => ret,
            in("rdi") fd as isize,
            in("rsi") buf.as_ptr(),
            in("rdx") buf.len(),
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    ret
}

/// Fallback de [`raw_write`] fuera de Linux x86-64: `write(2)` de libc en
/// Unix (mismo contrato de retorno, pero el error llega vía `errno`, que
/// traducimos a `-errno`); `-1` en plataformas sin descriptores Unix.
#[cfg(not(all(target_arch = "x86_64", target_os = "linux")))]
pub fn raw_write(fd: i32, buf: &[u8]) -> isize {
    #[cfg(unix)]
    {
        #[link(name = "c")]
        extern "C" {
            #[link_name = "write"]
            fn c_write(fd: i32, buf: *const core::ffi::c_void, len: usize) -> isize;
        }
        // SAFETY: `buf` es un slice válido de `buf.len()` bytes y libc
        // solo lo lee; un `fd` inválido devuelve -1/EBADF, sin UB.
        let ret = unsafe { c_write(fd, buf.as_ptr().cast(), buf.len()) };
        if ret < 0 {
            -std::io::Error::last_os_error().raw_os_error().unwrap_or(1) as isize
        } else {
            ret
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (fd, buf);
        -1
    }
}

/// Contador de ciclos monotónico para medir intervalos cortos.
///
/// En x86-64: `lfence; rdtsc`. El `lfence` serializa las instrucciones
/// anteriores, de modo que el trabajo medido ha terminado de verdad antes
/// de leer el TSC (sin él, la ejecución fuera de orden puede colar la
/// lectura dentro del intervalo). El TSC es invariante en CPUs modernas,
/// pero su frecuencia no es necesariamente la del núcleo: úsalo para
/// *deltas* y comparaciones relativas, no como reloj de pared.
///
/// En otras arquitecturas devuelve nanosegundos monotónicos desde un
/// origen arbitrario (primer uso). En ambos casos solo los deltas entre
/// dos llamadas tienen sentido, y las unidades no son comparables entre
/// arquitecturas.
#[cfg(target_arch = "x86_64")]
pub fn cycles() -> u64 {
    let lo: u32;
    let hi: u32;
    // SAFETY: `lfence` y `rdtsc` no tocan memoria ni la pila ni RFLAGS;
    // rdtsc deja el contador en edx:eax. Sin `nomem` a propósito: el
    // lfence debe actuar también como barrera para el compilador.
    unsafe {
        core::arch::asm!(
            "lfence",
            "rdtsc",
            out("eax") lo,
            out("edx") hi,
            options(nostack, preserves_flags),
        );
    }
    ((hi as u64) << 32) | lo as u64
}

/// Fallback de [`cycles`]: nanosegundos monotónicos (`Instant`).
#[cfg(not(target_arch = "x86_64"))]
pub fn cycles() -> u64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    ORIGIN.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

/// Pausa de bucle de espera activa (`pause` en x86-64).
///
/// Úsala dentro de spin-loops (p. ej. esperando a un flag): baja el
/// consumo, evita penalizaciones de salida de bucle por violación de
/// orden de memoria y deja recursos al hilo SMT hermano.
#[cfg(target_arch = "x86_64")]
pub fn spin_pause() {
    // SAFETY: `pause` es un hint sin efectos arquitectónicos.
    unsafe {
        core::arch::asm!("pause", options(nomem, nostack, preserves_flags));
    }
}

/// Fallback de [`spin_pause`]: el hint estándar de la plataforma
/// (`yield` en aarch64, etc.).
#[cfg(not(target_arch = "x86_64"))]
pub fn spin_pause() {
    std::hint::spin_loop();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cycles_monotonic_and_advances() {
        let a = cycles();
        let b = cycles();
        assert!(b >= a, "cycles no monotónico: {a} -> {b}");
        // Trabajo real: el contador tiene que avanzar de forma visible.
        let mut acc = 0u64;
        for i in 0..200_000u64 {
            acc = acc.wrapping_add(i ^ acc.rotate_left(7));
        }
        std::hint::black_box(acc);
        let c = cycles();
        assert!(c > b, "cycles no avanzó tras trabajo: {b} -> {c}");
    }

    #[test]
    fn spin_pause_is_callable() {
        for _ in 0..1_000 {
            spin_pause();
        }
    }

    #[test]
    fn raw_write_invalid_fd_errors() {
        // -1 nunca es un fd válido: debe devolver un errno negativo,
        // no crashear (en Linux x86-64 exactamente -EBADF = -9).
        let ret = raw_write(-1, b"hola");
        assert!(ret < 0, "fd inválido devolvió {ret}");
        #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
        assert_eq!(ret, -9);
    }

    #[cfg(unix)]
    #[test]
    fn raw_write_to_file_roundtrip() {
        use std::io::Read;
        use std::os::unix::io::AsRawFd;

        let path = std::env::temp_dir().join(format!("aegis-asm-x86-test-{}", std::process::id()));
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .expect("crear temporal");

        // Escritura vacía en fd válido: 0 bytes, sin error.
        assert_eq!(raw_write(file.as_raw_fd(), b""), 0);

        // Escritura normal + una grande (64 KiB) en una sola llamada.
        let msg = b"AEGIS-QEMU raw_write\n";
        assert_eq!(raw_write(file.as_raw_fd(), msg), msg.len() as isize);
        let big = vec![0xA5u8; 64 * 1024];
        assert_eq!(raw_write(file.as_raw_fd(), &big), big.len() as isize);
        drop(file);

        let mut back = Vec::new();
        std::fs::File::open(&path)
            .expect("reabrir temporal")
            .read_to_end(&mut back)
            .expect("leer temporal");
        let _ = std::fs::remove_file(&path);
        assert_eq!(&back[..msg.len()], msg);
        assert_eq!(back.len(), msg.len() + big.len());
        assert!(back[msg.len()..].iter().all(|&b| b == 0xA5));
    }
}
