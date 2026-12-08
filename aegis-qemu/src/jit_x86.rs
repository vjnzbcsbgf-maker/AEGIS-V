//! JIT x86-64 nativo, sin hipervisor y sin crates.
//!
//! Emite código máquina x86-64 propio a memoria anónima obtenida con
//! `mmap` de la libc del sistema (declarada `extern "C"`). La memoria se
//! mapea RW, se copia el código y se pasa a RX con `mprotect` (W^X: nunca
//! es escribible y ejecutable a la vez). `munmap` en `Drop`.
//!
//! Convención interna del código generado:
//! `rbx` = puntero a los 32 registros guest, `r12` = puntero a memoria
//! guest, `r13` = longitud de la memoria guest, `r14` = pasos restantes,
//! `r15` = `max_steps`, `rbp` = puntero donde escribir los pasos usados.
//! Los registros guest viven en memoria (apuntada por `rbx`); `rax/rcx/rdx`
//! son scratch. Cada instrucción guest empieza comprobando el contador de
//! pasos (`test r14,r14; jz limite; dec r14`), así que un bucle infinito
//! siempre termina en error de límite de pasos.
//!
//! Soportados: Nop, Add, Sub, Mul, DivU, Addi, And, Or, Xor, Sll, Srl,
//! Slt, Load64, Store64, Load8, Store8, Jmp, Jz, Jnz, Jal, JmpReg, Halt.
//! `Ecall` (y cualquier opcode desconocido) hace que `compile` devuelva
//! `None`: el programa entero se rechaza, nunca se compila parcialmente.
//! Antes de emitir nada se verifica el programa con `crate::verifier`.
//!
//! Semántica de fallos: división por cero, acceso fuera de rango (incluido
//! desbordamiento de la dirección) o `pc` fuera del programa devuelven
//! `Err`. La instrucción que falla cuenta como paso ejecutado. `Halt`
//! también cuenta como paso. `r0` se fuerza a 0 al entrar y las escrituras
//! a `r0` se descartan (pero un load a `r0` sigue comprobando el rango).
//!
//! En arquitecturas que no son x86_64, `compile` devuelve siempre `None`.

use crate::isa::Word;

/// Tope de instrucciones por programa JIT (evita código generado absurdo y
/// mantiene los saltos rel32 sobradamente dentro de rango).
const MAX_PROGRAM: usize = 1_000_000;

// Opcodes (SPEC.md).
const OP_NOP: u8 = 0x00;
const OP_ADD: u8 = 0x01;
const OP_SUB: u8 = 0x02;
const OP_MUL: u8 = 0x03;
const OP_DIVU: u8 = 0x04;
const OP_ADDI: u8 = 0x05;
const OP_AND: u8 = 0x06;
const OP_OR: u8 = 0x07;
const OP_XOR: u8 = 0x08;
const OP_SLL: u8 = 0x09;
const OP_SRL: u8 = 0x0A;
const OP_SLT: u8 = 0x0B;
const OP_LOAD64: u8 = 0x10;
const OP_STORE64: u8 = 0x11;
const OP_LOAD8: u8 = 0x12;
const OP_STORE8: u8 = 0x13;
const OP_JMP: u8 = 0x20;
const OP_JZ: u8 = 0x21;
const OP_JNZ: u8 = 0x22;
const OP_JAL: u8 = 0x23;
const OP_JMPREG: u8 = 0x24;
const OP_ECALL: u8 = 0x30;
const OP_HALT: u8 = 0xFF;

// Códigos de salida del código nativo (en eax).
const STATUS_HALTED: u32 = 0;
const STATUS_STEP_LIMIT: u32 = 1;
const STATUS_FAULT: u32 = 2;

/// Programa compilado a código nativo x86-64 en memoria ejecutable propia.
pub struct JitProgram {
    /// Dirección del mapeo (0 si nunca se construyó; no ocurre en x86_64).
    ptr: usize,
    /// Longitud del mapeo en bytes (redondeada a página).
    map_len: usize,
    /// Número de instrucciones guest compiladas.
    program_len: usize,
}

// El código es inmutable tras el mprotect a RX y `run` solo toca los
// buffers que recibe; compartir el programa entre hilos con buffers
// distintos es seguro.
unsafe impl Send for JitProgram {}
unsafe impl Sync for JitProgram {}

impl Drop for JitProgram {
    fn drop(&mut self) {
        #[cfg(target_arch = "x86_64")]
        if self.ptr != 0 {
            // SAFETY: ptr/map_len vienen de nuestro mmap y Drop corre una vez.
            unsafe {
                libc::munmap(self.ptr as *mut core::ffi::c_void, self.map_len);
            }
        }
    }
}

/// Compila `program` a código nativo. `None` si no estamos en x86_64, si la
/// verificación falla, si hay un `Ecall`/opcode no soportado, si un salto
/// sale del programa o si `mmap`/`mprotect` fallan.
pub fn compile(program: &[Word]) -> Option<JitProgram> {
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = program;
        None
    }
    #[cfg(target_arch = "x86_64")]
    {
        compile_x86_64(program)
    }
}

impl JitProgram {
    /// Número de instrucciones guest del programa compilado.
    pub fn program_len(&self) -> usize {
        self.program_len
    }

    /// Ejecuta el programa sobre `regs`/`mem` con un máximo de `max_steps`
    /// instrucciones. Devuelve los pasos ejecutados (incluido el `Halt`).
    /// `Err` en límite de pasos o en fallo guest (división por cero,
    /// acceso fuera de rango, `pc` inválido); el mensaje incluye los pasos
    /// consumidos hasta ese punto.
    pub fn run(&self, regs: &mut [u64; 32], mem: &mut [u8], max_steps: u64) -> Result<u64, String> {
        #[cfg(not(target_arch = "x86_64"))]
        {
            let _ = (regs, mem, max_steps);
            Err("JIT x86-64 no disponible en esta arquitectura".to_string())
        }
        #[cfg(target_arch = "x86_64")]
        {
            if self.ptr == 0 {
                return Err("programa JIT vacío".to_string());
            }
            regs[0] = 0;
            let mut steps: u64 = 0;
            // SAFETY: ptr apunta a código RX generado por nosotros con esta
            // firma exacta; regs/mem son válidos durante la llamada y el
            // código generado solo accede a regs[0..32] y a mem tras
            // comprobar el rango contra mem.len(). El contador de pasos
            // garantiza terminación.
            let status = unsafe {
                let f: unsafe extern "C" fn(*mut u64, *mut u8, u64, u64, *mut u64) -> u32 =
                    core::mem::transmute(self.ptr);
                f(
                    regs.as_mut_ptr(),
                    mem.as_mut_ptr(),
                    mem.len() as u64,
                    max_steps,
                    &mut steps as *mut u64,
                )
            };
            regs[0] = 0;
            match status {
                STATUS_HALTED => Ok(steps),
                STATUS_STEP_LIMIT => Err(format!("límite de pasos alcanzado ({steps} pasos)")),
                STATUS_FAULT => Err(format!(
                    "fallo guest: división por cero, acceso fuera de rango \
                     o pc inválido (tras {steps} pasos)"
                )),
                other => Err(format!("estado JIT desconocido: {other}")),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Emisor x86-64
// ---------------------------------------------------------------------------

#[cfg(target_arch = "x86_64")]
#[derive(Clone, Copy)]
enum Target {
    /// Inicio (chequeo de pasos) de la instrucción guest `pc`.
    Pc(usize),
    Halt,
    Fault,
    StepLimit,
}

#[cfg(target_arch = "x86_64")]
struct Emitter {
    code: Vec<u8>,
    /// (posición del campo rel32, destino) a parchear al final.
    fixups: Vec<(usize, Target)>,
    /// Posiciones de tablas de salto de JmpReg (entradas i32 relativas al
    /// inicio de la tabla).
    jump_tables: Vec<usize>,
}

#[cfg(target_arch = "x86_64")]
impl Emitter {
    fn new() -> Self {
        Emitter {
            code: Vec::new(),
            fixups: Vec::new(),
            jump_tables: Vec::new(),
        }
    }

    fn bytes(&mut self, b: &[u8]) {
        self.code.extend_from_slice(b);
    }

    fn imm32(&mut self, v: i32) {
        self.code.extend_from_slice(&v.to_le_bytes());
    }

    /// Salto rel32 con opcode ya emitido; deja hueco y registra el fixup.
    fn rel32(&mut self, target: Target) {
        let pos = self.code.len();
        self.code.extend_from_slice(&[0, 0, 0, 0]);
        self.fixups.push((pos, target));
    }

    fn jmp(&mut self, target: Target) {
        self.bytes(&[0xE9]);
        self.rel32(target);
    }

    /// Salto condicional rel32; `cc` es el segundo byte de 0F 8x.
    fn jcc(&mut self, cc: u8, target: Target) {
        self.bytes(&[0x0F, cc]);
        self.rel32(target);
    }

    // mov rax, [rbx + reg*8]
    fn load_rax(&mut self, reg: u8) {
        self.bytes(&[0x48, 0x8B, 0x83]);
        self.imm32(reg as i32 * 8);
    }

    // mov rcx, [rbx + reg*8]
    fn load_rcx(&mut self, reg: u8) {
        self.bytes(&[0x48, 0x8B, 0x8B]);
        self.imm32(reg as i32 * 8);
    }

    // mov [rbx + reg*8], rax ; escrituras a r0 ignoradas
    fn store_rax(&mut self, reg: u8) {
        if reg == 0 {
            return;
        }
        self.bytes(&[0x48, 0x89, 0x83]);
        self.imm32(reg as i32 * 8);
    }

    /// rax = regs[rs1] + imm, con fallo si la suma desborda (unsigned).
    fn compute_addr(&mut self, rs1: u8, imm: i32) {
        self.load_rax(rs1);
        if imm != 0 {
            self.bytes(&[0x48, 0x81, 0xC0]); // add rax, imm32
            self.imm32(imm);
            if imm > 0 {
                self.jcc(0x82, Target::Fault); // jc: desbordó por arriba
            } else {
                self.jcc(0x83, Target::Fault); // jnc: desbordó por abajo
            }
        }
    }

    /// Fallo si rax (dirección) no permite acceder `size` bytes en mem.
    fn bounds_check(&mut self, size: u64) {
        if size == 1 {
            self.bytes(&[0x4C, 0x39, 0xE8]); // cmp rax, r13
            self.jcc(0x83, Target::Fault); // jae
        } else {
            // rcx = len - size; si len < size hay borrow -> fallo.
            self.bytes(&[0x4C, 0x89, 0xE9]); // mov rcx, r13
            self.bytes(&[0x48, 0x83, 0xE9, size as u8]); // sub rcx, size
            self.jcc(0x82, Target::Fault); // jc
            self.bytes(&[0x48, 0x39, 0xC8]); // cmp rax, rcx
            self.jcc(0x87, Target::Fault); // ja
        }
    }
}

#[cfg(target_arch = "x86_64")]
fn compile_x86_64(program: &[Word]) -> Option<JitProgram> {
    if program.is_empty() || program.len() > MAX_PROGRAM {
        return None;
    }
    // Seguridad: nunca compilar bytecode no verificado.
    crate::verifier::verify_only(program).ok()?;

    let n = program.len();
    let mut e = Emitter::new();

    // Prólogo: guardar callee-saved y cargar la convención interna.
    e.bytes(&[0x55]); // push rbp
    e.bytes(&[0x53]); // push rbx
    e.bytes(&[0x41, 0x54]); // push r12
    e.bytes(&[0x41, 0x55]); // push r13
    e.bytes(&[0x41, 0x56]); // push r14
    e.bytes(&[0x41, 0x57]); // push r15
    e.bytes(&[0x48, 0x89, 0xFB]); // mov rbx, rdi  (regs)
    e.bytes(&[0x49, 0x89, 0xF4]); // mov r12, rsi  (mem)
    e.bytes(&[0x49, 0x89, 0xD5]); // mov r13, rdx  (mem len)
    e.bytes(&[0x49, 0x89, 0xCE]); // mov r14, rcx  (pasos restantes)
    e.bytes(&[0x49, 0x89, 0xCF]); // mov r15, rcx  (max_steps)
    e.bytes(&[0x4C, 0x89, 0xC5]); // mov rbp, r8   (out pasos)

    let mut instr_offsets: Vec<usize> = Vec::with_capacity(n);

    for (pc, &word) in program.iter().enumerate() {
        instr_offsets.push(e.code.len());
        // Contador de pasos antes de cada instrucción.
        e.bytes(&[0x4D, 0x85, 0xF6]); // test r14, r14
        e.jcc(0x84, Target::StepLimit); // jz
        e.bytes(&[0x49, 0xFF, 0xCE]); // dec r14

        let opcode = (word >> 24) as u8;
        let rd = ((word >> 19) & 0x1F) as u8;
        let rs1 = ((word >> 14) & 0x1F) as u8;
        let rs2 = ((word >> 9) & 0x1F) as u8;
        // imm9 con signo.
        let imm = (((word & 0x1FF) as i32) << 23) >> 23;

        // Destino de salto relativo; fuera de [0, n) -> no compilable
        // (el verificador ya debería haberlo rechazado; defensa extra).
        let branch_target = |imm: i32| -> Option<Target> {
            let t = pc as i64 + 1 + imm as i64;
            if t >= 0 && (t as usize) < n {
                Some(Target::Pc(t as usize))
            } else {
                None
            }
        };

        match opcode {
            OP_NOP => {}
            OP_ADD | OP_SUB | OP_MUL | OP_AND | OP_OR | OP_XOR => {
                e.load_rax(rs1);
                e.load_rcx(rs2);
                match opcode {
                    OP_ADD => e.bytes(&[0x48, 0x01, 0xC8]),       // add rax, rcx
                    OP_SUB => e.bytes(&[0x48, 0x29, 0xC8]),       // sub rax, rcx
                    OP_MUL => e.bytes(&[0x48, 0x0F, 0xAF, 0xC1]), // imul rax, rcx
                    OP_AND => e.bytes(&[0x48, 0x21, 0xC8]),       // and rax, rcx
                    OP_OR => e.bytes(&[0x48, 0x09, 0xC8]),        // or rax, rcx
                    _ => e.bytes(&[0x48, 0x31, 0xC8]),            // xor rax, rcx
                }
                e.store_rax(rd);
            }
            OP_DIVU => {
                e.load_rax(rs1);
                e.load_rcx(rs2);
                e.bytes(&[0x48, 0x85, 0xC9]); // test rcx, rcx
                e.jcc(0x84, Target::Fault); // jz -> división por cero
                e.bytes(&[0x31, 0xD2]); // xor edx, edx
                e.bytes(&[0x48, 0xF7, 0xF1]); // div rcx
                e.store_rax(rd);
            }
            OP_ADDI => {
                e.load_rax(rs1);
                e.bytes(&[0x48, 0x81, 0xC0]); // add rax, imm32
                e.imm32(imm);
                e.store_rax(rd);
            }
            OP_SLL | OP_SRL => {
                e.load_rax(rs1);
                e.load_rcx(rs2);
                // El hardware enmascara cl a 6 bits: desplazamiento & 63.
                if opcode == OP_SLL {
                    e.bytes(&[0x48, 0xD3, 0xE0]); // shl rax, cl
                } else {
                    e.bytes(&[0x48, 0xD3, 0xE8]); // shr rax, cl
                }
                e.store_rax(rd);
            }
            OP_SLT => {
                e.load_rax(rs1);
                e.bytes(&[0x48, 0x3B, 0x83]); // cmp rax, [rbx + rs2*8]
                e.imm32(rs2 as i32 * 8);
                e.bytes(&[0x0F, 0x92, 0xC0]); // setb al (unsigned <)
                e.bytes(&[0x48, 0x0F, 0xB6, 0xC0]); // movzx rax, al
                e.store_rax(rd);
            }
            OP_LOAD64 => {
                e.compute_addr(rs1, imm);
                e.bounds_check(8);
                e.bytes(&[0x49, 0x8B, 0x04, 0x04]); // mov rax, [r12 + rax]
                e.store_rax(rd);
            }
            OP_STORE64 => {
                // rd = registro con el valor, rs1 = base (SPEC).
                e.compute_addr(rs1, imm);
                e.bounds_check(8);
                e.load_rcx(rd);
                e.bytes(&[0x49, 0x89, 0x0C, 0x04]); // mov [r12 + rax], rcx
            }
            OP_LOAD8 => {
                e.compute_addr(rs1, imm);
                e.bounds_check(1);
                e.bytes(&[0x49, 0x0F, 0xB6, 0x04, 0x04]); // movzx rax, byte [r12 + rax]
                e.store_rax(rd);
            }
            OP_STORE8 => {
                e.compute_addr(rs1, imm);
                e.bounds_check(1);
                e.load_rcx(rd);
                e.bytes(&[0x41, 0x88, 0x0C, 0x04]); // mov [r12 + rax], cl
            }
            OP_JMP => {
                e.jmp(branch_target(imm)?);
            }
            OP_JZ | OP_JNZ => {
                e.bytes(&[0x48, 0x83, 0xBB]); // cmp qword [rbx + rs1*8], 0
                e.imm32(rs1 as i32 * 8);
                e.bytes(&[0x00]);
                e.jcc(
                    if opcode == OP_JZ { 0x84 } else { 0x85 },
                    branch_target(imm)?,
                );
            }
            OP_JAL => {
                if rd != 0 {
                    e.bytes(&[0x48, 0xC7, 0xC0]); // mov rax, pc+1
                    e.imm32((pc + 1) as i32);
                    e.store_rax(rd);
                }
                e.jmp(branch_target(imm)?);
            }
            OP_JMPREG => {
                e.load_rax(rs1);
                e.bytes(&[0x48, 0x3D]); // cmp rax, n
                e.imm32(n as i32);
                e.jcc(0x83, Target::Fault); // jae -> pc inválido
                                            // lea rcx, [rip + tabla]
                e.bytes(&[0x48, 0x8D, 0x0D]);
                let lea_disp_pos = e.code.len();
                e.code.extend_from_slice(&[0, 0, 0, 0]);
                // movsxd rdx, dword [rcx + rax*4]
                e.bytes(&[0x48, 0x63, 0x14, 0x81]);
                e.bytes(&[0x48, 0x01, 0xD1]); // add rcx, rdx
                e.bytes(&[0xFF, 0xE1]); // jmp rcx
                                        // Tabla de offsets i32 relativos a su propio inicio.
                                        // Inalcanzable por caída: el jmp anterior es incondicional.
                let table_pos = e.code.len();
                let disp = table_pos as i64 - (lea_disp_pos as i64 + 4);
                e.code[lea_disp_pos..lea_disp_pos + 4]
                    .copy_from_slice(&(disp as i32).to_le_bytes());
                e.jump_tables.push(table_pos);
                e.code.resize(table_pos + n * 4, 0);
            }
            OP_HALT => {
                e.jmp(Target::Halt);
            }
            OP_ECALL => return None, // sin E/S en el JIT: no soportado
            _ => return None,        // opcode desconocido
        }
    }

    // Caer más allá de la última instrucción es un fallo.
    e.jmp(Target::Fault);

    // Salidas: eax = estado, luego epílogo común.
    let halt_off = e.code.len();
    e.bytes(&[0xB8]);
    e.imm32(STATUS_HALTED as i32); // mov eax, 0
    e.jmp(Target::Pc(usize::MAX)); // marcador: epílogo (se resuelve abajo)
    let limit_off = e.code.len();
    e.bytes(&[0xB8]);
    e.imm32(STATUS_STEP_LIMIT as i32);
    e.jmp(Target::Pc(usize::MAX));
    let fault_off = e.code.len();
    e.bytes(&[0xB8]);
    e.imm32(STATUS_FAULT as i32);
    // Epílogo.
    let epilogue_off = e.code.len();
    e.bytes(&[0x4C, 0x89, 0xF9]); // mov rcx, r15
    e.bytes(&[0x4C, 0x29, 0xF1]); // sub rcx, r14  (pasos = máx - restantes)
    e.bytes(&[0x48, 0x89, 0x4D, 0x00]); // mov [rbp], rcx
    e.bytes(&[0x41, 0x5F]); // pop r15
    e.bytes(&[0x41, 0x5E]); // pop r14
    e.bytes(&[0x41, 0x5D]); // pop r13
    e.bytes(&[0x41, 0x5C]); // pop r12
    e.bytes(&[0x5B]); // pop rbx
    e.bytes(&[0x5D]); // pop rbp
    e.bytes(&[0xC3]); // ret

    // Parchear saltos rel32.
    for (pos, target) in &e.fixups {
        let dest = match target {
            Target::Pc(usize::MAX) => epilogue_off,
            Target::Pc(pc) => instr_offsets[*pc],
            Target::Halt => halt_off,
            Target::Fault => fault_off,
            Target::StepLimit => limit_off,
        };
        let rel = dest as i64 - (*pos as i64 + 4);
        let rel = i32::try_from(rel).ok()?;
        e.code[*pos..*pos + 4].copy_from_slice(&rel.to_le_bytes());
    }
    // Parchear tablas de JmpReg.
    for &table_pos in &e.jump_tables {
        for (i, &off) in instr_offsets.iter().enumerate() {
            let rel = off as i64 - table_pos as i64;
            let rel = i32::try_from(rel).ok()?;
            let at = table_pos + i * 4;
            e.code[at..at + 4].copy_from_slice(&rel.to_le_bytes());
        }
    }

    // Memoria ejecutable propia: mmap RW -> copiar -> mprotect RX.
    let page = 4096usize;
    let map_len = e.code.len().div_ceil(page) * page;
    // SAFETY: llamada mmap anónima estándar; se comprueba MAP_FAILED.
    let ptr = unsafe {
        libc::mmap(
            core::ptr::null_mut(),
            map_len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        )
    };
    if ptr.is_null() || ptr as isize == -1 {
        return None;
    }
    // SAFETY: ptr es un mapeo RW de map_len >= code.len() bytes.
    unsafe {
        core::ptr::copy_nonoverlapping(e.code.as_ptr(), ptr as *mut u8, e.code.len());
        if libc::mprotect(ptr, map_len, libc::PROT_READ | libc::PROT_EXEC) != 0 {
            libc::munmap(ptr, map_len);
            return None;
        }
    }
    // x86-64 tiene icache coherente: no hace falta flush.

    Some(JitProgram {
        ptr: ptr as usize,
        map_len,
        program_len: n,
    })
}

/// Declaraciones de la libc del sistema (sin crates). Solo se usan en
/// x86_64; en otras arquitecturas `compile` devuelve `None` sin tocarlas.
#[cfg(target_arch = "x86_64")]
mod libc {
    use core::ffi::c_void;

    pub const PROT_READ: i32 = 1;
    pub const PROT_WRITE: i32 = 2;
    pub const PROT_EXEC: i32 = 4;
    pub const MAP_PRIVATE: i32 = 0x02;
    #[cfg(target_os = "macos")]
    pub const MAP_ANONYMOUS: i32 = 0x1000;
    #[cfg(not(target_os = "macos"))]
    pub const MAP_ANONYMOUS: i32 = 0x20;

    extern "C" {
        pub fn mmap(
            addr: *mut c_void,
            len: usize,
            prot: i32,
            flags: i32,
            fd: i32,
            offset: i64,
        ) -> *mut c_void;
        pub fn mprotect(addr: *mut c_void, len: usize, prot: i32) -> i32;
        pub fn munmap(addr: *mut c_void, len: usize) -> i32;
    }
}

#[cfg(all(test, target_arch = "x86_64"))]
mod tests {
    use super::*;

    fn enc(op: u8, rd: u8, rs1: u8, rs2: u8, imm: i32) -> Word {
        ((op as u32) << 24)
            | ((rd as u32) << 19)
            | ((rs1 as u32) << 14)
            | ((rs2 as u32) << 9)
            | ((imm as u32) & 0x1FF)
    }

    fn run_ok(program: &[Word], mem_len: usize) -> ([u64; 32], Vec<u8>, u64) {
        let jit = compile(program).expect("debe compilar");
        let mut regs = [0u64; 32];
        let mut mem = vec![0u8; mem_len];
        let steps = jit
            .run(&mut regs, &mut mem, 1_000_000)
            .expect("debe terminar");
        (regs, mem, steps)
    }

    #[test]
    fn suma_en_bucle() {
        // r1 = 5; r2 = 0; bucle: r2 += r1; r1 -= 1; jnz r1, bucle; halt
        let prog = [
            enc(OP_ADDI, 1, 0, 0, 5),
            enc(OP_ADDI, 2, 0, 0, 0),
            enc(OP_ADD, 2, 2, 1, 0),
            enc(OP_ADDI, 1, 1, 0, -1),
            enc(OP_JNZ, 0, 1, 0, -3), // pc4 -> 2
            enc(OP_HALT, 0, 0, 0, 0),
        ];
        let (regs, _, steps) = run_ok(&prog, 64);
        assert_eq!(regs[2], 15);
        assert_eq!(regs[1], 0);
        assert_eq!(steps, 2 + 5 * 3 + 1);
    }

    #[test]
    fn aritmetica_y_logica() {
        let prog = [
            enc(OP_ADDI, 1, 0, 0, 100),
            enc(OP_ADDI, 2, 0, 0, 7),
            enc(OP_SUB, 3, 1, 2, 0),  // 93
            enc(OP_MUL, 4, 3, 2, 0),  // 651
            enc(OP_DIVU, 5, 4, 2, 0), // 93
            enc(OP_AND, 6, 1, 2, 0),  // 4
            enc(OP_OR, 7, 1, 2, 0),   // 103
            enc(OP_XOR, 8, 1, 2, 0),  // 99
            enc(OP_SLL, 9, 2, 2, 0),  // 7 << 7 = 896
            enc(OP_SRL, 10, 9, 2, 0), // 896 >> 7 = 7
            enc(OP_SLT, 11, 2, 1, 0), // 1
            enc(OP_SLT, 12, 1, 2, 0), // 0
            enc(OP_ADDI, 13, 0, 0, -1),
            enc(OP_SLT, 14, 13, 1, 0), // MAX < 100 unsigned = 0
            enc(OP_HALT, 0, 0, 0, 0),
        ];
        let (regs, _, _) = run_ok(&prog, 64);
        assert_eq!(
            &regs[3..15],
            &[93, 651, 93, 4, 103, 99, 896, 7, 1, 0, u64::MAX, 0]
        );
    }

    #[test]
    fn shift_enmascara_63() {
        // r2 = 65 -> desplazamiento efectivo 1
        let prog = [
            enc(OP_ADDI, 1, 0, 0, 3),
            enc(OP_ADDI, 2, 0, 0, 65),
            enc(OP_SLL, 3, 1, 2, 0),
            enc(OP_HALT, 0, 0, 0, 0),
        ];
        let (regs, _, _) = run_ok(&prog, 64);
        assert_eq!(regs[3], 6);
    }

    #[test]
    fn load_store_64_y_8_sin_alinear() {
        let prog = [
            enc(OP_ADDI, 1, 0, 0, 16),   // base
            enc(OP_ADDI, 2, 0, 0, -1),   // valor MAX
            enc(OP_STORE64, 2, 1, 0, 3), // mem[19..27] = MAX (sin alinear)
            enc(OP_LOAD64, 3, 1, 0, 3),
            enc(OP_STORE8, 2, 1, 0, 0), // mem[16] = 0xFF
            enc(OP_LOAD8, 4, 1, 0, 0),
            enc(OP_LOAD8, 5, 1, 0, 1), // 0
            enc(OP_HALT, 0, 0, 0, 0),
        ];
        let (regs, mem, _) = run_ok(&prog, 64);
        assert_eq!(regs[3], u64::MAX);
        assert_eq!(regs[4], 0xFF);
        assert_eq!(regs[5], 0);
        assert_eq!(mem[16], 0xFF);
        assert_eq!(&mem[19..27], &[0xFF; 8]);
    }

    #[test]
    fn jal_y_jmpreg() {
        // 0: jal r31, +1 -> r31=1, pc=2 ; 1: halt (retorno) ;
        // 2: addi r1, r0, 42 ; 3: jmpreg r31 -> pc=1 ; halt
        let prog = [
            enc(OP_JAL, 31, 0, 0, 1),
            enc(OP_HALT, 0, 0, 0, 0),
            enc(OP_ADDI, 1, 0, 0, 42),
            enc(OP_JMPREG, 0, 31, 0, 0),
        ];
        let (regs, _, steps) = run_ok(&prog, 64);
        assert_eq!(regs[1], 42);
        assert_eq!(regs[31], 1);
        assert_eq!(steps, 4);
    }

    #[test]
    fn jmp_y_jz() {
        let prog = [
            enc(OP_JMP, 0, 0, 0, 1),   // -> 2
            enc(OP_ADDI, 1, 0, 0, 99), // saltada
            enc(OP_JZ, 0, 1, 0, 1),    // r1=0 -> 4
            enc(OP_ADDI, 1, 0, 0, 99), // saltada
            enc(OP_ADDI, 1, 0, 0, 7),
            enc(OP_HALT, 0, 0, 0, 0),
        ];
        let (regs, _, _) = run_ok(&prog, 64);
        assert_eq!(regs[1], 7);
    }

    #[test]
    fn r0_siempre_cero() {
        let prog = [
            enc(OP_ADDI, 0, 0, 0, 5), // ignorada
            enc(OP_ADDI, 1, 0, 0, 1),
            enc(OP_HALT, 0, 0, 0, 0),
        ];
        let jit = compile(&prog).unwrap();
        let mut regs = [0u64; 32];
        regs[0] = 12345; // basura de entrada: se fuerza a 0
        let mut mem = vec![0u8; 8];
        jit.run(&mut regs, &mut mem, 100).unwrap();
        assert_eq!(regs[0], 0);
        assert_eq!(regs[1], 1);
    }

    #[test]
    fn ecall_no_compila() {
        let prog = [enc(OP_ECALL, 0, 0, 0, 1), enc(OP_HALT, 0, 0, 0, 0)];
        assert!(compile(&prog).is_none());
    }

    #[test]
    fn limite_de_pasos() {
        let prog = [enc(OP_JMP, 0, 0, 0, -1)]; // bucle infinito en pc 0
        let jit = compile(&prog).unwrap();
        let mut regs = [0u64; 32];
        let mut mem = vec![0u8; 8];
        let err = jit.run(&mut regs, &mut mem, 1000).unwrap_err();
        assert!(err.contains("1000"), "{err}");
        // max_steps = 0: ni una instrucción.
        assert!(jit.run(&mut regs, &mut mem, 0).is_err());
    }

    #[test]
    fn fallos() {
        // División por cero.
        let prog = [
            enc(OP_ADDI, 1, 0, 0, 1),
            enc(OP_DIVU, 2, 1, 0, 0),
            enc(OP_HALT, 0, 0, 0, 0),
        ];
        let jit = compile(&prog).unwrap();
        let (mut regs, mut mem) = ([0u64; 32], vec![0u8; 64]);
        assert!(jit.run(&mut regs, &mut mem, 100).is_err());

        // Load64 fuera de rango (64 bytes de memoria, addr 60 -> 60+8 > 64).
        let prog = [
            enc(OP_ADDI, 1, 0, 0, 60),
            enc(OP_LOAD64, 2, 1, 0, 0),
            enc(OP_HALT, 0, 0, 0, 0),
        ];
        let jit = compile(&prog).unwrap();
        assert!(jit.run(&mut regs, &mut mem, 100).is_err());

        // Dirección que desborda: base = MAX, imm = +1.
        let prog = [
            enc(OP_ADDI, 1, 0, 0, -1),
            enc(OP_LOAD8, 2, 1, 0, 1),
            enc(OP_HALT, 0, 0, 0, 0),
        ];
        let jit = compile(&prog).unwrap();
        assert!(jit.run(&mut regs, &mut mem, 100).is_err());

        // JmpReg fuera del programa.
        let prog = [
            enc(OP_ADDI, 1, 0, 0, 99),
            enc(OP_JMPREG, 0, 1, 0, 0),
            enc(OP_HALT, 0, 0, 0, 0),
        ];
        let jit = compile(&prog).unwrap();
        assert!(jit.run(&mut regs, &mut mem, 100).is_err());
    }

    #[test]
    fn programa_vacio_o_salto_fuera() {
        assert!(compile(&[]).is_none());
        // Salto fuera de rango: el verificador lo rechaza.
        assert!(compile(&[enc(OP_JMP, 0, 0, 0, 10)]).is_none());
    }
}
