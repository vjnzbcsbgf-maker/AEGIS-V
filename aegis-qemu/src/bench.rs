//! Programas de benchmark de ejecución (MIPS) para AEGIS-QEMU.
//!
//! Dos cargas puras de CPU (sin memoria ni Ecall, para que las puedan
//! ejecutar igual el intérprete, el motor threaded y los JIT):
//!
//! - [`loop_program`]: bucle de suma descendente,
//!   `r10 = iterations + (iterations-1) + ... + 1 = N(N+1)/2` (wrapping u64).
//!   4 instrucciones por iteración (`jz`, `add`, `addi`, `jmp`).
//! - [`fib_program`]: Fibonacci iterativo,
//!   `r10 = fib(n)` con `fib(0)=0`, `fib(1)=1`, aritmética wrapping u64
//!   (para `n` grande el resultado es `fib(n) mod 2^64`, determinista).
//!   6 instrucciones por iteración.
//!
//! Convenciones de resultado (para el checksum del benchmark):
//! el resultado queda en `r10`, el contador termina en 0 y el programa
//! acaba en `halt`. Todos los campos no usados van a 0 y los saltos son
//! relativos `pc+1+imm`, así que ambos programas pasan `verifier::verify`.
//!
//! El inmediato es de 9 bits con signo (-256..=255), así que las constantes
//! `u32` se construyen byte a byte: `sll rd, rd, r14` (r14 = 8) seguido de
//! `addi rd, rd, byte` (byte 0..=255 cabe en imm9). Eso permite valores
//! grandes (p. ej. 10_000_000) sin pseudo-instrucciones.
//!
//! Pasos ejecutados (contando el `halt` final y la comprobación de salida):
//! - `loop_program(N)`: `13 + 4*N`
//! - `fib_program(n)`: `14 + 6*n`
//!
//! (Si un motor no cuenta el `halt` como paso, reportará uno menos; el
//! benchmark usa los pasos que reporta cada motor.)

use crate::isa::{encode, Opcode, Word};

// Registros usados (r0 siempre 0).
const R_RESULT: u8 = 10; // r10: suma / fib(n); en fib también es `a`.
const R_COUNTER: u8 = 11; // r11: contador descendente (loop) / `b` (fib).
const R_FIB_COUNTER: u8 = 12; // r12: contador descendente (fib).
const R_TMP: u8 = 13; // r13: temporal `a+b` (fib).
const R_SHIFT: u8 = 14; // r14: constante 8 para construir constantes u32.

fn enc(opcode: Opcode, rd: u8, rs1: u8, rs2: u8, imm: i16) -> Word {
    encode(opcode, rd, rs1, rs2, imm).expect("bench: instrucción fuera de rango")
}

/// Emite `rd = value` (u32) usando `R_SHIFT` (debe valer ya 8).
/// 1 + 4*2 = 9 instrucciones: `addi rd, r0, 0` y, por cada byte de más
/// a menos significativo, `sll rd, rd, r14` + `addi rd, rd, byte`.
fn emit_load_u32(prog: &mut Vec<Word>, rd: u8, value: u32) {
    prog.push(enc(Opcode::Addi, rd, 0, 0, 0));
    for byte in value.to_be_bytes() {
        prog.push(enc(Opcode::Sll, rd, rd, R_SHIFT, 0));
        prog.push(enc(Opcode::Addi, rd, rd, 0, i16::from(byte)));
    }
}

/// Bucle de suma: `r10 = N(N+1)/2` (wrapping), `r11 = 0` al terminar.
///
/// ```text
///     addi r14, r0, 8        ; desplazamiento para la constante
///     r11 = iterations       ; 9 instrucciones (byte a byte)
///     addi r10, r0, 0        ; suma = 0
/// loop:
///     jz   r11, end          ; 4 instrucciones por iteración
///     add  r10, r10, r11
///     addi r11, r11, -1
///     jmp  loop
/// end:
///     halt
/// ```
pub fn loop_program(iterations: u32) -> Vec<Word> {
    let mut prog = Vec::with_capacity(16);
    prog.push(enc(Opcode::Addi, R_SHIFT, 0, 0, 8));
    emit_load_u32(&mut prog, R_COUNTER, iterations);
    prog.push(enc(Opcode::Addi, R_RESULT, 0, 0, 0));
    let loop_pc = prog.len();
    // jz -> halt, que estará 4 instrucciones después de este jz:
    // target = pc+1+imm  =>  imm = 3.
    prog.push(enc(Opcode::Jz, 0, R_COUNTER, 0, 3));
    prog.push(enc(Opcode::Add, R_RESULT, R_RESULT, R_COUNTER, 0));
    prog.push(enc(Opcode::Addi, R_COUNTER, R_COUNTER, 0, -1));
    // jmp -> loop_pc: imm = loop_pc - (pc+1) = -4.
    let jmp_pc = prog.len();
    let back = loop_pc as i16 - (jmp_pc as i16 + 1);
    prog.push(enc(Opcode::Jmp, 0, 0, 0, back));
    prog.push(enc(Opcode::Halt, 0, 0, 0, 0));
    prog
}

/// Fibonacci iterativo: `r10 = fib(n) mod 2^64`, `r12 = 0` al terminar.
///
/// ```text
///     addi r14, r0, 8        ; desplazamiento para la constante
///     r12 = n                ; 9 instrucciones (byte a byte)
///     addi r10, r0, 0        ; a = fib(0)
///     addi r11, r0, 1        ; b = fib(1)
/// loop:
///     jz   r12, end          ; 6 instrucciones por iteración
///     add  r13, r10, r11     ; tmp = a + b
///     add  r10, r11, r0      ; a = b
///     add  r11, r13, r0      ; b = tmp
///     addi r12, r12, -1
///     jmp  loop
/// end:
///     halt
/// ```
pub fn fib_program(n: u32) -> Vec<Word> {
    let mut prog = Vec::with_capacity(18);
    prog.push(enc(Opcode::Addi, R_SHIFT, 0, 0, 8));
    emit_load_u32(&mut prog, R_FIB_COUNTER, n);
    prog.push(enc(Opcode::Addi, R_RESULT, 0, 0, 0));
    prog.push(enc(Opcode::Addi, R_COUNTER, 0, 0, 1));
    let loop_pc = prog.len();
    // jz -> halt, 6 instrucciones después: imm = 5.
    prog.push(enc(Opcode::Jz, 0, R_FIB_COUNTER, 0, 5));
    prog.push(enc(Opcode::Add, R_TMP, R_RESULT, R_COUNTER, 0));
    prog.push(enc(Opcode::Add, R_RESULT, R_COUNTER, 0, 0));
    prog.push(enc(Opcode::Add, R_COUNTER, R_TMP, 0, 0));
    prog.push(enc(Opcode::Addi, R_FIB_COUNTER, R_FIB_COUNTER, 0, -1));
    let jmp_pc = prog.len();
    let back = loop_pc as i16 - (jmp_pc as i16 + 1);
    prog.push(enc(Opcode::Jmp, 0, 0, 0, back));
    prog.push(enc(Opcode::Halt, 0, 0, 0, 0));
    prog
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mini-simulador solo para los opcodes que usan estos programas
    /// (add/addi/sll/jz/jmp/halt), decodificando los campos a mano.
    /// Devuelve (registros, pasos contando el halt).
    fn simulate(prog: &[Word]) -> ([u64; 32], u64) {
        let mut regs = [0u64; 32];
        let mut pc: i64 = 0;
        let mut steps = 0u64;
        loop {
            let w = prog[pc as usize];
            let (op, rd, rs1, rs2) = (
                (w >> 24) as u8,
                ((w >> 19) & 0x1F) as usize,
                ((w >> 14) & 0x1F) as usize,
                ((w >> 9) & 0x1F) as usize,
            );
            let imm = (((w & 0x1FF) as i16) << 7) >> 7;
            steps += 1;
            assert!(steps < 100_000_000, "bucle infinito en el test");
            match op {
                0x01 => regs[rd] = regs[rs1].wrapping_add(regs[rs2]), // Add
                0x05 => regs[rd] = regs[rs1].wrapping_add(imm as i64 as u64), // Addi
                0x09 => regs[rd] = regs[rs1] << (regs[rs2] & 63),     // Sll
                0x20 => pc += i64::from(imm),                         // Jmp (+1 abajo)
                0x21 => {
                    if regs[rs1] == 0 {
                        pc += i64::from(imm);
                    }
                } // Jz
                0xFF => return (regs, steps),                         // Halt
                other => panic!("opcode inesperado en bench: {other:#04x}"),
            }
            regs[0] = 0;
            pc += 1;
        }
    }

    #[test]
    fn loop_sums_and_step_count() {
        for n in [0u32, 1, 10, 255, 256, 70_000, 10_000_000] {
            // 10M iteraciones en el simulador del test es rápido en release;
            // en debug sigue siendo <1 s. Se omite si n es el grande y debug.
            if n > 1_000_000 && cfg!(debug_assertions) {
                continue;
            }
            let (regs, steps) = simulate(&loop_program(n));
            let expected = (u128::from(n) * (u128::from(n) + 1) / 2) as u64;
            assert_eq!(regs[10], expected, "suma N={n}");
            assert_eq!(regs[11], 0, "contador final N={n}");
            assert_eq!(steps, 13 + 4 * u64::from(n), "pasos N={n}");
        }
    }

    #[test]
    fn fib_values_and_step_count() {
        // Incluye n=93+, donde fib(n) ya envuelve módulo 2^64.
        for n in [0u32, 1, 2, 10, 90, 93, 1_000] {
            let (regs, steps) = simulate(&fib_program(n));
            let (mut a, mut b) = (0u64, 1u64);
            for _ in 0..n {
                let t = a.wrapping_add(b);
                a = b;
                b = t;
            }
            assert_eq!(regs[10], a, "fib({n}) wrapping");
            assert_eq!(regs[12], 0, "contador final fib({n})");
            assert_eq!(steps, 14 + 6 * u64::from(n), "pasos fib({n})");
        }
        // Valor conocido sin wrapping.
        assert_eq!(simulate(&fib_program(90)).0[10], 2_880_067_194_370_816_120);
        assert_eq!(simulate(&fib_program(10)).0[10], 55);
    }

    #[test]
    fn programs_end_in_halt_and_branches_in_bounds() {
        for prog in [loop_program(123_456), fib_program(123_456)] {
            assert_eq!(prog.last(), Some(&enc(Opcode::Halt, 0, 0, 0, 0)));
            for (i, &w) in prog.iter().enumerate() {
                let op = (w >> 24) as u8;
                if matches!(op, 0x20 | 0x21) {
                    let imm = i64::from((((w & 0x1FF) as i16) << 7) >> 7);
                    let target = i as i64 + 1 + imm;
                    assert!((0..prog.len() as i64).contains(&target), "salto en {i}");
                }
                // Sin Ecall ni accesos a memoria: apto para threaded/JIT.
                assert!(!matches!(op, 0x10..=0x13 | 0x30), "opcode {op:#04x} en {i}");
            }
        }
    }
}
