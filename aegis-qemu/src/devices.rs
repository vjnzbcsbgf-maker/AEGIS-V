//! Dispositivos del guest y despacho de `ecall`.
//!
//! Contrato (SPEC.md): `Devices { pub uart: Uart, pub timer: Timer }`,
//! `new()`, y ecall según el inmediato de la instrucción:
//!   1 = putc   (byte en r11)
//!   2 = getc   (-> r10; `u64::MAX` = -1 si no hay entrada)
//!   3 = exit   (código en r11)
//!   4 = ticks  (-> r10)
//!   5 = puts   (ptr en r11, len en r12, bytes en memoria guest)
//!   otro = fault (`Err`)
//!
//! ## Firma final (ajuste respecto a la SPEC, documentado)
//!
//! La SPEC fijaba `ecall(&mut self, code: i16, regs: &mut [u64; 32])
//! -> Result<bool, String>`, pero `puts` necesita leer la memoria guest,
//! que esa firma no recibe. Firma final:
//!
//! ```ignore
//! pub fn ecall(&mut self, code: i16, regs: &mut [u64; 32], mem: &[u8])
//!     -> Result<bool, String>
//! ```
//!
//! `Ok(true)` = el guest pidió exit; el código de salida queda en
//! `regs[11]` sin tocar, para que el intérprete lo lea de ahí
//! (`Outcome::Exited(regs[11])`). `Ok(false)` = seguir ejecutando.
//! `Err(msg)` = fault; el intérprete lo convierte en `Outcome::Fault(msg)`.
//!
//! El integrador debe pasar la memoria guest, p. ej.
//! `devices.ecall(code, &mut regs, &mem.data)`. Como compatibilidad con la
//! firma original se ofrece [`Devices::ecall_without_mem`], que delega con
//! memoria vacía (ahí `puts` con len > 0 es fault).
//!
//! Notas de semántica:
//! - `ecall` NO avanza el timer: el intérprete llama a
//!   `devices.timer.tick(1)` por instrucción/paso.
//! - Solo `getc` y `ticks` escriben un registro (r10); el resto no toca
//!   `regs`, así que r11/r12 se conservan tras putc/puts/exit.
//! - `putc` emite el byte bajo de r11 (`regs[11] as u8`).
//! - `puts` con len = 0 es un no-op `Ok(false)` aunque el ptr sea inválido.
//!   Con len > 0, ptr/len fuera de la memoria guest (incluido overflow de
//!   ptr+len) es fault y no se emite ningún byte (todo o nada).

use crate::timer::Timer;
use crate::uart::Uart;

/// Dispositivos visibles para el guest vía ecall.
#[derive(Debug, Default)]
pub struct Devices {
    pub uart: Uart,
    pub timer: Timer,
    /// Capa compat Linux (ecall 6): ficheros virtuales abiertos y heap.
    pub linux_fds: Vec<Option<(Vec<u8>, usize)>>,
    pub linux_brk: u64,
}

impl Devices {
    pub fn new() -> Self {
        Self {
            uart: Uart::new(),
            timer: Timer::new(),
            linux_fds: Vec::new(),
            linux_brk: 0,
        }
    }

    /// Despacha un ecall. Ver la documentación del módulo para la semántica
    /// de cada código y del valor de retorno.
    pub fn ecall(&mut self, code: i16, regs: &mut [u64; 32], mem: &[u8]) -> Result<bool, String> {
        match code {
            // putc: byte bajo de r11 a la UART.
            1 => {
                self.uart.putc(regs[11] as u8);
                Ok(false)
            }
            // getc: byte de la UART en r10, o u64::MAX (-1) si no hay.
            2 => {
                regs[10] = match self.uart.getc() {
                    Some(b) => b as u64,
                    None => u64::MAX,
                };
                Ok(false)
            }
            // exit: código en r11 (se deja intacto para el intérprete).
            3 => Ok(true),
            // ticks: contador actual en r10.
            4 => {
                regs[10] = self.timer.read();
                Ok(false)
            }
            // puts: mem[regs[11] .. regs[11] + regs[12]] a la UART.
            5 => {
                let ptr = regs[11];
                let len = regs[12];
                if len == 0 {
                    return Ok(false);
                }
                let start =
                    usize::try_from(ptr).map_err(|_| format!("puts: ptr {ptr} fuera de rango"))?;
                let len =
                    usize::try_from(len).map_err(|_| format!("puts: len {len} fuera de rango"))?;
                let end = start
                    .checked_add(len)
                    .ok_or_else(|| format!("puts: ptr {ptr} + len desborda"))?;
                let bytes = mem.get(start..end).ok_or_else(|| {
                    format!(
                        "puts: rango {start}..{end} fuera de la memoria guest ({} bytes)",
                        mem.len()
                    )
                })?;
                for &b in bytes {
                    self.uart.putc(b);
                }
                Ok(false)
            }
            other => Err(format!("ecall desconocido: {other}")),
        }
    }


    /// ecall 6: syscall Linux (numeros AArch64 canonicos).
    /// r11=nr, r12..r15=args, retorno en r10 (errno negativo si error).
    /// write64 read63 openat56 close57 fstat80 uname160 getpid172
    /// clock_gettime113 brk214 mmap222 exit93 exit_group94.
    /// Toda memoria guest se valida por rango (capability de memoria);
    /// fds solo 0/1/2 UART y ficheros virtuales de solo lectura.
    pub fn ecall_linux(&mut self, regs: &mut [u64; 32], mem: &mut [u8]) -> Result<bool, String> {
        fn range(mem: &[u8], ptr: u64, len: u64) -> Option<(usize, usize)> {
            let a = usize::try_from(ptr).ok()?; let n = usize::try_from(len).ok()?;
            let b = a.checked_add(n)?; if b <= mem.len() { Some((a,b)) } else { None }
        }
        let nr = regs[11]; let (a,b,c) = (regs[12], regs[13], regs[14]);
        let enosys = (-38i64) as u64; let efault = (-14i64) as u64; let ebadf = (-9i64) as u64;
        match nr {
            64 => { // write(fd, ptr, len)
                if a > 2 { regs[10]=ebadf; return Ok(false); }
                match range(mem,b,c) { Some((s,e))=>{ for &x in &mem[s..e] { self.uart.putc(x); } regs[10]=c; } None=>regs[10]=efault }
                Ok(false)
            }
            63 => { // read(fd, ptr, len)
                if a == 0 {
                    match range(mem,b,c) { Some((s,e))=>{ let mut n=0; while s+n<e { match self.uart.getc(){ Some(x)=>{mem[s+n]=x;n+=1;} None=>break } } regs[10]=n as u64; } None=>regs[10]=efault }
                } else if a >= 3 {
                    let idx=(a-3) as usize;
                    match self.linux_fds.get_mut(idx).and_then(|x| x.as_mut()) {
                        Some((data,pos))=>{ match range(mem,b,c){ Some((s,e))=>{ let n=(e-s).min(data.len().saturating_sub(*pos)); mem[s..s+n].copy_from_slice(&data[*pos..*pos+n]); *pos+=n; regs[10]=n as u64; } None=>regs[10]=efault } }
                        None=>regs[10]=ebadf
                    }
                } else { regs[10]=ebadf; }
                Ok(false)
            }
            56 => { // openat(dirfd, path, flags) solo virtuales RO
                let path = match range(mem,b,256) { Some((s,e))=>{ let z=mem[s..e].iter().position(|&x|x==0).unwrap_or(e-s); String::from_utf8_lossy(&mem[s..s+z]).into_owned() } None=>{regs[10]=efault; return Ok(false);} };
                let data: Option<&[u8]> = match path.as_str() {
                    "/proc/uptime" => Some(b"0.00 0.00\n"), "/etc/os-release" => Some(b"NAME=AEGIS-LINUX\nID=aegis-linux\nID_LIKE=alpine\n"),
                    "/proc/version" => Some(b"Linux version aegis-linux (compat)\n"), _ => None };
                match data { Some(d)=>{ self.linux_fds.push(Some((d.to_vec(),0))); regs[10]=2+self.linux_fds.len() as u64; } None=>regs[10]=(-2i64) as u64 }
                Ok(false)
            }
            57 => { if a>=3 { let i=(a-3) as usize; if i<self.linux_fds.len() && self.linux_fds[i].is_some() { self.linux_fds[i]=None; regs[10]=0; } else { regs[10]=ebadf; } } else { regs[10]=ebadf; } Ok(false) }
            80 => { match range(mem,b,128){ Some((s,e))=>{ for x in &mut mem[s..e]{*x=0;} regs[10]=0; } None=>regs[10]=efault } Ok(false) }
            160 => { // uname: 6 campos de 65 bytes
                match range(mem,a,390){ Some((s,e))=>{ for x in &mut mem[s..e]{*x=0;} for (i,f) in ["Linux","aegis","aegis-linux-compat","#1","aegis-v","(none)"].iter().enumerate(){ mem[s+i*65..s+i*65+f.len()].copy_from_slice(f.as_bytes()); } regs[10]=0; } None=>regs[10]=efault } Ok(false) }
            172 => { regs[10]=1; Ok(false) }
            113 => { match range(mem,b,16){ Some((s,e))=>{ let ns=self.timer.read().saturating_mul(1000); mem[s..s+8].copy_from_slice(&((ns/1_000_000_000) as i64).to_le_bytes()); mem[s+8..e].copy_from_slice(&((ns%1_000_000_000) as i64).to_le_bytes()); regs[10]=0; } None=>regs[10]=efault } Ok(false) }
            214 => { if self.linux_brk==0 { self.linux_brk=(mem.len()/2) as u64; } if a!=0 && a>=self.linux_brk && a<=(mem.len() as u64) { self.linux_brk=a; } regs[10]=self.linux_brk; Ok(false) }
            222 => { // mmap anon: bump desde brk, sin fichero
                if self.linux_brk==0 { self.linux_brk=(mem.len()/2) as u64; }
                let len=(b+4095)&!4095; let ptr=self.linux_brk;
                if ptr.checked_add(len).map_or(true,|e| e>mem.len() as u64) { regs[10]=(-12i64) as u64; } else { self.linux_brk=ptr+len; regs[10]=ptr; } Ok(false) }
            93|94 => { regs[11]=a; Ok(true) }
            _ => { regs[10]=enosys; Ok(false) }
        }
    }

    /// Compatibilidad con la firma original de la SPEC (sin memoria):
    /// idéntico a [`Devices::ecall`] con memoria vacía, así que `puts`
    /// con len > 0 devuelve fault. Preferir `ecall` pasando `&mem.data`.
    pub fn ecall_without_mem(&mut self, code: i16, regs: &mut [u64; 32]) -> Result<bool, String> {
        self.ecall(code, regs, &[])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn regs() -> [u64; 32] {
        [0; 32]
    }

    #[test]
    fn putc_emits_low_byte_of_r11() {
        let mut d = Devices::new();
        let mut r = regs();
        r[11] = 0x1234_5600 | b'A' as u64; // solo cuenta el byte bajo
        assert_eq!(d.ecall(1, &mut r, &[]), Ok(false));
        r[11] = b'\n' as u64;
        assert_eq!(d.ecall(1, &mut r, &[]), Ok(false));
        assert_eq!(d.uart.take_output(), b"A\n".to_vec());
    }

    #[test]
    fn getc_empty_returns_minus_one() {
        let mut d = Devices::new();
        let mut r = regs();
        r[10] = 999;
        assert_eq!(d.ecall(2, &mut r, &[]), Ok(false));
        assert_eq!(r[10], u64::MAX);
    }

    #[test]
    fn getc_returns_queued_bytes_in_order() {
        let mut d = Devices::new();
        d.uart.push_input(b"hi");
        let mut r = regs();
        assert_eq!(d.ecall(2, &mut r, &[]), Ok(false));
        assert_eq!(r[10], b'h' as u64);
        assert_eq!(d.ecall(2, &mut r, &[]), Ok(false));
        assert_eq!(r[10], b'i' as u64);
        assert_eq!(d.ecall(2, &mut r, &[]), Ok(false));
        assert_eq!(r[10], u64::MAX);
    }

    #[test]
    fn exit_returns_true_and_preserves_code_in_r11() {
        let mut d = Devices::new();
        let mut r = regs();
        r[11] = 42;
        assert_eq!(d.ecall(3, &mut r, &[]), Ok(true));
        assert_eq!(r[11], 42);
        assert!(d.uart.take_output().is_empty());
    }

    #[test]
    fn ticks_returns_timer_value_in_r10() {
        let mut d = Devices::new();
        let mut r = regs();
        assert_eq!(d.ecall(4, &mut r, &[]), Ok(false));
        assert_eq!(r[10], 0);
        d.timer.tick(100);
        assert_eq!(d.ecall(4, &mut r, &[]), Ok(false));
        assert_eq!(r[10], 100);
    }

    #[test]
    fn ecall_does_not_advance_timer() {
        let mut d = Devices::new();
        let mut r = regs();
        r[11] = b'x' as u64;
        d.ecall(1, &mut r, &[]).unwrap();
        d.ecall(4, &mut r, &[]).unwrap();
        assert_eq!(r[10], 0);
    }

    #[test]
    fn puts_reads_guest_memory() {
        let mut d = Devices::new();
        let mem = b"....hola AEGIS....";
        let mut r = regs();
        r[11] = 4; // ptr
        r[12] = 10; // len
        assert_eq!(d.ecall(5, &mut r, mem), Ok(false));
        assert_eq!(d.uart.take_output(), b"hola AEGIS".to_vec());
        // r11/r12 intactos tras puts.
        assert_eq!((r[11], r[12]), (4, 10));
    }

    #[test]
    fn puts_exactly_to_end_of_memory_is_ok() {
        let mut d = Devices::new();
        let mem = b"abc";
        let mut r = regs();
        r[11] = 0;
        r[12] = 3;
        assert_eq!(d.ecall(5, &mut r, mem), Ok(false));
        assert_eq!(d.uart.take_output(), b"abc".to_vec());
    }

    #[test]
    fn puts_len_zero_is_noop_even_with_bad_ptr() {
        let mut d = Devices::new();
        let mut r = regs();
        r[11] = u64::MAX;
        r[12] = 0;
        assert_eq!(d.ecall(5, &mut r, b"abc"), Ok(false));
        assert!(d.uart.take_output().is_empty());
    }

    #[test]
    fn puts_out_of_bounds_is_fault_and_emits_nothing() {
        let mut d = Devices::new();
        let mem = b"abc";
        for (ptr, len) in [
            (3u64, 1u64),      // ptr == len(mem), len > 0
            (2, 2),            // se pasa del final
            (100, 1),          // ptr muy fuera
            (0, 4),            // len mayor que la memoria
            (u64::MAX, 1),     // ptr enorme
            (1, u64::MAX),     // len enorme / overflow ptr+len
            (u64::MAX - 1, 4), // overflow ptr+len
        ] {
            let mut r = regs();
            r[11] = ptr;
            r[12] = len;
            let res = d.ecall(5, &mut r, mem);
            assert!(
                res.is_err(),
                "puts ptr={ptr} len={len} debió ser fault: {res:?}"
            );
        }
        assert!(d.uart.take_output().is_empty());
    }

    #[test]
    fn unknown_ecall_is_fault_and_leaves_regs_untouched() {
        let mut d = Devices::new();
        for code in [0i16, 6, -1, 255, -256] {
            let mut r = regs();
            r[10] = 7;
            r[11] = 8;
            r[12] = 9;
            assert!(d.ecall(code, &mut r, b"abc").is_err(), "code {code}");
            assert_eq!((r[10], r[11], r[12]), (7, 8, 9));
        }
        assert!(d.uart.take_output().is_empty());
    }

    #[test]
    fn ecall_without_mem_matches_spec_signature() {
        let mut d = Devices::new();
        let mut r = regs();
        r[11] = b'Z' as u64;
        assert_eq!(d.ecall_without_mem(1, &mut r), Ok(false));
        assert_eq!(d.uart.take_output(), b"Z".to_vec());
        // puts con len > 0 sin memoria: fault.
        r[11] = 0;
        r[12] = 1;
        assert!(d.ecall_without_mem(5, &mut r).is_err());
        // puts len 0 sin memoria: ok.
        r[12] = 0;
        assert_eq!(d.ecall_without_mem(5, &mut r), Ok(false));
    }

    #[test]
    fn new_devices_start_clean() {
        let mut d = Devices::new();
        assert_eq!(d.timer.read(), 0);
        assert!(d.uart.take_output().is_empty());
        let mut r = regs();
        d.ecall(2, &mut r, &[]).unwrap();
        assert_eq!(r[10], u64::MAX);
    }
}
