//! Intérprete principal de AEGIS-QEMU.
//!
//! Semántica según `SPEC.md`:
//! - `r0` siempre vale 0: las escrituras a `r0` se ignoran.
//! - Aritmética `u64` con wrapping; `DivU` por cero es fault.
//! - `Load64`/`Store64`/`Load8`/`Store8`: `addr = regs[rs1] + imm`
//!   (con signo), 8/1 bytes little-endian, sin exigir alineación;
//!   fuera de rango es fault. En los stores, el campo `rd` nombra el
//!   registro cuyo valor se almacena y `rs1` es la base.
//! - Saltos relativos: `pc = pc + 1 + imm` (`Jal` además guarda
//!   `rd = pc + 1`, índice de instrucción). `JmpReg`: `pc = regs[rs1]`.
//! - `Ecall imm` se delega entero en [`Devices::ecall`] pasándole
//!   `&mem.data` (firma final de `devices.rs`, ajuste documentado allí
//!   respecto a la SPEC para que `puts` pueda leer la memoria guest).
//! - Cada instrucción ejecutada (incluidas `Halt`, `Ecall` de salida y
//!   la que produce fault) incrementa `steps` y hace tick del timer
//!   antes de ejecutarse, así el primer `ecall 4` (ticks) lee 1.
//!   Un `pc` fuera del programa es fault sin contar paso ni tick.
//! - `Halt`/salida/fault dejan `pc` en la instrucción correspondiente,
//!   de modo que repetir `step()` repite el mismo `Outcome`.
//!
//! Rendimiento: `Vm` tiene exactamente los campos de la SPEC (otros
//! módulos lo construyen con literal y reescriben `program` al resetear),
//! así que no hay caché de predecodificación: cada paso decodifica con
//! `isa::decode` (extracción de bits, sin asignar; solo los faults
//! construyen su `String`). La vía predecodificada de benchmark es
//! `threaded::run_fast`.

use crate::devices::Devices;
use crate::isa::{decode, Opcode, Word};
use crate::memory::GuestMemory;
use crate::verifier::{verify_only, VerifyError};

/// Resultado terminal de la ejecución (o de agotar el presupuesto).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Instrucción `Halt`.
    Halted,
    /// `ecall 3` (exit) con el código que había en `r11`.
    Exited(u64),
    /// `run` agotó `max_steps` sin terminar.
    StepLimit,
    /// Error de ejecución (sin panic): mensaje descriptivo.
    Fault(String),
}

/// Máquina virtual: registros, memoria guest, dispositivos y programa.
pub struct Vm {
    pub regs: [u64; 32],
    pub pc: usize,
    pub mem: GuestMemory,
    pub devices: Devices,
    pub program: Vec<Word>,
    pub steps: u64,
}

impl Vm {
    /// Verifica `program`, crea una memoria guest de `mem_bytes` y copia
    /// el programa (little-endian) en el offset 0 de esa memoria.
    ///
    /// Falla si el programa no verifica o si no cabe en la memoria.
    pub fn new(program: Vec<Word>, mem_bytes: usize) -> Result<Vm, String> {
        verify_only(&program).map_err(|e| match e {
            VerifyError::Empty => "verify: programa vacío".to_string(),
            VerifyError::Decode { index } => {
                format!("verify: instrucción no decodificable en índice {index}")
            }
            VerifyError::UnusedFields { index } => {
                format!("verify: campos sin uso no nulos en índice {index}")
            }
            VerifyError::BranchOutOfBounds { index, target } => {
                format!("verify: salto fuera de rango en índice {index} (destino {target})")
            }
        })?;

        let needed = program
            .len()
            .checked_mul(4)
            .ok_or_else(|| "programa demasiado grande".to_string())?;
        if needed > mem_bytes {
            return Err(format!(
                "programa de {needed} bytes no cabe en memoria guest de {mem_bytes} bytes"
            ));
        }

        let mut mem = GuestMemory::new(mem_bytes);
        if mem.data.len() < needed {
            return Err(format!(
                "memoria guest de {} bytes, se necesitan {needed}",
                mem.data.len()
            ));
        }
        for (i, word) in program.iter().enumerate() {
            mem.data[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
        }

        Ok(Vm {
            regs: [0; 32],
            pc: 0,
            mem,
            devices: Devices::new(),
            program,
            steps: 0,
        })
    }

    /// Como `new`, pero la imagen lleva datos tras el código: solo se
    /// verifican las primeras `code_len` palabras; toda la imagen se copia
    /// a memoria guest. Los saltos deben caer dentro del código.
    pub fn new_image(program: Vec<Word>, code_len: usize, mem_bytes: usize) -> Result<Vm, String> {
        if code_len == 0 || code_len > program.len() {
            return Err("code_len fuera de rango".to_string());
        }
        verify_only(&program[..code_len]).map_err(|e| format!("verify: {e:?}"))?;
        let needed = program.len() * 4;
        if needed > mem_bytes {
            return Err(format!("imagen de {needed} bytes no cabe en {mem_bytes}"));
        }
        let mut mem = GuestMemory::new(mem_bytes);
        for (i, word) in program.iter().enumerate() {
            mem.data[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
        }
        // El programa ejecutable es solo el prefijo de código.
        let mut program = program;
        program.truncate(code_len);
        Ok(Vm {
            regs: [0; 32],
            pc: 0,
            mem,
            devices: Devices::new(),
            program,
            steps: 0,
        })
    }

    /// Ejecuta como máximo `max_steps` instrucciones.
    ///
    /// Devuelve el `Outcome` terminal en cuanto se produce, o
    /// [`Outcome::StepLimit`] si se agota el presupuesto (con
    /// `max_steps == 0` no se ejecuta nada).
    pub fn run(&mut self, max_steps: u64) -> Outcome {
        for _ in 0..max_steps {
            if let Some(outcome) = self.step_inner() {
                return outcome;
            }
        }
        Outcome::StepLimit
    }

    /// Ejecuta una instrucción. `None` = seguir; `Some(outcome)` =
    /// la máquina terminó (halt, exit o fault) en esta instrucción.
    pub fn step(&mut self) -> Option<Outcome> {
        self.step_inner()
    }

    #[inline(always)]
    fn step_inner(&mut self) -> Option<Outcome> {
        // r0 siempre 0, también si algo externo lo tocó entre pasos.
        self.regs[0] = 0;

        let pc = self.pc;
        let Some(&word) = self.program.get(pc) else {
            return Some(Outcome::Fault(format!(
                "pc fuera del programa: {pc} ({} instrucciones)",
                self.program.len()
            )));
        };

        self.steps = self.steps.wrapping_add(1);
        self.devices.timer.tick(1);

        // Un programa construido/mutado sin verificar puede contener un
        // opcode inválido: fault, nunca panic.
        let Ok(decoded) = decode(word) else {
            return Some(fault(pc, "instrucción no decodificable"));
        };
        let rd = decoded.rd as usize;
        let rs1 = decoded.rs1 as usize;
        let rs2 = decoded.rs2 as usize;
        let imm = decoded.imm;
        let opcode = decoded.opcode;

        // Valor a escribir en rd (si la instrucción escribe) y próximo pc.
        // Se lee todo antes de escribir: rd puede coincidir con rs1/rs2.
        let mut write: Option<u64> = None;
        let mut next_pc = pc + 1;

        match &opcode {
            Opcode::Nop => {}
            Opcode::Add => {
                write = Some(self.regs[rs1].wrapping_add(self.regs[rs2]));
            }
            Opcode::Sub => {
                write = Some(self.regs[rs1].wrapping_sub(self.regs[rs2]));
            }
            Opcode::Mul => {
                write = Some(self.regs[rs1].wrapping_mul(self.regs[rs2]));
            }
            Opcode::DivU => {
                let divisor = self.regs[rs2];
                if divisor == 0 {
                    return Some(fault(pc, "división por cero (DivU)"));
                }
                write = Some(self.regs[rs1] / divisor);
            }
            Opcode::Addi => {
                write = Some(self.regs[rs1].wrapping_add(imm as i64 as u64));
            }
            Opcode::And => write = Some(self.regs[rs1] & self.regs[rs2]),
            Opcode::Or => write = Some(self.regs[rs1] | self.regs[rs2]),
            Opcode::Xor => write = Some(self.regs[rs1] ^ self.regs[rs2]),
            Opcode::Sll => {
                write = Some(self.regs[rs1] << (self.regs[rs2] & 63));
            }
            Opcode::Srl => {
                write = Some(self.regs[rs1] >> (self.regs[rs2] & 63));
            }
            Opcode::Slt => {
                write = Some((self.regs[rs1] < self.regs[rs2]) as u64);
            }
            Opcode::Load64 => {
                let Some(addr) = effective_addr(self.regs[rs1], imm) else {
                    return Some(fault(pc, "dirección Load64 desbordada"));
                };
                match self.mem.load64(addr) {
                    Some(value) => write = Some(value),
                    None => return Some(fault(pc, &format!("Load64 fuera de rango en {addr:#x}"))),
                }
            }
            Opcode::Store64 => {
                // rd = registro valor, rs1 = base.
                let Some(addr) = effective_addr(self.regs[rs1], imm) else {
                    return Some(fault(pc, "dirección Store64 desbordada"));
                };
                if !self.mem.store64(addr, self.regs[rd]) {
                    return Some(fault(pc, &format!("Store64 fuera de rango en {addr:#x}")));
                }
            }
            Opcode::Load8 => {
                let Some(addr) = effective_addr(self.regs[rs1], imm) else {
                    return Some(fault(pc, "dirección Load8 desbordada"));
                };
                match self.mem.load8(addr) {
                    Some(value) => write = Some(value as u64),
                    None => return Some(fault(pc, &format!("Load8 fuera de rango en {addr:#x}"))),
                }
            }
            Opcode::Store8 => {
                let Some(addr) = effective_addr(self.regs[rs1], imm) else {
                    return Some(fault(pc, "dirección Store8 desbordada"));
                };
                if !self.mem.store8(addr, self.regs[rd] as u8) {
                    return Some(fault(pc, &format!("Store8 fuera de rango en {addr:#x}")));
                }
            }
            Opcode::Jmp => match branch_target(pc, imm, self.program.len()) {
                Some(target) => next_pc = target,
                None => return Some(fault(pc, "salto Jmp fuera del programa")),
            },
            Opcode::Jz => {
                if self.regs[rs1] == 0 {
                    match branch_target(pc, imm, self.program.len()) {
                        Some(target) => next_pc = target,
                        None => return Some(fault(pc, "salto Jz fuera del programa")),
                    }
                }
            }
            Opcode::Jnz => {
                if self.regs[rs1] != 0 {
                    match branch_target(pc, imm, self.program.len()) {
                        Some(target) => next_pc = target,
                        None => return Some(fault(pc, "salto Jnz fuera del programa")),
                    }
                }
            }
            Opcode::Jal => match branch_target(pc, imm, self.program.len()) {
                Some(target) => {
                    write = Some((pc + 1) as u64);
                    next_pc = target;
                }
                None => return Some(fault(pc, "salto Jal fuera del programa")),
            },
            Opcode::JmpReg => {
                let target = self.regs[rs1];
                match usize::try_from(target)
                    .ok()
                    .filter(|&t| t < self.program.len())
                {
                    Some(target) => next_pc = target,
                    None => {
                        return Some(fault(pc, &format!("JmpReg fuera del programa: {target}")))
                    }
                }
            }
            Opcode::Ecall => {
                match if imm == 6 { self.devices.ecall_linux(&mut self.regs, &mut self.mem.data) } else { self.devices.ecall(imm, &mut self.regs, &self.mem.data) } {
                    Ok(true) => {
                        // exit: código en r11; pc queda en el ecall.
                        let code = self.regs[11];
                        self.regs[0] = 0;
                        return Some(Outcome::Exited(code));
                    }
                    Ok(false) => {}
                    Err(msg) => {
                        self.regs[0] = 0;
                        return Some(Outcome::Fault(format!("pc {pc}: {msg}")));
                    }
                }
                self.regs[0] = 0;
            }
            Opcode::Halt => {
                // pc queda en el Halt: repetir step() repite Halted.
                return Some(Outcome::Halted);
            }
        }

        if let Some(value) = write {
            if rd != 0 {
                self.regs[rd] = value;
            }
        }
        self.pc = next_pc;
        None
    }
}

/// `base + imm` con signo; `None` si desborda `u64` (fault, no wrap).
#[inline]
fn effective_addr(base: u64, imm: i16) -> Option<u64> {
    if imm >= 0 {
        base.checked_add(imm as u64)
    } else {
        base.checked_sub(imm.unsigned_abs() as u64)
    }
}

/// Destino de un salto relativo `pc + 1 + imm`, dentro del programa.
#[inline]
fn branch_target(pc: usize, imm: i16, program_len: usize) -> Option<usize> {
    let target = pc as i64 + 1 + imm as i64;
    usize::try_from(target).ok().filter(|&t| t < program_len)
}

#[cold]
fn fault(pc: usize, msg: &str) -> Outcome {
    Outcome::Fault(format!("pc {pc}: {msg}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::isa::encode;

    fn enc(opcode: Opcode, rd: u8, rs1: u8, rs2: u8, imm: i16) -> Word {
        encode(opcode, rd, rs1, rs2, imm).expect("codificación válida en test")
    }

    /// Bucle que suma 5+4+3+2+1 = 15 en r2.
    fn sum_program() -> Vec<Word> {
        vec![
            enc(Opcode::Addi, 1, 0, 0, 5),  // 0: r1 = 5
            enc(Opcode::Add, 2, 2, 1, 0),   // 1: r2 += r1
            enc(Opcode::Addi, 1, 1, 0, -1), // 2: r1 -= 1
            enc(Opcode::Jnz, 0, 1, 0, -3),  // 3: si r1 != 0, a 1
            enc(Opcode::Halt, 0, 0, 0, 0),  // 4
        ]
    }

    #[test]
    fn suma_5_4_3_2_1() {
        let program = sum_program();
        let first_word = program[0];
        let mut vm = Vm::new(program, 4096).expect("programa válido");
        // El programa quedó copiado en memoria guest, offset 0, LE.
        assert_eq!(&vm.mem.data[0..4], &first_word.to_le_bytes());

        assert_eq!(vm.run(1000), Outcome::Halted);
        assert_eq!(vm.regs[2], 15);
        assert_eq!(vm.regs[1], 0);
        assert_eq!(vm.regs[0], 0);
        // 1 (init) + 5*3 (bucle) + 1 (halt); un tick por paso.
        assert_eq!(vm.steps, 17);
        assert_eq!(vm.devices.timer.ticks, 17);
    }

    #[test]
    fn store_y_load_64_y_8() {
        let program = vec![
            enc(Opcode::Addi, 1, 0, 0, 64),    // r1 = 64 (base)
            enc(Opcode::Addi, 2, 0, 0, 123),   // r2 = 123
            enc(Opcode::Store64, 2, 1, 0, 0),  // mem64[64] = r2
            enc(Opcode::Load64, 3, 1, 0, 0),   // r3 = mem64[64]
            enc(Opcode::Store8, 2, 1, 0, 8),   // mem8[72] = r2
            enc(Opcode::Load8, 4, 1, 0, 8),    // r4 = mem8[72]
            enc(Opcode::Load64, 5, 1, 0, -64), // r5 = palabra 0 del programa
            enc(Opcode::Halt, 0, 0, 0, 0),
        ];
        let first_word = program[0] as u64;
        let mut vm = Vm::new(program, 4096).expect("programa válido");
        assert_eq!(vm.run(100), Outcome::Halted);
        assert_eq!(vm.regs[3], 123);
        assert_eq!(vm.regs[4], 123);
        assert_eq!(vm.mem.load64(64), Some(123));
        // Load64 sin alinear sobre el código copiado: bytes LE.
        assert_eq!(vm.regs[5] & 0xffff_ffff, first_word);
    }

    #[test]
    fn putc_via_ecall() {
        let program = vec![
            enc(Opcode::Addi, 11, 0, 0, 65), // r11 = 'A'
            enc(Opcode::Ecall, 0, 0, 0, 1),  // putc
            enc(Opcode::Addi, 11, 0, 0, 10), // r11 = '\n'
            enc(Opcode::Ecall, 0, 0, 0, 1),  // putc
            enc(Opcode::Halt, 0, 0, 0, 0),
        ];
        let mut vm = Vm::new(program, 4096).expect("programa válido");
        assert_eq!(vm.run(100), Outcome::Halted);
        assert_eq!(vm.devices.uart.output.as_slice(), b"A\n");
    }

    #[test]
    fn puts_via_ecall() {
        let program = vec![
            enc(Opcode::Addi, 1, 0, 0, 64), // r1 = 64
            enc(Opcode::Addi, 2, 0, 0, 72), // 'H'
            enc(Opcode::Store8, 2, 1, 0, 0),
            enc(Opcode::Addi, 2, 0, 0, 105), // 'i'
            enc(Opcode::Store8, 2, 1, 0, 1),
            enc(Opcode::Addi, 11, 0, 0, 64), // ptr
            enc(Opcode::Addi, 12, 0, 0, 2),  // len
            enc(Opcode::Ecall, 0, 0, 0, 5),  // puts
            enc(Opcode::Halt, 0, 0, 0, 0),
        ];
        let mut vm = Vm::new(program, 4096).expect("programa válido");
        assert_eq!(vm.run(100), Outcome::Halted);
        assert_eq!(vm.devices.uart.output.as_slice(), b"Hi");
    }

    #[test]
    fn exit_y_ticks_y_r0() {
        // ticks en la primera instrucción lee 1 (tick antes de ejecutar).
        let program = vec![
            enc(Opcode::Ecall, 0, 0, 0, 4),  // r10 = ticks
            enc(Opcode::Addi, 0, 0, 0, 7),   // escritura a r0: ignorada
            enc(Opcode::Addi, 11, 0, 0, 42), // código de salida
            enc(Opcode::Ecall, 0, 0, 0, 3),  // exit(42)
            enc(Opcode::Halt, 0, 0, 0, 0),
        ];
        let mut vm = Vm::new(program, 4096).expect("programa válido");
        assert_eq!(vm.run(100), Outcome::Exited(42));
        assert_eq!(vm.regs[10], 1);
        assert_eq!(vm.regs[0], 0);
    }

    #[test]
    fn faults_sin_panic_y_step_limit() {
        // DivU por cero.
        let program = vec![
            enc(Opcode::Addi, 1, 0, 0, 10),
            enc(Opcode::DivU, 2, 1, 0, 0),
            enc(Opcode::Halt, 0, 0, 0, 0),
        ];
        let mut vm = Vm::new(program, 4096).expect("programa válido");
        assert!(matches!(vm.run(100), Outcome::Fault(_)));

        // Load64 fuera de rango.
        let program = vec![
            enc(Opcode::Addi, 1, 0, 0, 255),
            enc(Opcode::Load64, 2, 1, 0, 0),
            enc(Opcode::Halt, 0, 0, 0, 0),
        ];
        let mut vm = Vm::new(program, 128).expect("programa válido");
        assert!(matches!(vm.run(100), Outcome::Fault(_)));

        // Bucle infinito: se agota el presupuesto.
        let program = vec![enc(Opcode::Jmp, 0, 0, 0, -1)];
        let mut vm = Vm::new(program, 4096).expect("programa válido");
        assert_eq!(vm.run(10), Outcome::StepLimit);
        assert_eq!(vm.steps, 10);
        assert_eq!(vm.run(0), Outcome::StepLimit);
    }

    #[test]
    fn new_rechaza_programa_invalido_o_sin_caber() {
        assert!(Vm::new(vec![], 4096).is_err());
        assert!(Vm::new(vec![0x7f00_0000], 4096).is_err()); // opcode inválido
        let halt = vec![enc(Opcode::Halt, 0, 0, 0, 0)];
        assert!(Vm::new(halt, 2).is_err()); // no cabe en 2 bytes
    }
}
