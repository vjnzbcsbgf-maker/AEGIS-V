//! Verificador estático de programas AEGIS-QEMU.
//!
//! Comprueba, antes de ejecutar nada, que:
//! - el programa no está vacío,
//! - cada palabra decodifica a un opcode conocido,
//! - los campos que un opcode no usa están a cero (encoding canónico: así
//!   una misma instrucción no tiene varias representaciones y no se cuela
//!   información oculta en bits ignorados), y
//! - todo salto relativo (`Jmp`/`Jz`/`Jnz`/`Jal`) cae dentro del programa:
//!   `target = index + 1 + imm` debe cumplir `0 <= target < len`.
//!   Saltar exactamente a `len` (una pastilla más allá del final) es error:
//!   para terminar está `Halt`.
//!
//! `JmpReg` no se puede comprobar estáticamente (el destino está en un
//! registro); su rango lo debe validar el intérprete/JIT en ejecución.

use crate::isa::{decode, Decoded, Opcode, Word};
use std::fmt;

/// Error de verificación. `index` es la posición de la instrucción culpable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyError {
    /// Programa sin instrucciones.
    Empty,
    /// La palabra en `index` no decodifica (opcode desconocido).
    Decode { index: usize },
    /// La instrucción en `index` tiene campos sin uso distintos de cero.
    UnusedFields { index: usize },
    /// El salto en `index` apunta a `target`, fuera de `0..len`.
    BranchOutOfBounds { index: usize, target: i64 },
}

impl fmt::Display for VerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VerifyError::Empty => write!(f, "programa vacío"),
            VerifyError::Decode { index } => {
                write!(f, "instrucción {index}: opcode no válido")
            }
            VerifyError::UnusedFields { index } => {
                write!(f, "instrucción {index}: campos sin uso no nulos")
            }
            VerifyError::BranchOutOfBounds { index, target } => {
                write!(f, "instrucción {index}: salto fuera de rango a {target}")
            }
        }
    }
}

impl std::error::Error for VerifyError {}

/// `true` si todos los campos que el opcode no usa están a cero.
///
/// Reglas por opcode:
/// - `Nop`/`Halt`: todo a cero (`rd = rs1 = rs2 = imm = 0`).
/// - `Ecall`: `rd = rs1 = rs2 = 0` (`imm` es el nº de syscall).
/// - `Jal`: `rs1 = rs2 = 0` (`rd` recibe `pc + 1`, `imm` es el salto).
/// - `JmpReg`: `rd = rs2 = 0`, `imm = 0` (destino en `regs[rs1]`).
/// - `Add`/`Sub`/`Mul`/`DivU`/`And`/`Or`/`Xor`/`Sll`/`Srl`/`Slt`: `imm = 0`.
/// - `Addi`/`Load64`/`Store64`/`Load8`/`Store8`: `rs2 = 0`.
///   (En los `Store*`, `rd` es el registro con el valor a guardar y
///   `rs1` la base; en los `Load*`, `rd` es el destino.)
/// - `Jmp`: `rd = rs1 = rs2 = 0` (solo `imm`).
/// - `Jz`/`Jnz`: `rd = rs2 = 0` (condición en `rs1`, salto en `imm`).
fn unused_fields_are_zero(d: &Decoded) -> bool {
    // Match por referencia: no asumimos que `Opcode` sea `Copy`.
    match &d.opcode {
        Opcode::Nop | Opcode::Halt => d.rd == 0 && d.rs1 == 0 && d.rs2 == 0 && d.imm == 0,
        Opcode::Ecall => d.rd == 0 && d.rs1 == 0 && d.rs2 == 0,
        Opcode::Jal => d.rs1 == 0 && d.rs2 == 0,
        Opcode::JmpReg => d.rd == 0 && d.rs2 == 0 && d.imm == 0,
        Opcode::Add
        | Opcode::Sub
        | Opcode::Mul
        | Opcode::DivU
        | Opcode::And
        | Opcode::Or
        | Opcode::Xor
        | Opcode::Sll
        | Opcode::Srl
        | Opcode::Slt => d.imm == 0,
        Opcode::Addi | Opcode::Load64 | Opcode::Store64 | Opcode::Load8 | Opcode::Store8 => {
            d.rs2 == 0
        }
        Opcode::Jmp => d.rd == 0 && d.rs1 == 0 && d.rs2 == 0,
        Opcode::Jz | Opcode::Jnz => d.rd == 0 && d.rs2 == 0,
    }
}

/// Destino absoluto de un salto relativo, si el opcode salta con `imm`.
fn branch_target(index: usize, d: &Decoded) -> Option<i64> {
    match &d.opcode {
        Opcode::Jmp | Opcode::Jz | Opcode::Jnz | Opcode::Jal => {
            Some(index as i64 + 1 + d.imm as i64)
        }
        _ => None,
    }
}

/// Verifica el programa y devuelve las instrucciones ya decodificadas,
/// en el mismo orden, para que el intérprete no tenga que redecodificar.
///
/// Se detiene en el primer error encontrado, recorriendo en orden; dentro
/// de una instrucción se comprueba primero la decodificación, luego los
/// campos sin uso y por último el destino del salto.
pub fn verify(program: &[Word]) -> Result<Vec<Decoded>, VerifyError> {
    if program.is_empty() {
        return Err(VerifyError::Empty);
    }
    let len = program.len() as i64;
    let mut decoded = Vec::with_capacity(program.len());
    for (index, &word) in program.iter().enumerate() {
        let d = decode(word).map_err(|_| VerifyError::Decode { index })?;
        if !unused_fields_are_zero(&d) {
            return Err(VerifyError::UnusedFields { index });
        }
        if let Some(target) = branch_target(index, &d) {
            if target < 0 || target >= len {
                return Err(VerifyError::BranchOutOfBounds { index, target });
            }
        }
        decoded.push(d);
    }
    Ok(decoded)
}

/// Como [`verify`], pero descartando las instrucciones decodificadas.
pub fn verify_only(program: &[Word]) -> Result<(), VerifyError> {
    verify(program).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Encoding según SPEC: opcode[31:24] rd[23:19] rs1[18:14] rs2[13:9]
    // imm9[8:0] con signo. Se construye a mano para no depender de `encode`.
    fn enc(opcode: u8, rd: u8, rs1: u8, rs2: u8, imm: i16) -> Word {
        ((opcode as u32) << 24)
            | ((rd as u32 & 0x1f) << 19)
            | ((rs1 as u32 & 0x1f) << 14)
            | ((rs2 as u32 & 0x1f) << 9)
            | (imm as i32 as u32 & 0x1ff)
    }

    // Opcodes según SPEC.
    const NOP: u8 = 0x00;
    const ADD: u8 = 0x01;
    const SUB: u8 = 0x02;
    const MUL: u8 = 0x03;
    const DIVU: u8 = 0x04;
    const ADDI: u8 = 0x05;
    const AND: u8 = 0x06;
    const OR: u8 = 0x07;
    const XOR: u8 = 0x08;
    const SLL: u8 = 0x09;
    const SRL: u8 = 0x0a;
    const SLT: u8 = 0x0b;
    const LOAD64: u8 = 0x10;
    const STORE64: u8 = 0x11;
    const LOAD8: u8 = 0x12;
    const STORE8: u8 = 0x13;
    const JMP: u8 = 0x20;
    const JZ: u8 = 0x21;
    const JNZ: u8 = 0x22;
    const JAL: u8 = 0x23;
    const JMPREG: u8 = 0x24;
    const ECALL: u8 = 0x30;
    const HALT: u8 = 0xff;

    /// Error de `verify` sin exigir `Debug`/`PartialEq` a `Decoded`.
    fn err(prog: &[Word]) -> VerifyError {
        match verify(prog) {
            Ok(_) => panic!("se esperaba error de verificación"),
            Err(e) => e,
        }
    }

    fn halt() -> Word {
        enc(HALT, 0, 0, 0, 0)
    }

    #[test]
    fn empty_program_is_rejected() {
        assert_eq!(err(&[]), VerifyError::Empty);
        assert_eq!(verify_only(&[]), Err(VerifyError::Empty));
    }

    #[test]
    fn valid_program_decodes_in_order() {
        // addi r1, r0, 5 ; add r2, r1, r1 ; jz r2, +1 (-> halt) ; nop ; halt
        let prog = [
            enc(ADDI, 1, 0, 0, 5),
            enc(ADD, 2, 1, 1, 0),
            enc(JZ, 0, 2, 0, 1),
            enc(NOP, 0, 0, 0, 0),
            halt(),
        ];
        let decoded = verify(&prog).expect("programa válido");
        assert_eq!(decoded.len(), prog.len());
        assert_eq!(decoded[0].rd, 1);
        assert_eq!(decoded[0].imm, 5);
        assert_eq!(decoded[1].rs1, 1);
        assert_eq!(decoded[1].rs2, 1);
        assert_eq!(verify_only(&prog), Ok(()));
    }

    #[test]
    fn unknown_opcode_reports_its_index() {
        let prog = [enc(NOP, 0, 0, 0, 0), enc(0x7f, 0, 0, 0, 0), halt()];
        assert_eq!(err(&prog), VerifyError::Decode { index: 1 });
        assert_eq!(verify_only(&prog), Err(VerifyError::Decode { index: 1 }));
    }

    #[test]
    fn unused_fields_are_rejected_per_opcode() {
        // Cada caso: instrucción culpable en el índice 0, seguida de halt
        // para que los saltos con imm pequeño caigan dentro de rango y el
        // error sea por campos sin uso, no por el destino.
        let cases: &[(u8, u8, u8, u8, i16)] = &[
            (NOP, 1, 0, 0, 0),
            (NOP, 0, 0, 0, 1),
            (HALT, 0, 1, 0, 0),
            (HALT, 0, 0, 0, -1),
            (ECALL, 1, 0, 0, 1),
            (ECALL, 0, 1, 0, 1),
            (ECALL, 0, 0, 1, 1),
            (JAL, 31, 1, 0, 0),
            (JAL, 31, 0, 1, 0),
            (JMPREG, 1, 31, 0, 0),
            (JMPREG, 0, 31, 1, 0),
            (JMPREG, 0, 31, 0, 1),
            (ADD, 1, 2, 3, 1),
            (SUB, 1, 2, 3, 1),
            (MUL, 1, 2, 3, 1),
            (DIVU, 1, 2, 3, 1),
            (AND, 1, 2, 3, 1),
            (OR, 1, 2, 3, 1),
            (XOR, 1, 2, 3, 1),
            (SLL, 1, 2, 3, 1),
            (SRL, 1, 2, 3, 1),
            (SLT, 1, 2, 3, 1),
            (ADDI, 1, 2, 3, 7),
            (LOAD64, 1, 2, 3, 8),
            (STORE64, 1, 2, 3, 8),
            (LOAD8, 1, 2, 3, 1),
            (STORE8, 1, 2, 3, 1),
            (JMP, 1, 0, 0, 0),
            (JMP, 0, 1, 0, 0),
            (JMP, 0, 0, 1, 0),
            (JZ, 1, 2, 0, 0),
            (JZ, 0, 2, 1, 0),
            (JNZ, 1, 2, 0, 0),
            (JNZ, 0, 2, 1, 0),
        ];
        for &(op, rd, rs1, rs2, imm) in cases {
            let prog = [enc(op, rd, rs1, rs2, imm), halt()];
            assert_eq!(
                err(&prog),
                VerifyError::UnusedFields { index: 0 },
                "opcode {op:#04x} rd={rd} rs1={rs1} rs2={rs2} imm={imm}"
            );
        }
    }

    #[test]
    fn used_fields_may_be_nonzero() {
        // ecall con imm; jal con rd; jmpreg con rs1; store con rd=valor y
        // rs1=base; load/addi con imm negativo; ALU de tres registros.
        let prog = [
            enc(ECALL, 0, 0, 0, 1),    // putc
            enc(JAL, 31, 0, 0, 3),     // -> índice 5 (halt)
            enc(JMPREG, 0, 31, 0, 0),  // ret
            enc(STORE64, 5, 6, 0, -8), // guarda r5 en [r6-8]
            enc(LOAD8, 7, 6, 0, 3),    // r7 = byte [r6+3]
            halt(),
        ];
        assert_eq!(verify_only(&prog), Ok(()));
    }

    #[test]
    fn branches_to_edges_and_self_are_valid() {
        // jmp -1: bucle sobre sí mismo (target 0).
        assert_eq!(verify_only(&[enc(JMP, 0, 0, 0, -1)]), Ok(()));
        // jmp +1 desde 0 en programa de 3: target 2, la última.
        let prog = [enc(JMP, 0, 0, 0, 1), enc(NOP, 0, 0, 0, 0), halt()];
        assert_eq!(verify_only(&prog), Ok(()));
        // jnz -2 desde 1: target 0.
        let prog = [enc(ADDI, 1, 0, 0, -1), enc(JNZ, 0, 1, 0, -2), halt()];
        assert_eq!(verify_only(&prog), Ok(()));
        // jal +0 desde 0: target 1.
        let prog = [enc(JAL, 31, 0, 0, 0), halt()];
        assert_eq!(verify_only(&prog), Ok(()));
    }

    #[test]
    fn branch_out_of_bounds_reports_target() {
        // Hacia adelante, más allá del final (target == len también falla).
        let prog = [enc(JMP, 0, 0, 0, 1), halt()]; // target 2 == len
        assert_eq!(
            err(&prog),
            VerifyError::BranchOutOfBounds {
                index: 0,
                target: 2
            }
        );
        let prog = [enc(JZ, 0, 1, 0, 10), halt()];
        assert_eq!(
            err(&prog),
            VerifyError::BranchOutOfBounds {
                index: 0,
                target: 11
            }
        );
        let prog = [enc(JNZ, 0, 1, 0, 5), halt()];
        assert_eq!(
            err(&prog),
            VerifyError::BranchOutOfBounds {
                index: 0,
                target: 6
            }
        );
        let prog = [enc(JAL, 31, 0, 0, 5), halt()];
        assert_eq!(
            err(&prog),
            VerifyError::BranchOutOfBounds {
                index: 0,
                target: 6
            }
        );
        // Hacia atrás, antes del principio.
        let prog = [enc(JMP, 0, 0, 0, -2), halt()]; // target -1
        assert_eq!(
            err(&prog),
            VerifyError::BranchOutOfBounds {
                index: 0,
                target: -1
            }
        );
        let prog = [enc(NOP, 0, 0, 0, 0), enc(JZ, 0, 1, 0, -3), halt()];
        assert_eq!(
            err(&prog),
            VerifyError::BranchOutOfBounds {
                index: 1,
                target: -1
            }
        );
    }

    #[test]
    fn first_error_wins() {
        // Error de campos en 0 antes que salto fuera de rango en 1.
        let prog = [enc(ADD, 1, 2, 3, 1), enc(JMP, 0, 0, 0, 99), halt()];
        assert_eq!(err(&prog), VerifyError::UnusedFields { index: 0 });
        // Dentro de una instrucción, campos sin uso antes que el destino.
        let prog = [enc(JMP, 1, 0, 0, 99), halt()];
        assert_eq!(err(&prog), VerifyError::UnusedFields { index: 0 });
    }
}
