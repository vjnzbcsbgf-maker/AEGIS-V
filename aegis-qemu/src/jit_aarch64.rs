//! JIT nativo AArch64 (Cortex-A53 / Uno Q) para el bytecode AEGIS.
//!
//! Emite instrucciones AArch64 propias (sin crates) a memoria obtenida con
//! `mmap` (RW), la parchea, limpia la caché de instrucciones (equivalente
//! propio a `__clear_cache`, que no existe al linkar estático con musl) y
//! la protege RX con `mprotect` antes de ejecutarla.
//!
//! ABI interna del código generado:
//! - entrada: `x0`=regs ptr, `x1`=mem ptr, `x2`=mem len, `x3`=max_steps,
//!   `x4`=ptr a `u64` de estado de salida.
//! - durante la ejecución: `x19`=regs, `x20`=mem, `x21`=len,
//!   `x22`=pasos restantes, `x23`=nº de instrucciones guest,
//!   `x24`=ptr estado, `x25`=dirección del primer bloque guest,
//!   `x26`=dirección de la tabla de offsets (para `JmpReg`).
//!   Se preservan `x19..x26`, `x29` y `x30`.
//! - salida: `x0`=pasos restantes; estado 0=halt, 1=división por cero,
//!   2=acceso fuera de rango, 3=pc fuera de rango, 4=límite de pasos.
//!
//! Semántica según SPEC.md: `r0` siempre 0 (escrituras ignoradas),
//! `Load64`/`Store64`/`Load8`/`Store8` con `addr = regs[rs1] + imm` y
//! comprobación de rango (incluido overflow de la dirección), `Sll`/`Srl`
//! con desplazamiento `& 63` (lo hace el propio hardware), `Slt` unsigned,
//! `DivU` por cero = fault, saltos relativos a `pc + 1`, `Jal` guarda
//! `pc + 1` en `rd`, `JmpReg` salta a `regs[rs1]` (validado contra el
//! tamaño del programa). Cada instrucción ejecutada (incluido `Halt`)
//! consume un paso; si se agotan, `run` devuelve `Err`.
//!
//! `Ecall` y cualquier opcode desconocido hacen que `compile` devuelva
//! `None`, igual que un programa vacío o un salto estático fuera de rango.
//! En arquitecturas que no son AArch64 `compile` siempre devuelve `None`,
//! pero el emisor compila y se prueba igual (tests de palabras conocidas).
//!
//! Nota: `Load64`/`Store64` usan `ldr`/`str` de 64 bits; en Linux/AArch64
//! los accesos no alineados a memoria normal están permitidos por defecto,
//! como exige la SPEC (alineación no exigida).

use crate::isa::Word;

/// Programa JIT compilado: código nativo en memoria RX propia (AArch64).
pub struct JitProgram {
    #[cfg(target_arch = "aarch64")]
    ptr: *mut u8,
    #[cfg(target_arch = "aarch64")]
    len: usize,
    #[cfg(not(target_arch = "aarch64"))]
    _private: (),
}

// El código generado es inmutable tras `compile` y cada `run` usa los
// `regs`/`mem` que le pasa el llamante: compartirlo entre hilos es seguro.
#[cfg(target_arch = "aarch64")]
unsafe impl Send for JitProgram {}
#[cfg(target_arch = "aarch64")]
unsafe impl Sync for JitProgram {}

impl std::fmt::Debug for JitProgram {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        #[cfg(target_arch = "aarch64")]
        {
            write!(f, "JitProgram {{ ptr: {:p}, len: {} }}", self.ptr, self.len)
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            write!(f, "JitProgram {{ unsupported arch }}")
        }
    }
}

/// Compila `program` a código nativo AArch64.
///
/// Devuelve `None` si la arquitectura no es AArch64, si el programa está
/// vacío, contiene `Ecall`/opcodes desconocidos, un salto estático fuera
/// de rango, es demasiado grande, o si `mmap`/`mprotect` fallan.
pub fn compile(program: &[Word]) -> Option<JitProgram> {
    #[cfg(target_arch = "aarch64")]
    {
        native::compile(program)
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let _ = program;
        None
    }
}

impl JitProgram {
    /// Ejecuta el programa sobre `regs` y `mem` con límite de pasos.
    ///
    /// Devuelve el nº de pasos ejecutados (incluido el `Halt` final) o
    /// `Err` si hay fault (división por cero, acceso/pc fuera de rango)
    /// o se alcanza `max_steps`.
    pub fn run(&self, regs: &mut [u64; 32], mem: &mut [u8], max_steps: u64) -> Result<u64, String> {
        #[cfg(target_arch = "aarch64")]
        {
            native::run(self, regs, mem, max_steps)
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            let _ = (regs, mem, max_steps);
            Err("jit fault: jit_aarch64 not available on this architecture".to_string())
        }
    }
}

#[cfg(target_arch = "aarch64")]
impl Drop for JitProgram {
    fn drop(&mut self) {
        // SAFETY: ptr/len vienen de un mmap exitoso en compile() y este
        // JitProgram es su único dueño.
        unsafe {
            native::munmap_raw(self.ptr as *mut std::ffi::c_void, self.len);
        }
    }
}

// ---------------------------------------------------------------------------
// Emisor AArch64 (independiente de la arquitectura del host: compila y se
// prueba en cualquier arch; solo se ejecuta en AArch64).
// ---------------------------------------------------------------------------
#[allow(dead_code)]
mod emitter {
    use super::Word;

    // Registros AArch64 usados por el código generado.
    pub(super) const X9: u32 = 9; // scratch: operando A / dirección
    pub(super) const X10: u32 = 10; // scratch: operando B / valor
    pub(super) const X11: u32 = 11; // scratch: resultado / dirección
    pub(super) const X12: u32 = 12; // scratch auxiliar
    pub(super) const X19: u32 = 19; // regs ptr
    pub(super) const X20: u32 = 20; // mem ptr
    pub(super) const X21: u32 = 21; // mem len
    pub(super) const X22: u32 = 22; // pasos restantes
    pub(super) const X23: u32 = 23; // nº de instrucciones guest
    pub(super) const X24: u32 = 24; // ptr estado de salida
    pub(super) const X25: u32 = 25; // base de bloques guest
    pub(super) const X26: u32 = 26; // tabla de offsets guest
    pub(super) const SP: u32 = 31;
    pub(super) const XZR: u32 = 31;

    // Condiciones AArch64.
    pub(super) const COND_EQ: u32 = 0x0;
    pub(super) const COND_NE: u32 = 0x1;
    pub(super) const COND_HS: u32 = 0x2; // unsigned >=
    pub(super) const COND_LO: u32 = 0x3; // unsigned <
    pub(super) const COND_HI: u32 = 0x8; // unsigned >
    pub(super) const COND_LS: u32 = 0x9; // unsigned <=

    // Estados de salida escritos en *x24.
    pub(super) const STATUS_HALT: u64 = 0;
    pub(super) const STATUS_DIV_ZERO: u64 = 1;
    pub(super) const STATUS_OUT_OF_BOUNDS: u64 = 2;
    pub(super) const STATUS_BAD_PC: u64 = 3;
    pub(super) const STATUS_STEP_LIMIT: u64 = 4;

    // -- Codificadores de instrucciones (64 bits salvo nota) ---------------

    pub(super) const fn enc_add_reg(rd: u32, rn: u32, rm: u32) -> u32 {
        0x8B00_0000 | (rm << 16) | (rn << 5) | rd
    }
    pub(super) const fn enc_add_reg_lsl(rd: u32, rn: u32, rm: u32, shift: u32) -> u32 {
        0x8B00_0000 | (rm << 16) | (shift << 10) | (rn << 5) | rd
    }
    pub(super) const fn enc_sub_reg(rd: u32, rn: u32, rm: u32) -> u32 {
        0xCB00_0000 | (rm << 16) | (rn << 5) | rd
    }
    pub(super) const fn enc_and_reg(rd: u32, rn: u32, rm: u32) -> u32 {
        0x8A00_0000 | (rm << 16) | (rn << 5) | rd
    }
    pub(super) const fn enc_orr_reg(rd: u32, rn: u32, rm: u32) -> u32 {
        0xAA00_0000 | (rm << 16) | (rn << 5) | rd
    }
    pub(super) const fn enc_eor_reg(rd: u32, rn: u32, rm: u32) -> u32 {
        0xCA00_0000 | (rm << 16) | (rn << 5) | rd
    }
    /// `mul rd, rn, rm` = `madd rd, rn, rm, xzr`.
    pub(super) const fn enc_mul(rd: u32, rn: u32, rm: u32) -> u32 {
        0x9B00_7C00 | (rm << 16) | (rn << 5) | rd
    }
    pub(super) const fn enc_udiv(rd: u32, rn: u32, rm: u32) -> u32 {
        0x9AC0_0800 | (rm << 16) | (rn << 5) | rd
    }
    pub(super) const fn enc_lslv(rd: u32, rn: u32, rm: u32) -> u32 {
        0x9AC0_2000 | (rm << 16) | (rn << 5) | rd
    }
    pub(super) const fn enc_lsrv(rd: u32, rn: u32, rm: u32) -> u32 {
        0x9AC0_2400 | (rm << 16) | (rn << 5) | rd
    }
    /// `cmp rn, rm` = `subs xzr, rn, rm`.
    pub(super) const fn enc_cmp_reg(rn: u32, rm: u32) -> u32 {
        0xEB00_0000 | (rm << 16) | (rn << 5) | XZR
    }
    /// `cset rd, lo` (unsigned <) = `csinc rd, xzr, xzr, hs`.
    pub(super) const fn enc_cset_lo(rd: u32) -> u32 {
        0x9A80_0400 | (XZR << 16) | (COND_HS << 12) | (XZR << 5) | rd
    }
    pub(super) const fn enc_add_imm(rd: u32, rn: u32, imm12: u32) -> u32 {
        0x9100_0000 | (imm12 << 10) | (rn << 5) | rd
    }
    pub(super) const fn enc_sub_imm(rd: u32, rn: u32, imm12: u32) -> u32 {
        0xD100_0000 | (imm12 << 10) | (rn << 5) | rd
    }
    /// `adds rd, rn, #imm12` (actualiza flags: C=1 si hay overflow).
    pub(super) const fn enc_adds_imm(rd: u32, rn: u32, imm12: u32) -> u32 {
        0xB100_0000 | (imm12 << 10) | (rn << 5) | rd
    }
    /// `subs rd, rn, #imm12` (actualiza flags: C=0 si hay borrow).
    pub(super) const fn enc_subs_imm(rd: u32, rn: u32, imm12: u32) -> u32 {
        0xF100_0000 | (imm12 << 10) | (rn << 5) | rd
    }
    /// `mov rd, rm` = `orr rd, xzr, rm`.
    pub(super) const fn enc_mov_reg(rd: u32, rm: u32) -> u32 {
        0xAA00_03E0 | (rm << 16) | rd
    }
    pub(super) const fn enc_movz(rd: u32, imm16: u32, hw: u32) -> u32 {
        0xD280_0000 | (hw << 21) | (imm16 << 5) | rd
    }
    pub(super) const fn enc_movk(rd: u32, imm16: u32, hw: u32) -> u32 {
        0xF280_0000 | (hw << 21) | (imm16 << 5) | rd
    }
    /// `ldr rt, [rn, #byte_off]` con byte_off múltiplo de 8.
    pub(super) const fn enc_ldr_imm(rt: u32, rn: u32, byte_off: u32) -> u32 {
        0xF940_0000 | ((byte_off / 8) << 10) | (rn << 5) | rt
    }
    /// `str rt, [rn, #byte_off]` con byte_off múltiplo de 8.
    pub(super) const fn enc_str_imm(rt: u32, rn: u32, byte_off: u32) -> u32 {
        0xF900_0000 | ((byte_off / 8) << 10) | (rn << 5) | rt
    }
    /// `ldr wt, [rn, #byte_off]` con byte_off múltiplo de 4.
    pub(super) const fn enc_ldr_w_imm(rt: u32, rn: u32, byte_off: u32) -> u32 {
        0xB940_0000 | ((byte_off / 4) << 10) | (rn << 5) | rt
    }
    /// `ldr rt, [rn, rm]`.
    pub(super) const fn enc_ldr_reg(rt: u32, rn: u32, rm: u32) -> u32 {
        0xF860_6800 | (rm << 16) | (rn << 5) | rt
    }
    /// `str rt, [rn, rm]`.
    pub(super) const fn enc_str_reg(rt: u32, rn: u32, rm: u32) -> u32 {
        0xF820_6800 | (rm << 16) | (rn << 5) | rt
    }
    /// `ldrb wt, [rn, rm]` (zero-extend a 64 bits).
    pub(super) const fn enc_ldrb_reg(rt: u32, rn: u32, rm: u32) -> u32 {
        0x3860_6800 | (rm << 16) | (rn << 5) | rt
    }
    /// `strb wt, [rn, rm]`.
    pub(super) const fn enc_strb_reg(rt: u32, rn: u32, rm: u32) -> u32 {
        0x3820_6800 | (rm << 16) | (rn << 5) | rt
    }
    /// `b` con offset en palabras (imm26 con signo).
    pub(super) const fn enc_b(offset_words: i64) -> u32 {
        0x1400_0000 | ((offset_words as u32) & 0x03FF_FFFF)
    }
    /// `b.cond` con offset en palabras (imm19 con signo).
    pub(super) const fn enc_b_cond(cond: u32, offset_words: i64) -> u32 {
        0x5400_0000 | (((offset_words as u32) & 0x7_FFFF) << 5) | cond
    }
    pub(super) const fn enc_cbz(rt: u32, offset_words: i64) -> u32 {
        0xB400_0000 | (((offset_words as u32) & 0x7_FFFF) << 5) | rt
    }
    pub(super) const fn enc_cbnz(rt: u32, offset_words: i64) -> u32 {
        0xB500_0000 | (((offset_words as u32) & 0x7_FFFF) << 5) | rt
    }
    pub(super) const fn enc_br(rn: u32) -> u32 {
        0xD61F_0000 | (rn << 5)
    }
    pub(super) const fn enc_ret() -> u32 {
        0xD65F_03C0 // ret (x30)
    }
    /// `stp rt, rt2, [rn, #byte_off]!` (pre-index, byte_off múltiplo de 8).
    pub(super) const fn enc_stp_pre(rt: u32, rt2: u32, rn: u32, byte_off: i32) -> u32 {
        0xA980_0000 | ((((byte_off / 8) as u32) & 0x7F) << 15) | (rt2 << 10) | (rn << 5) | rt
    }
    /// `stp rt, rt2, [rn, #byte_off]` (byte_off múltiplo de 8).
    pub(super) const fn enc_stp_off(rt: u32, rt2: u32, rn: u32, byte_off: i32) -> u32 {
        0xA900_0000 | ((((byte_off / 8) as u32) & 0x7F) << 15) | (rt2 << 10) | (rn << 5) | rt
    }
    /// `ldp rt, rt2, [rn, #byte_off]` (byte_off múltiplo de 8).
    pub(super) const fn enc_ldp_off(rt: u32, rt2: u32, rn: u32, byte_off: i32) -> u32 {
        0xA940_0000 | ((((byte_off / 8) as u32) & 0x7F) << 15) | (rt2 << 10) | (rn << 5) | rt
    }
    /// `ldp rt, rt2, [rn], #byte_off` (post-index, byte_off múltiplo de 8).
    pub(super) const fn enc_ldp_post(rt: u32, rt2: u32, rn: u32, byte_off: i32) -> u32 {
        0xA8C0_0000 | ((((byte_off / 8) as u32) & 0x7F) << 15) | (rt2 << 10) | (rn << 5) | rt
    }

    /// Reescribe una secuencia fija de 4 instrucciones `movz`/`movk`
    /// (emitida por `Emitter::emit_mov_imm64_fixed`) con el valor absoluto.
    pub(super) fn patch_mov_imm64(code: &mut [u32], start: usize, value: u64) {
        let rd = code[start] & 0x1F;
        code[start] = enc_movz(rd, (value & 0xFFFF) as u32, 0);
        for hw in 1..4u32 {
            code[start + hw as usize] = enc_movk(rd, ((value >> (16 * hw)) & 0xFFFF) as u32, hw);
        }
    }

    #[derive(Clone, Copy)]
    enum Stub {
        Halt,
        DivZero,
        OutOfBounds,
        BadPc,
        StepLimit,
        Epilogue,
    }

    #[derive(Clone, Copy)]
    enum Fixup {
        Guest(usize),
        Stub(Stub),
    }

    /// Resultado de emitir un programa: código + tabla de offsets al final.
    pub(super) struct Emitted {
        pub(super) code: Vec<u32>,
        /// Índice (en palabras) del primer bloque guest.
        pub(super) guest_start: usize,
        /// Índice (en palabras) de la tabla de offsets u32 por instrucción.
        pub(super) table_start: usize,
        /// Posición de la secuencia movz/movk que carga la base guest (x25).
        pub(super) patch_base: usize,
        /// Posición de la secuencia movz/movk que carga la tabla (x26).
        pub(super) patch_table: usize,
    }

    struct Emitter {
        code: Vec<u32>,
        fixups: Vec<(usize, Fixup)>,
        block_offsets: Vec<usize>, // índice en palabras de cada bloque guest
    }

    impl Emitter {
        fn push(&mut self, word: u32) {
            self.code.push(word);
        }

        /// `b <destino>` pendiente de parchear.
        fn push_b(&mut self, fixup: Fixup) {
            self.fixups.push((self.code.len(), fixup));
            self.code.push(enc_b(0));
        }

        /// Salto a un stub si NO se cumple `ok_cond`: rama condicional corta
        /// que salta el `b` incondicional. Así ningún salto condicional
        /// depende del rango imm19 (±1 MiB), sea cual sea el programa.
        fn branch_to_stub_unless(&mut self, ok_cond: u32, stub: Stub) {
            self.push(enc_b_cond(ok_cond, 2));
            self.push_b(Fixup::Stub(stub));
        }

        fn load_guest(&mut self, scratch: u32, reg: u32) {
            // ldr scratch, [x19, #reg*8]
            self.push(enc_ldr_imm(scratch, X19, reg * 8));
        }

        fn store_guest(&mut self, scratch: u32, reg: u32) {
            if reg != 0 {
                // str scratch, [x19, #reg*8]; r0: escritura ignorada.
                self.push(enc_str_imm(scratch, X19, reg * 8));
            }
        }

        /// `mov rd, #value` con las chunks de 16 bits necesarias.
        fn emit_mov_imm64(&mut self, rd: u32, value: u64) {
            self.push(enc_movz(rd, (value & 0xFFFF) as u32, 0));
            for hw in 1..4u32 {
                let chunk = ((value >> (16 * hw)) & 0xFFFF) as u32;
                if chunk != 0 {
                    self.push(enc_movk(rd, chunk, hw));
                }
            }
        }

        /// Secuencia fija de 4 instrucciones para parchear luego con una
        /// dirección absoluta (ver `patch_mov_imm64`). Devuelve su inicio.
        fn emit_mov_imm64_fixed(&mut self, rd: u32) -> usize {
            let start = self.code.len();
            self.push(enc_movz(rd, 0, 0));
            for hw in 1..4u32 {
                self.push(enc_movk(rd, 0, hw));
            }
            start
        }

        /// Dirección efectiva en x11 = regs[rs1] + imm, con fault si hay
        /// overflow/underflow o si [addr, addr+size) sale de [0, len).
        fn emit_addr_checked(&mut self, rs1: u32, imm: i32, size: u32) {
            self.load_guest(X9, rs1);
            if imm >= 0 {
                self.push(enc_adds_imm(X11, X9, imm as u32));
                // Overflow unsigned => C=1 (hs); ok si lo.
                self.branch_to_stub_unless(COND_LO, Stub::OutOfBounds);
            } else {
                self.push(enc_subs_imm(X11, X9, (-imm) as u32));
                // Borrow => C=0 (lo); ok si hs.
                self.branch_to_stub_unless(COND_HS, Stub::OutOfBounds);
            }
            // addr < len (si len=0, siempre fault). Tras esto addr+size no
            // puede desbordar: addr < len <= isize::MAX.
            self.push(enc_cmp_reg(X11, X21));
            self.branch_to_stub_unless(COND_LO, Stub::OutOfBounds);
            // addr + size <= len
            self.push(enc_add_imm(X12, X11, size));
            self.push(enc_cmp_reg(X12, X21));
            self.branch_to_stub_unless(COND_LS, Stub::OutOfBounds);
        }

        fn emit_block(&mut self, pc: usize, word: Word, n: usize) -> Option<()> {
            let opcode = (word >> 24) as u8;
            let rd = (word >> 19) & 0x1F;
            let rs1 = (word >> 14) & 0x1F;
            let rs2 = (word >> 9) & 0x1F;
            let imm_raw = (word & 0x1FF) as i32;
            let imm = if imm_raw & 0x100 != 0 {
                imm_raw - 0x200
            } else {
                imm_raw
            };

            // Destino de salto estático (relativo a pc+1), validado ya.
            let target = |imm: i32| -> Option<usize> {
                let t = pc as i64 + 1 + imm as i64;
                if (0..n as i64).contains(&t) {
                    Some(t as usize)
                } else {
                    None
                }
            };

            // Validación previa: opcode soportado y salto en rango, para no
            // emitir medio bloque antes de devolver None.
            match opcode {
                0x00 | 0x01 | 0x02 | 0x03 | 0x04 | 0x05 | 0x06 | 0x07 | 0x08 | 0x09 | 0x0A
                | 0x0B | 0x10 | 0x11 | 0x12 | 0x13 | 0x24 | 0xFF => {}
                0x20 | 0x21 | 0x22 | 0x23 => {
                    target(imm)?;
                }
                // 0x30 Ecall y desconocidos: no soportados.
                _ => return None,
            }

            self.block_offsets.push(self.code.len());

            // Contabilidad de pasos: si no quedan, fault de límite.
            self.push(enc_cbnz(X22, 2));
            self.push_b(Fixup::Stub(Stub::StepLimit));
            self.push(enc_sub_imm(X22, X22, 1));

            match opcode {
                0x00 => {} // Nop
                // Add, Sub, Mul, And, Or, Xor, Sll, Srl, Slt
                0x01 | 0x02 | 0x03 | 0x06 | 0x07 | 0x08 | 0x09 | 0x0A | 0x0B => {
                    self.load_guest(X9, rs1);
                    self.load_guest(X10, rs2);
                    match opcode {
                        0x01 => self.push(enc_add_reg(X11, X9, X10)),
                        0x02 => self.push(enc_sub_reg(X11, X9, X10)),
                        0x03 => self.push(enc_mul(X11, X9, X10)),
                        0x06 => self.push(enc_and_reg(X11, X9, X10)),
                        0x07 => self.push(enc_orr_reg(X11, X9, X10)),
                        0x08 => self.push(enc_eor_reg(X11, X9, X10)),
                        // El hardware ya aplica el desplazamiento & 63.
                        0x09 => self.push(enc_lslv(X11, X9, X10)),
                        0x0A => self.push(enc_lsrv(X11, X9, X10)),
                        _ => {
                            // Slt unsigned.
                            self.push(enc_cmp_reg(X9, X10));
                            self.push(enc_cset_lo(X11));
                        }
                    }
                    self.store_guest(X11, rd);
                }
                0x04 => {
                    // DivU: divisor cero = fault (aunque rd sea r0).
                    self.load_guest(X9, rs1);
                    self.load_guest(X10, rs2);
                    self.push(enc_cbnz(X10, 2));
                    self.push_b(Fixup::Stub(Stub::DivZero));
                    self.push(enc_udiv(X11, X9, X10));
                    self.store_guest(X11, rd);
                }
                0x05 => {
                    // Addi
                    self.load_guest(X9, rs1);
                    if imm >= 0 {
                        self.push(enc_add_imm(X11, X9, imm as u32));
                    } else {
                        self.push(enc_sub_imm(X11, X9, (-imm) as u32));
                    }
                    self.store_guest(X11, rd);
                }
                0x10 | 0x12 => {
                    // Load64 / Load8: rd = mem[regs[rs1] + imm]
                    let size = if opcode == 0x10 { 8 } else { 1 };
                    self.emit_addr_checked(rs1, imm, size);
                    if opcode == 0x10 {
                        self.push(enc_ldr_reg(X10, X20, X11));
                    } else {
                        self.push(enc_ldrb_reg(X10, X20, X11));
                    }
                    self.store_guest(X10, rd);
                }
                0x11 | 0x13 => {
                    // Store64 / Store8: mem[regs[rs1] + imm] = regs[rd]
                    let size = if opcode == 0x11 { 8 } else { 1 };
                    self.emit_addr_checked(rs1, imm, size);
                    self.load_guest(X10, rd);
                    if opcode == 0x11 {
                        self.push(enc_str_reg(X10, X20, X11));
                    } else {
                        self.push(enc_strb_reg(X10, X20, X11));
                    }
                }
                0x20 => {
                    // Jmp
                    self.push_b(Fixup::Guest(target(imm)?));
                }
                0x21 => {
                    // Jz rs1
                    self.load_guest(X9, rs1);
                    self.push(enc_cbnz(X9, 2));
                    self.push_b(Fixup::Guest(target(imm)?));
                }
                0x22 => {
                    // Jnz rs1
                    self.load_guest(X9, rs1);
                    self.push(enc_cbz(X9, 2));
                    self.push_b(Fixup::Guest(target(imm)?));
                }
                0x23 => {
                    // Jal rd, imm: rd = pc+1, pc = pc+1+imm
                    if rd != 0 {
                        self.emit_mov_imm64(X11, (pc + 1) as u64);
                        self.store_guest(X11, rd);
                    }
                    self.push_b(Fixup::Guest(target(imm)?));
                }
                0x24 => {
                    // JmpReg rs1: pc = regs[rs1], validado contra x23.
                    self.load_guest(X9, rs1);
                    self.push(enc_cmp_reg(X9, X23));
                    self.branch_to_stub_unless(COND_LO, Stub::BadPc);
                    // x12 = tabla + pc*4; x10 = offset; br base + offset
                    self.push(enc_add_reg_lsl(X12, X26, X9, 2));
                    self.push(enc_ldr_w_imm(X10, X12, 0));
                    self.push(enc_add_reg(X10, X25, X10));
                    self.push(enc_br(X10));
                }
                0xFF => {
                    // Halt
                    self.push_b(Fixup::Stub(Stub::Halt));
                }
                _ => unreachable!("opcode validado arriba"),
            }
            Some(())
        }

        fn emit_stub(&mut self, status: u64) -> usize {
            let start = self.code.len();
            self.push(enc_movz(X9, status as u32, 0));
            self.push(enc_str_imm(X9, X24, 0));
            self.push_b(Fixup::Stub(Stub::Epilogue));
            start
        }
    }

    /// Emite el programa completo. `None` si está vacío, contiene
    /// `Ecall`/opcodes desconocidos, saltos estáticos fuera de rango o
    /// el código generado excede el rango de `b` (imm26).
    pub(super) fn emit_program(program: &[Word]) -> Option<Emitted> {
        let n = program.len();
        if n == 0 {
            return None;
        }
        let mut e = Emitter {
            code: Vec::with_capacity(n * 8 + 64),
            fixups: Vec::new(),
            block_offsets: Vec::with_capacity(n),
        };

        // Prólogo: guardar callee-saved y cargar la ABI interna.
        e.push(enc_stp_pre(29, 30, SP, -80));
        e.push(enc_stp_off(X19, X20, SP, 16));
        e.push(enc_stp_off(X21, X22, SP, 32));
        e.push(enc_stp_off(23, X24, SP, 48));
        e.push(enc_stp_off(X25, X26, SP, 64));
        e.push(enc_mov_reg(X19, 0)); // regs
        e.push(enc_mov_reg(X20, 1)); // mem
        e.push(enc_mov_reg(X21, 2)); // len
        e.push(enc_mov_reg(X22, 3)); // pasos restantes
        e.push(enc_mov_reg(X24, 4)); // ptr estado
        e.emit_mov_imm64(X23, n as u64);
        let patch_base = e.emit_mov_imm64_fixed(X25);
        let patch_table = e.emit_mov_imm64_fixed(X26);

        let guest_start = e.code.len();
        for (pc, &word) in program.iter().enumerate() {
            e.emit_block(pc, word, n)?;
        }
        // Caer tras la última instrucción sin Halt = pc fuera de rango.
        e.push_b(Fixup::Stub(Stub::BadPc));

        let stub_halt = e.emit_stub(STATUS_HALT);
        let stub_div = e.emit_stub(STATUS_DIV_ZERO);
        let stub_oob = e.emit_stub(STATUS_OUT_OF_BOUNDS);
        let stub_bad_pc = e.emit_stub(STATUS_BAD_PC);
        let stub_limit = e.emit_stub(STATUS_STEP_LIMIT);

        // Epílogo: devolver pasos restantes y restaurar registros.
        let epilogue = e.code.len();
        e.push(enc_mov_reg(0, X22));
        e.push(enc_ldp_off(X19, X20, SP, 16));
        e.push(enc_ldp_off(X21, X22, SP, 32));
        e.push(enc_ldp_off(23, X24, SP, 48));
        e.push(enc_ldp_off(X25, X26, SP, 64));
        e.push(enc_ldp_post(29, 30, SP, 80));
        e.push(enc_ret());

        // Parchear todos los `b` pendientes (rango imm26 en palabras).
        for (idx, fixup) in &e.fixups {
            let dest = match fixup {
                Fixup::Guest(g) => e.block_offsets[*g],
                Fixup::Stub(Stub::Halt) => stub_halt,
                Fixup::Stub(Stub::DivZero) => stub_div,
                Fixup::Stub(Stub::OutOfBounds) => stub_oob,
                Fixup::Stub(Stub::BadPc) => stub_bad_pc,
                Fixup::Stub(Stub::StepLimit) => stub_limit,
                Fixup::Stub(Stub::Epilogue) => epilogue,
            };
            let offset = dest as i64 - *idx as i64;
            if !(-(1 << 25)..(1 << 25)).contains(&offset) {
                return None;
            }
            e.code[*idx] = enc_b(offset);
        }

        // Tabla de offsets (bytes desde guest_start) para JmpReg.
        let table_start = e.code.len();
        for &block in &e.block_offsets {
            let byte_off = (block - guest_start) * 4;
            e.code.push(u32::try_from(byte_off).ok()?);
        }

        Some(Emitted {
            code: e.code,
            guest_start,
            table_start,
            patch_base,
            patch_table,
        })
    }
}

// ---------------------------------------------------------------------------
// Parte nativa: mmap/mprotect/__clear_cache y llamada al código generado.
// Solo existe en AArch64; en el resto `compile` devuelve None.
// ---------------------------------------------------------------------------
#[cfg(target_arch = "aarch64")]
mod native {
    use super::emitter::{self, patch_mov_imm64};
    use super::{JitProgram, Word};
    use std::ffi::c_void;

    const PROT_READ: i32 = 1;
    const PROT_WRITE: i32 = 2;
    const PROT_EXEC: i32 = 4;
    const MAP_PRIVATE: i32 = 0x02;
    const MAP_ANONYMOUS: i32 = 0x20; // Linux AArch64

    extern "C" {
        fn mmap(
            addr: *mut c_void,
            len: usize,
            prot: i32,
            flags: i32,
            fd: i32,
            offset: i64,
        ) -> *mut c_void;
        fn mprotect(addr: *mut c_void, len: usize, prot: i32) -> i32;
        fn munmap(addr: *mut c_void, len: usize) -> i32;
    }

    /// Equivalente a `__clear_cache(begin, end)` de compiler-rt/libgcc,
    /// implementado aquí porque el símbolo no está disponible al linkar
    /// estático con musl (verificado con aarch64-unknown-linux-musl).
    /// En Linux/AArch64 `dc cvau`/`ic ivau` están permitidos en userspace.
    unsafe fn clear_cache(begin: *mut c_void, end: *mut c_void) {
        use std::arch::asm;
        let ctr: u64;
        asm!("mrs {ctr}, ctr_el0", ctr = out(reg) ctr, options(nostack));
        let begin = begin as usize;
        let end = end as usize;
        // CTR_EL0: IDC (bit 28) / DIC (bit 29) indican que la limpieza de
        // datos / invalidación de instrucciones no es necesaria.
        if ctr & (1 << 28) == 0 {
            let line = 4usize << ((ctr >> 16) & 0xF); // DminLine
            let mut p = begin & !(line - 1);
            while p < end {
                asm!("dc cvau, {p}", p = in(reg) p, options(nostack));
                p += line;
            }
        }
        asm!("dsb ish", options(nostack));
        if ctr & (1 << 29) == 0 {
            let line = 4usize << (ctr & 0xF); // IminLine
            let mut p = begin & !(line - 1);
            while p < end {
                asm!("ic ivau, {p}", p = in(reg) p, options(nostack));
                p += line;
            }
        }
        asm!("dsb ish", options(nostack));
        asm!("isb", options(nostack));
    }

    pub(super) unsafe fn munmap_raw(addr: *mut c_void, len: usize) {
        munmap(addr, len);
    }

    pub(super) fn compile(program: &[Word]) -> Option<JitProgram> {
        let mut emitted = emitter::emit_program(program)?;
        let len = emitted.code.len() * 4;

        // SAFETY: mmap anónimo RW de `len` bytes; se comprueba MAP_FAILED.
        let ptr = unsafe {
            mmap(
                std::ptr::null_mut(),
                len,
                PROT_READ | PROT_WRITE,
                MAP_PRIVATE | MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        if ptr.is_null() || ptr as isize == -1 {
            return None;
        }
        let base = ptr as usize;

        // Parchear las direcciones absolutas de bloques y tabla, copiar el
        // código, limpiar la caché de instrucciones y sellar como RX.
        patch_mov_imm64(
            &mut emitted.code,
            emitted.patch_base,
            (base + emitted.guest_start * 4) as u64,
        );
        patch_mov_imm64(
            &mut emitted.code,
            emitted.patch_table,
            (base + emitted.table_start * 4) as u64,
        );
        // SAFETY: ptr apunta a `len` bytes RW recién mapeados y
        // emitted.code tiene exactamente len/4 palabras.
        unsafe {
            std::ptr::copy_nonoverlapping(
                emitted.code.as_ptr(),
                ptr as *mut u32,
                emitted.code.len(),
            );
            clear_cache(ptr, (base + len) as *mut c_void);
            if mprotect(ptr, len, PROT_READ | PROT_EXEC) != 0 {
                munmap(ptr, len);
                return None;
            }
        }

        Some(JitProgram {
            ptr: ptr as *mut u8,
            len,
        })
    }

    pub(super) fn run(
        prog: &JitProgram,
        regs: &mut [u64; 32],
        mem: &mut [u8],
        max_steps: u64,
    ) -> Result<u64, String> {
        regs[0] = 0; // r0 siempre 0, también si el llamante lo ensució.
        let mut status: u64 = u64::MAX;
        // SAFETY: prog.ptr es código RX generado por compile() con la ABI
        // documentada arriba; regs/mem/status son referencias válidas y el
        // código solo accede a mem tras comprobar los límites contra len.
        let remaining: u64 = unsafe {
            let f: extern "C" fn(*mut u64, *mut u8, u64, u64, *mut u64) -> u64 =
                std::mem::transmute(prog.ptr);
            f(
                regs.as_mut_ptr(),
                mem.as_mut_ptr(),
                mem.len() as u64,
                max_steps,
                &mut status,
            )
        };
        regs[0] = 0;
        let steps = max_steps.saturating_sub(remaining);
        match status {
            emitter::STATUS_HALT => Ok(steps),
            emitter::STATUS_DIV_ZERO => Err("jit fault: division by zero".to_string()),
            emitter::STATUS_OUT_OF_BOUNDS => {
                Err("jit fault: memory access out of bounds".to_string())
            }
            emitter::STATUS_BAD_PC => Err("jit fault: pc out of bounds".to_string()),
            emitter::STATUS_STEP_LIMIT => Err("jit fault: step limit reached".to_string()),
            _ => Err("jit fault: unknown status".to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::emitter::*;
    use super::*;

    /// Codifica una instrucción guest según la SPEC.
    fn w(op: u32, rd: u32, rs1: u32, rs2: u32, imm: i32) -> Word {
        (op << 24) | (rd << 19) | (rs1 << 14) | (rs2 << 9) | ((imm as u32) & 0x1FF)
    }

    #[test]
    fn known_instruction_words() {
        // Palabras conocidas de AArch64 (verificadas contra el encoding ISA).
        assert_eq!(enc_add_reg(0, 1, 2), 0x8B02_0020); // add x0, x1, x2
        assert_eq!(enc_sub_reg(0, 1, 2), 0xCB02_0020); // sub x0, x1, x2
        assert_eq!(enc_and_reg(0, 1, 2), 0x8A02_0020); // and x0, x1, x2
        assert_eq!(enc_orr_reg(0, 1, 2), 0xAA02_0020); // orr x0, x1, x2
        assert_eq!(enc_eor_reg(0, 1, 2), 0xCA02_0020); // eor x0, x1, x2
        assert_eq!(enc_mul(0, 1, 2), 0x9B02_7C20); // mul x0, x1, x2
        assert_eq!(enc_udiv(0, 1, 2), 0x9AC2_0820); // udiv x0, x1, x2
        assert_eq!(enc_lslv(0, 1, 2), 0x9AC2_2020); // lslv x0, x1, x2
        assert_eq!(enc_lsrv(0, 1, 2), 0x9AC2_2420); // lsrv x0, x1, x2
        assert_eq!(enc_cmp_reg(1, 2), 0xEB02_003F); // cmp x1, x2
        assert_eq!(enc_cset_lo(0), 0x9A9F_27E0); // cset x0, lo
        assert_eq!(enc_add_imm(0, 1, 5), 0x9100_1420); // add x0, x1, #5
        assert_eq!(enc_sub_imm(0, 1, 5), 0xD100_1420); // sub x0, x1, #5
        assert_eq!(enc_adds_imm(11, 9, 8), 0xB100_212B); // adds x11, x9, #8
        assert_eq!(enc_subs_imm(11, 9, 8), 0xF100_212B); // subs x11, x9, #8
        assert_eq!(enc_mov_reg(19, 0), 0xAA00_03F3); // mov x19, x0
        assert_eq!(enc_movz(0, 0x1234, 0), 0xD282_4680); // movz x0, #0x1234
        assert_eq!(enc_movk(0, 0x5678, 1), 0xF2AA_CF00); // movk x0, #0x5678, lsl 16
        assert_eq!(enc_ldr_imm(9, 19, 16), 0xF940_0A69); // ldr x9, [x19, #16]
        assert_eq!(enc_str_imm(9, 19, 16), 0xF900_0A69); // str x9, [x19, #16]
        assert_eq!(enc_ldr_w_imm(10, 12, 0), 0xB940_018A); // ldr w10, [x12]
        assert_eq!(enc_ldr_reg(10, 20, 11), 0xF86B_6A8A); // ldr x10, [x20, x11]
        assert_eq!(enc_str_reg(10, 20, 11), 0xF82B_6A8A); // str x10, [x20, x11]
        assert_eq!(enc_ldrb_reg(10, 20, 11), 0x386B_6A8A); // ldrb w10, [x20, x11]
        assert_eq!(enc_strb_reg(10, 20, 11), 0x382B_6A8A); // strb w10, [x20, x11]
        assert_eq!(enc_b(2), 0x1400_0002); // b +8
        assert_eq!(enc_b(-1), 0x17FF_FFFF); // b -4
        assert_eq!(enc_b_cond(COND_HS, 2), 0x5400_0042); // b.hs +8
        assert_eq!(enc_b_cond(COND_LO, 2), 0x5400_0043); // b.lo +8
        assert_eq!(enc_cbz(22, 2), 0xB400_0056); // cbz x22, +8
        assert_eq!(enc_cbnz(22, 2), 0xB500_0056); // cbnz x22, +8
        assert_eq!(enc_br(10), 0xD61F_0140); // br x10
        assert_eq!(enc_ret(), 0xD65F_03C0); // ret
        assert_eq!(enc_stp_pre(29, 30, SP, -80), 0xA9BB_7BFD); // stp x29,x30,[sp,#-80]!
        assert_eq!(enc_stp_off(19, 20, SP, 16), 0xA901_53F3); // stp x19,x20,[sp,#16]
        assert_eq!(enc_ldp_off(19, 20, SP, 16), 0xA941_53F3); // ldp x19,x20,[sp,#16]
        assert_eq!(enc_ldp_post(29, 30, SP, 80), 0xA8C5_7BFD); // ldp x29,x30,[sp],#80
        assert_eq!(enc_add_reg_lsl(12, 26, 9, 2), 0x8B09_0B4C); // add x12,x26,x9,lsl#2
        assert_eq!(enc_sub_imm(22, 22, 1), 0xD100_06D6); // sub x22, x22, #1
    }

    #[test]
    fn patch_mov_imm64_rewrites_four_words() {
        let mut code = vec![
            enc_movz(25, 0, 0),
            enc_movk(25, 0, 1),
            enc_movk(25, 0, 2),
            enc_movk(25, 0, 3),
        ];
        patch_mov_imm64(&mut code, 0, 0x0000_AAAA_BBBB_CCCC);
        assert_eq!(code[0], enc_movz(25, 0xCCCC, 0));
        assert_eq!(code[1], enc_movk(25, 0xBBBB, 1));
        assert_eq!(code[2], enc_movk(25, 0xAAAA, 2));
        assert_eq!(code[3], enc_movk(25, 0x0000, 3));
    }

    #[test]
    fn emitter_prologue_and_blocks() {
        // addi r1, r0, 5 ; addi r2, r1, -3 ; halt
        let prog = [
            w(0x05, 1, 0, 0, 5),
            w(0x05, 2, 1, 0, -3),
            w(0xFF, 0, 0, 0, 0),
        ];
        let e = emit_program(&prog).expect("programa válido");
        // Prólogo: guardar frame y cargar x19/x20/x21 desde x0/x1/x2.
        assert_eq!(e.code[0], enc_stp_pre(29, 30, SP, -80));
        assert!(e.code.contains(&enc_mov_reg(X19, 0)));
        assert!(e.code.contains(&enc_mov_reg(X20, 1)));
        assert!(e.code.contains(&enc_mov_reg(X21, 2)));
        // Bloque 0: chequeo de pasos + ldr r0 + add #5 + str r1.
        let b0 = e.guest_start;
        assert_eq!(e.code[b0], enc_cbnz(X22, 2));
        assert_eq!(e.code[b0 + 2], enc_sub_imm(X22, X22, 1));
        assert_eq!(e.code[b0 + 3], enc_ldr_imm(X9, X19, 0));
        assert_eq!(e.code[b0 + 4], enc_add_imm(X11, X9, 5));
        assert_eq!(e.code[b0 + 5], enc_str_imm(X11, X19, 8));
        // Bloque 1: addi con imm negativo => sub.
        assert!(e.code.contains(&enc_sub_imm(X11, X9, 3)));
        // Tabla: 3 offsets crecientes, el primero 0.
        let table = &e.code[e.table_start..e.table_start + 3];
        assert_eq!(table[0], 0);
        assert!(table[1] > table[0] && table[2] > table[1]);
        assert_eq!(e.table_start + 3, e.code.len());
        // Epílogo termina en ret justo antes de la tabla.
        assert_eq!(e.code[e.table_start - 1], enc_ret());
    }

    #[test]
    fn emitter_rejects_unsupported() {
        assert!(emit_program(&[]).is_none());
        assert!(emit_program(&[w(0x30, 0, 0, 0, 1)]).is_none()); // Ecall
        assert!(emit_program(&[w(0x7E, 0, 0, 0, 0)]).is_none()); // desconocido
        assert!(emit_program(&[w(0x20, 0, 0, 0, 5)]).is_none()); // jmp fuera
        assert!(emit_program(&[w(0x20, 0, 0, 0, -2)]).is_none()); // jmp antes de 0
                                                                  // Salto a sí mismo y jal válido sí emiten.
        assert!(emit_program(&[w(0x20, 0, 0, 0, -1)]).is_some());
        assert!(emit_program(&[w(0x23, 31, 0, 0, 0), w(0xFF, 0, 0, 0, 0)]).is_some());
    }

    #[test]
    fn compile_rejects_ecall_and_empty_on_any_arch() {
        assert!(compile(&[]).is_none());
        assert!(compile(&[w(0x30, 0, 0, 0, 1), w(0xFF, 0, 0, 0, 0)]).is_none());
        #[cfg(not(target_arch = "aarch64"))]
        assert!(compile(&[w(0xFF, 0, 0, 0, 0)]).is_none());
    }

    // -- Ejecución real: solo en AArch64 (p. ej. el Uno Q) ----------------

    #[cfg(target_arch = "aarch64")]
    fn run_prog(prog: &[Word], mem: &mut [u8], max_steps: u64) -> (Result<u64, String>, [u64; 32]) {
        let jit = compile(prog).expect("compile");
        let mut regs = [0u64; 32];
        let out = jit.run(&mut regs, mem, max_steps);
        (out, regs)
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn native_arithmetic_and_loop() {
        // r1 = 5+4+3+2+1 con bucle: r2=5; loop: r1+=r2; r2-=1; jnz r2, loop; halt
        let prog = [
            w(0x05, 2, 0, 0, 5),  // addi r2, r0, 5
            w(0x01, 1, 1, 2, 0),  // loop: add r1, r1, r2
            w(0x05, 2, 2, 0, -1), // addi r2, r2, -1
            w(0x22, 0, 2, 0, -3), // jnz r2, loop
            w(0xFF, 0, 0, 0, 0),  // halt
        ];
        let (out, regs) = run_prog(&prog, &mut [0u8; 64], 1000);
        assert_eq!(out, Ok(1 + 5 * 3 + 1));
        assert_eq!(regs[1], 15);
        assert_eq!(regs[0], 0);
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn native_ops_memory_and_faults() {
        // r1=0x1234 vía shifts/or, store64/load64 no alineado, store8/load8,
        // slt, divu; luego halt.
        let prog = [
            w(0x05, 1, 0, 0, 0x12), // addi r1, r0, 0x12
            w(0x05, 2, 0, 0, 8),    // addi r2, r0, 8
            w(0x09, 1, 1, 2, 0),    // sll r1, r1, r2
            w(0x05, 3, 0, 0, 0x34), // addi r3, r0, 0x34
            w(0x07, 1, 1, 3, 0),    // or r1, r1, r3  => 0x1234
            w(0x11, 1, 0, 0, 3),    // store64 r1, 3(r0)  (no alineado)
            w(0x10, 4, 0, 0, 3),    // load64 r4, 3(r0)
            w(0x13, 3, 0, 0, 20),   // store8 r3, 20(r0)
            w(0x12, 5, 0, 0, 20),   // load8 r5, 20(r0)
            w(0x0B, 6, 3, 1, 0),    // slt r6, r3, r1 => 1
            w(0x04, 7, 1, 3, 0),    // divu r7, r1, r3
            w(0x0A, 8, 1, 2, 0),    // srl r8, r1, r2 => 0x12
            w(0xFF, 0, 0, 0, 0),
        ];
        let mut mem = [0u8; 64];
        let (out, regs) = run_prog(&prog, &mut mem, 1000);
        assert!(out.is_ok(), "{out:?}");
        assert_eq!(regs[4], 0x1234);
        assert_eq!(regs[5], 0x34);
        assert_eq!(regs[6], 1);
        assert_eq!(regs[7], 0x1234 / 0x34);
        assert_eq!(regs[8], 0x12);
        assert_eq!(&mem[3..11], &0x1234u64.to_le_bytes());

        // División por cero, acceso fuera de rango y límite de pasos.
        let (out, _) = run_prog(
            &[w(0x04, 1, 0, 0, 0), w(0xFF, 0, 0, 0, 0)],
            &mut [0u8; 8],
            10,
        );
        assert!(out.unwrap_err().contains("division by zero"));
        let (out, _) = run_prog(
            &[w(0x10, 1, 0, 0, 4), w(0xFF, 0, 0, 0, 0)],
            &mut [0u8; 8],
            10,
        );
        assert!(out.unwrap_err().contains("out of bounds"));
        let (out, _) = run_prog(&[w(0x20, 0, 0, 0, -1)], &mut [0u8; 8], 100);
        assert!(out.unwrap_err().contains("step limit"));
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn native_jal_and_jmpreg() {
        // jal r31, +1 (salta el addi); addi r1,r0,99; addi r1,r0,7;
        // jmpreg r31 -> vuelve tras el jal... r31=1, así que ejecuta el
        // addi 99 y luego el 7 y halt. Resultado r1=7.
        let prog = [
            w(0x23, 31, 0, 0, 2), // jal r31, 3 ; r31=1
            w(0x05, 1, 0, 0, 99), // addi r1, r0, 99
            w(0xFF, 0, 0, 0, 0),  // halt
            w(0x05, 1, 0, 0, 7),  // addi r1, r0, 7
            w(0x24, 0, 31, 0, 0), // jmpreg r31 -> pc=1
        ];
        let (out, regs) = run_prog(&prog, &mut [0u8; 8], 100);
        assert!(out.is_ok(), "{out:?}");
        assert_eq!(regs[1], 99);
        assert_eq!(regs[31], 1);

        // JmpReg fuera de rango = fault.
        let prog = [w(0x05, 1, 0, 0, 50), w(0x24, 0, 1, 0, 0)];
        let (out, _) = run_prog(&prog, &mut [0u8; 8], 100);
        assert!(out.unwrap_err().contains("pc out of bounds"));
    }
}
