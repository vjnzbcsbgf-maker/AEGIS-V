//! Assembly AArch64 tuneado para Cortex-A53 (Arduino Uno Q), meta de
//! arranque de MicroVM < 500 ns.
//!
//! API espejo de `asm_x86`: [`raw_write`] y [`cycles`]. El resto son
//! ayudantes mínimos (frecuencia del contador, barreras) para medir y
//! para publicar código JIT sin pagar barreras en el camino caliente.
//!
//! # Presupuesto < 500 ns: qué cabe y qué no
//!
//! - [`cycles`] es un único `mrs cntvct_el0`, sin barreras: es lo único
//!   de este módulo que puede ir dentro del camino de arranque/medición.
//! - [`raw_write`] es un `svc #0`: trap al kernel. Una syscall cuesta
//!   típicamente del orden de microsegundos en un A53, así que **no cabe
//!   en el presupuesto de 500 ns**. Úsala solo fuera del hot path, y
//!   siempre agrupando: un solo `write` con todo el buffer, nunca un
//!   `write` por byte (el `putc` del guest debe acumular en el UART
//!   emulado y volcar en bloque).
//! - [`isb`] / [`dsb_ish`] vacían/ordenan el pipeline in-order del A53:
//!   solo en fronteras de medición precisa ([`cycles_fenced`]) o al
//!   publicar código JIT (tras `dc cvau` / `ic ivau`, responsabilidad de
//!   `jit_aarch64`), nunca por instrucción guest.
//!
//! # Resolución del contador (importante para la meta)
//!
//! `cntvct_el0` avanza a la frecuencia de `cntfrq_el0`, que hay que leer
//! ([`cycles_freq_hz`]), nunca asumir. En muchos SoC es 19.2 MHz, es
//! decir ~52 ns por tick: un arranque de 500 ns son solo ~10 ticks, así
//! que una sola medición tiene cuantización gruesa. Para verificar la
//! meta, mide N arranques seguidos entre dos lecturas y divide.
//!
//! # Plataformas
//!
//! - `aarch64` + Linux: `svc` crudo y `mrs` reales (camino Uno Q).
//! - `aarch64` sin Linux: `mrs` reales, `write` vía fallback `std`.
//! - Otras arquitecturas (host x86_64 de desarrollo): fallback `std`
//!   completo; [`cycles`] devuelve nanosegundos monotónicos, de modo que
//!   [`cycles_freq_hz`] devuelve 1_000_000_000 y el código que convierte
//!   con [`elapsed_ns`] funciona igual en todas partes.

use std::sync::atomic::{compiler_fence, Ordering};

/// Número de syscall `write` en Linux AArch64 (`__NR_write`).
pub const SYS_WRITE: u64 = 64;

/// `errno` devuelto (negado) cuando una escritura es interrumpida por
/// una señal; [`raw_write_all`] reintenta en ese caso.
pub const EINTR: isize = 4;

// ---------------------------------------------------------------------
// raw_write
// ---------------------------------------------------------------------

/// `write(2)` crudo: un solo `svc #0`, sin libc, sin buffering.
///
/// Devuelve los bytes escritos (puede ser menos que `buf.len()`) o un
/// `errno` negado (`-EBADF`, `-EINTR`, ...), igual que el retorno del
/// kernel en `x0`. Nunca reintenta ni completa escrituras parciales;
/// para eso está [`raw_write_all`].
///
/// Atajo de arranque: un buffer vacío devuelve `0` sin entrar al kernel
/// (desviación menor: Linux podría devolver `-EBADF` para un `fd`
/// inválido con longitud 0; aquí prima no pagar el trap).
#[inline]
pub fn raw_write(fd: i32, buf: &[u8]) -> isize {
    if buf.is_empty() {
        return 0;
    }
    raw_write_inner(fd, buf)
}

/// Escribe todo `buf` repitiendo [`raw_write`] ante escrituras parciales
/// y `-EINTR`. Devuelve `buf.len()` como `isize` o el primer `errno`
/// negado. Fuera del hot path: cada iteración es un trap al kernel.
pub fn raw_write_all(fd: i32, mut buf: &[u8]) -> isize {
    let total = buf.len();
    while !buf.is_empty() {
        match raw_write(fd, buf) {
            n if n > 0 => buf = &buf[n as usize..],
            n if n == -EINTR => continue,
            // n == 0 con buf no vacío no debería ocurrir en write(2);
            // tratarlo como error de E/S para no girar en vacío.
            0 => return -5, // -EIO
            n => return n,
        }
    }
    total as isize
}

/// Camino real Uno Q: ABI de syscall Linux AArch64 —
/// `x8` = número, `x0..x2` = argumentos, `svc #0`, retorno en `x0`
/// (negativo = `-errno`). El kernel preserva el resto de registros;
/// no se declara `preserves_flags` porque el trap puede tocar NZCV, ni
/// `pure`/`readonly` porque la escritura es un efecto observable y el
/// compilador no debe reordenarla ni eliminarla.
#[cfg(all(target_arch = "aarch64", target_os = "linux"))]
#[inline]
fn raw_write_inner(fd: i32, buf: &[u8]) -> isize {
    let ret: i64;
    // SAFETY: `buf` es un slice válido durante la llamada; el kernel
    // solo lee `buf.len()` bytes desde su puntero. `fd` se extiende con
    // signo a 64 bits como espera la ABI.
    unsafe {
        core::arch::asm!(
            "svc #0",
            inlateout("x0") fd as i64 => ret,
            in("x1") buf.as_ptr(),
            in("x2") buf.len(),
            in("x8") SYS_WRITE,
            options(nostack),
        );
    }
    ret as isize
}

/// Fallback Unix (host x86_64, aarch64 sin Linux): mismo contrato de
/// retorno (bytes o `-errno`) usando `std`, sin cerrar el `fd` ajeno.
#[cfg(all(not(all(target_arch = "aarch64", target_os = "linux")), unix))]
#[inline]
fn raw_write_inner(fd: i32, buf: &[u8]) -> isize {
    use std::io::Write;
    use std::os::unix::io::FromRawFd;
    if fd < 0 {
        return -9; // -EBADF; además, from_raw_fd(-1) panica en std
    }
    // SAFETY: el `File` envuelve un `fd` prestado solo para esta
    // llamada; `ManuallyDrop` impide que su `Drop` lo cierre.
    let mut file = std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(fd) });
    match file.write(buf) {
        Ok(n) => n as isize,
        Err(e) => -(e.raw_os_error().unwrap_or(5) as isize), // -EIO si no hay errno
    }
}

/// Fallback no-Unix: solo stdout/stderr son direccionables sin libc.
#[cfg(all(not(all(target_arch = "aarch64", target_os = "linux")), not(unix)))]
#[inline]
fn raw_write_inner(fd: i32, buf: &[u8]) -> isize {
    use std::io::Write;
    let result = match fd {
        1 => std::io::stdout().write(buf),
        2 => std::io::stderr().write(buf),
        _ => return -9, // -EBADF
    };
    match result {
        Ok(n) => n as isize,
        Err(e) => -(e.raw_os_error().unwrap_or(5) as isize),
    }
}

// ---------------------------------------------------------------------
// cycles
// ---------------------------------------------------------------------

/// Lectura cruda del contador virtual `cntvct_el0` (accesible desde EL0
/// en Linux), sin barreras: la opción barata para el hot path.
///
/// Sin `isb`, la lectura puede adelantarse/atrasarse unas pocas
/// instrucciones respecto al código que la rodea (el A53 es in-order,
/// pero el `mrs` no ordena el pipeline). Para fronteras de medición
/// donde eso importa, usa [`cycles_fenced`]; para medir arranques de
/// < 500 ns la cuantización del contador (~52 ns/tick a 19.2 MHz)
/// domina sobre ese desplazamiento, así que el `mrs` pelado basta.
///
/// No se declara `pure` a propósito: dos llamadas seguidas deben leer el
/// contador dos veces, nunca reutilizar el primer valor.
///
/// En el fallback devuelve nanosegundos monotónicos desde un origen
/// arbitrario (primera llamada), con la misma semántica de diferencias.
#[inline]
pub fn cycles() -> u64 {
    cycles_inner()
}

/// Como [`cycles`], pero con un `isb` previo que garantiza que las
/// instrucciones anteriores han completado antes de leer el contador:
/// la frontera correcta para abrir/cerrar una medición precisa.
/// Cuesta el vaciado del pipeline; nunca en bucle ni por instrucción.
#[inline]
pub fn cycles_fenced() -> u64 {
    isb();
    cycles()
}

#[cfg(target_arch = "aarch64")]
#[inline]
fn cycles_inner() -> u64 {
    let v: u64;
    // SAFETY: leer `cntvct_el0` desde EL0 no tiene efectos; Linux lo
    // habilita para userspace (CNTKCTL_EL1.EL0VCTEN).
    unsafe {
        core::arch::asm!(
            "mrs {}, cntvct_el0",
            out(reg) v,
            options(nomem, nostack, preserves_flags),
        );
    }
    v
}

#[cfg(not(target_arch = "aarch64"))]
#[inline]
fn cycles_inner() -> u64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    ORIGIN.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

/// Frecuencia de [`cycles`] en Hz: `cntfrq_el0` en AArch64 (leerla,
/// nunca asumirla: varía por SoC), 1 GHz en el fallback porque allí
/// `cycles()` ya devuelve nanosegundos.
#[inline]
pub fn cycles_freq_hz() -> u64 {
    cycles_freq_inner()
}

#[cfg(target_arch = "aarch64")]
#[inline]
fn cycles_freq_inner() -> u64 {
    let v: u64;
    // SAFETY: `cntfrq_el0` es de solo lectura y constante en ejecución,
    // de ahí `pure` (el compilador puede reutilizar la lectura).
    unsafe {
        core::arch::asm!(
            "mrs {}, cntfrq_el0",
            out(reg) v,
            options(nomem, nostack, preserves_flags, pure),
        );
    }
    v
}

#[cfg(not(target_arch = "aarch64"))]
#[inline]
fn cycles_freq_inner() -> u64 {
    1_000_000_000
}

/// Convierte una diferencia de ticks a nanosegundos con la frecuencia
/// dada, saturando en `u64::MAX` en vez de desbordar. Frecuencia 0
/// (firmware que no programa `cntfrq_el0`) devuelve 0 antes que dividir
/// por cero.
#[inline]
fn ticks_to_ns(ticks: u64, freq_hz: u64) -> u64 {
    if freq_hz == 0 {
        return 0;
    }
    let ns = ticks as u128 * 1_000_000_000u128 / freq_hz as u128;
    ns.min(u64::MAX as u128) as u64
}

/// Nanosegundos entre dos lecturas de [`cycles`]. La resta con
/// `wrapping_sub` es correcta incluso si el contador dio la vuelta
/// (a 19.2 MHz, un `u64` tarda milenios en envolver).
#[inline]
pub fn elapsed_ns(start: u64, end: u64) -> u64 {
    ticks_to_ns(end.wrapping_sub(start), cycles_freq_hz())
}

// ---------------------------------------------------------------------
// Barreras mínimas
// ---------------------------------------------------------------------

/// `isb` (instruction synchronization barrier): descarta el pipeline y
/// hace visibles instrucciones/contexto recién escritos. Solo para
/// fronteras de medición ([`cycles_fenced`]) y tras invalidar icache al
/// publicar código JIT. En el fallback es solo una barrera del
/// compilador (suficiente para tests en host; `asm_x86` cubre x86).
#[inline]
pub fn isb() {
    compiler_fence(Ordering::SeqCst);
    #[cfg(target_arch = "aarch64")]
    // SAFETY: `isb` no accede a memoria ni a la pila.
    unsafe {
        core::arch::asm!("isb", options(nomem, nostack, preserves_flags));
    }
    compiler_fence(Ordering::SeqCst);
}

/// `dsb ish` (data synchronization barrier, dominio inner-shareable):
/// espera a que los accesos a memoria previos completen y sean visibles
/// para los demás núcleos del SoC. `ish` es el mínimo suficiente dentro
/// de un mismo SoC (p. ej. publicar código JIT a otro núcleo A53);
/// `dsb sy` pagaría alcance de sistema sin necesidad. En el fallback
/// es solo una barrera del compilador.
#[inline]
pub fn dsb_ish() {
    compiler_fence(Ordering::SeqCst);
    #[cfg(target_arch = "aarch64")]
    // SAFETY: `dsb ish` no accede a la pila; ordena memoria por diseño,
    // de ahí que no lleve `nomem`.
    unsafe {
        core::arch::asm!("dsb ish", options(nostack, preserves_flags));
    }
    compiler_fence(Ordering::SeqCst);
}

/// Pausa de bucle de espera activa, espejo del `spin_pause` de
/// `asm_x86`: `yield` en AArch64 (hint para el núcleo SMT/hypervisor;
/// en el A53 sin SMT es prácticamente un `nop` barato), `spin_loop`
/// en el fallback.
#[inline]
pub fn spin_pause() {
    #[cfg(target_arch = "aarch64")]
    // SAFETY: `yield` es un hint sin efectos arquitectónicos.
    unsafe {
        core::arch::asm!("yield", options(nomem, nostack, preserves_flags));
    }
    #[cfg(not(target_arch = "aarch64"))]
    std::hint::spin_loop();
}

// ---------------------------------------------------------------------
// Tests (en el host ejercitan el fallback; en el Uno Q, el camino real)
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_write_never_traps() {
        // Buffer vacío: 0 incluso con un fd inválido (atajo documentado).
        assert_eq!(raw_write(1, b""), 0);
        assert_eq!(raw_write(-1, b""), 0);
        assert_eq!(raw_write_all(-1, b""), 0);
    }

    #[test]
    fn bad_fd_returns_negative_errno() {
        let n = raw_write(-1, b"hola");
        assert!(n < 0, "se esperaba -errno, llegó {n}");
        assert_eq!(raw_write_all(-1, b"hola"), n);
    }

    #[cfg(unix)]
    #[test]
    fn write_to_dev_null_writes_all() {
        use std::os::unix::io::AsRawFd;
        let dev_null = std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/null")
            .expect("/dev/null debe existir en Unix");
        assert_eq!(raw_write(dev_null.as_raw_fd(), b"aegis"), 5);
        assert_eq!(raw_write_all(dev_null.as_raw_fd(), b"aegis-qemu"), 10);
        // El fd sigue abierto tras el fallback: no lo cerramos nosotros.
        assert_eq!(raw_write(dev_null.as_raw_fd(), b"!"), 1);
    }

    #[test]
    fn cycles_are_monotonic() {
        let a = cycles();
        let b = cycles();
        let c = cycles_fenced();
        assert!(b >= a, "cycles retrocedió: {a} -> {b}");
        assert!(c >= b, "cycles_fenced retrocedió: {b} -> {c}");
    }

    #[test]
    fn cycles_advance_with_time() {
        let a = cycles();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let ns = elapsed_ns(a, cycles());
        // 2 ms dormidos: al menos ~1 ms medido (holgura por cuantización
        // del contador y planificación), sin cota superior estricta.
        assert!(ns >= 1_000_000, "elapsed_ns demasiado bajo: {ns}");
    }

    #[test]
    fn freq_is_positive() {
        assert!(cycles_freq_hz() > 0);
        #[cfg(not(target_arch = "aarch64"))]
        assert_eq!(cycles_freq_hz(), 1_000_000_000);
    }

    #[test]
    fn ticks_to_ns_math() {
        // 19.2 MHz: un segundo exacto de ticks = 1e9 ns; 1 tick ≈ 52 ns.
        assert_eq!(ticks_to_ns(19_200_000, 19_200_000), 1_000_000_000);
        assert_eq!(ticks_to_ns(1, 19_200_000), 52);
        assert_eq!(ticks_to_ns(0, 19_200_000), 0);
        assert_eq!(ticks_to_ns(123, 1_000_000_000), 123);
        // Frecuencia 0 (firmware sin programar) y saturación sin overflow.
        assert_eq!(ticks_to_ns(1_000, 0), 0);
        assert_eq!(ticks_to_ns(u64::MAX, 1), u64::MAX);
    }

    #[test]
    fn elapsed_ns_handles_wraparound() {
        // En el fallback freq = 1 GHz, así que ticks == ns.
        #[cfg(not(target_arch = "aarch64"))]
        assert_eq!(elapsed_ns(u64::MAX - 4, 5), 10);
        assert_eq!(elapsed_ns(42, 42), 0);
    }

    #[test]
    fn barriers_do_not_crash() {
        isb();
        dsb_ish();
        isb();
        spin_pause();
    }
}
