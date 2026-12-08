// Assembly tuneado: syscall write(2) cruda, sin pasar por libc ni por
// el formateo de std. Ruta caliente: prompt de la shell / log del init.
// x86-64: syscall (rax=1). AArch64: svc #0 (x8=64). Otros: fallback std.
// Medido contra std::io::Write en docs/assembly.md; se conserva solo
// porque no cuesta tamaño apreciable y evita locks/formato en el prompt.

/// Escribe todos los bytes en `fd`. Devuelve bytes escritos o -errno.
#[inline]
pub fn asm_write_all(fd: i32, mut buf: &[u8]) -> isize {
    let mut total: isize = 0;
    while !buf.is_empty() {
        let n = asm_write(fd, buf);
        if n <= 0 {
            return if total > 0 { total } else { n };
        }
        total += n;
        buf = &buf[n as usize..];
    }
    total
}

#[cfg(target_arch = "x86_64")]
#[inline]
fn asm_write(fd: i32, buf: &[u8]) -> isize {
    let ret: isize;
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") 1isize => ret,
            in("rdi") fd as isize,
            in("rsi") buf.as_ptr(),
            in("rdx") buf.len(),
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack)
        );
    }
    ret
}

#[cfg(target_arch = "aarch64")]
#[inline]
fn asm_write(fd: i32, buf: &[u8]) -> isize {
    let ret: isize;
    unsafe {
        core::arch::asm!(
            "svc #0",
            inlateout("x0") fd as isize => ret,
            in("x1") buf.as_ptr(),
            in("x2") buf.len(),
            in("x8") 64isize,
            options(nostack)
        );
    }
    ret
}

#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
#[inline]
fn asm_write(fd: i32, buf: &[u8]) -> isize {
    use std::io::Write;
    use std::os::unix::io::FromRawFd;
    let mut f = unsafe { std::fs::File::from_raw_fd(fd) };
    let r = f.write(buf).map(|n| n as isize).unwrap_or(-1);
    std::mem::forget(f);
    r
}
