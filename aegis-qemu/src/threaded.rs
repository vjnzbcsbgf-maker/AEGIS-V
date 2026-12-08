//! Intérprete rápido predecodificado ("threaded" / switch-dispatch) para benchmark.
//!
//! Diseño:
//! - **Predecodificación SoA (structure-of-arrays):** el programa se decodifica una
//!   sola vez a cinco arrays planos paralelos: `ops: Vec<u8>`, `rd/rs1/rs2: Vec<u8>`
//!   e `imm: Vec<i32>` (imm9 ya extendido en signo). El bucle caliente no vuelve a
//!   decodificar: solo indexa estos arrays por `pc`.
//! - **Sin asignaciones en el bucle caliente:** todas las asignaciones (arrays
//!   predecodificados y memoria guest) ocurren antes de entrar; dentro del bucle
//!   solo se asigna en el camino frío de fault (el `String` del error).
//! - **Registros en array local** `[u64; 32]` en la pila, `pc`/`steps` en locales:
//!   el compilador los mantiene en registros de la máquina anfitriona.
//! - **Dispatch:** `match` sobre el opcode `u8`, que rustc/LLVM compila a una
//!   tabla de saltos (jump table). Rust estable no tiene computed-goto, así que
//!   esto es lo más cercano a threaded code clásico sin `unsafe` exótico.
//! - **Indexación sin bounds-checks** (`get_unchecked`) en el camino caliente,
//!   segura porque: los saltos se validan a destino `< n` y un centinela al
//!   final de los arrays (longitud `n+1`) atrapa la caída fuera del programa, y `rd/rs1/rs2` se enmascaran a 5 bits (`< 32`)
//!   durante la predecodificación.
//! - **`r0` siempre 0:** tras cada escritura a registro se fuerza `regs[0] = 0`
//!   (un store incondicional, más barato que una rama `rd != 0` por instrucción).
//!
//! Semántica (SPEC.md): idéntica a `interp.rs` salvo Ecall (ver abajo). La memoria
//! guest se inicializa a cero y el programa se copia en el offset 0 en LE, igual
//! que `Vm::new`, para que Load/Store vean los mismos bytes.
//!
//! **Ecall:** sin UART ni dispositivos en esta ruta. Solo se acepta `imm == 3`
//! (exit, código en `r11`): termina como un Halt y devuelve los registros (el
//! código de salida queda en `regs[11]`). Cualquier otro `imm` (putc/getc/ticks/
//! puts/desconocido) es **fault** (`Err`). Por tanto los programas de benchmark
//! deben ser cómputo puro terminado en `halt` o `ecall 3`.
//!
//! **Pasos:** se cuenta cada instrucción ejecutada, incluida la `halt`/`ecall 3`
//! final. Alcanzar `max_steps` sin terminar, un fault (división por cero, acceso
//! fuera de rango, salto fuera del programa, opcode inválido detectado al
//! predecodificar, Ecall no-exit) devuelve `Err(String)`.

use crate::isa::Word;

// Opcodes (SPEC.md). Constantes u8 para el match del bucle caliente.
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

/// Ejecuta `program` predecodificado sobre `mem_bytes` de memoria guest.
///
/// Devuelve `(registros finales, pasos ejecutados)` al llegar a `halt` o a
/// `ecall 3` (exit). Ver la documentación del módulo para faults y Ecall.
pub fn run_fast(
    program: &[Word],
    mem_bytes: usize,
    max_steps: u64,
) -> Result<([u64; 32], u64), String> {
    let n = program.len();
    if n == 0 {
        return Err("programa vacío".to_string());
    }
    if mem_bytes < n * 4 {
        return Err(format!(
            "memoria guest insuficiente: {} bytes para un programa de {} bytes",
            mem_bytes,
            n * 4
        ));
    }

    // ---- Predecodificación a arrays planos (únicas asignaciones) ----
    let mut ops: Vec<u8> = Vec::with_capacity(n);
    let mut rds: Vec<u8> = Vec::with_capacity(n);
    let mut rs1s: Vec<u8> = Vec::with_capacity(n);
    let mut rs2s: Vec<u8> = Vec::with_capacity(n);
    let mut imms: Vec<i32> = Vec::with_capacity(n);
    for (pc, &w) in program.iter().enumerate() {
        let op = (w >> 24) as u8;
        match op {
            OP_NOP | OP_ADD | OP_SUB | OP_MUL | OP_DIVU | OP_ADDI | OP_AND | OP_OR | OP_XOR
            | OP_SLL | OP_SRL | OP_SLT | OP_LOAD64 | OP_STORE64 | OP_LOAD8 | OP_STORE8 | OP_JMP
            | OP_JZ | OP_JNZ | OP_JAL | OP_JMPREG | OP_ECALL | OP_HALT => {}
            _ => return Err(format!("opcode inválido 0x{op:02X} en pc {pc}")),
        }
        ops.push(op);
        rds.push(((w >> 19) & 0x1F) as u8);
        rs1s.push(((w >> 14) & 0x1F) as u8);
        rs2s.push(((w >> 9) & 0x1F) as u8);
        // imm9 con signo -> i32: desplazar a la izquierda y aritmético a la derecha.
        imms.push((((w & 0x1FF) as i32) << 23) >> 23);
    }

    // Centinela al final: caer fuera del programa (pc == n) ejecuta un opcode
    // inválido y faulta, así el bucle caliente no necesita comprobar pc < n.
    ops.push(0xFE);
    rds.push(0);
    rs1s.push(0);
    rs2s.push(0);
    imms.push(0);

    // Memoria guest a cero con el programa copiado en offset 0 (LE), como interp.
    let mut mem: Vec<u8> = vec![0; mem_bytes];
    for (i, &w) in program.iter().enumerate() {
        mem[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
    }

    // ---- Bucle caliente: sin asignaciones ni decode por paso ----
    let ops: &[u8] = &ops;
    let rds: &[u8] = &rds;
    let rs1s: &[u8] = &rs1s;
    let rs2s: &[u8] = &rs2s;
    let imms: &[i32] = &imms;
    let mem: &mut [u8] = &mut mem;
    let mem_len = mem.len() as u64;

    let mut regs: [u64; 32] = [0; 32];
    let mut pc: usize = 0;
    let mut steps: u64 = 0;

    // Escritura a registro manteniendo r0 = 0 sin rama.
    macro_rules! wr {
        ($rd:expr, $v:expr) => {{
            // SAFETY: $rd < 32 (enmascarado a 5 bits al predecodificar).
            unsafe { *regs.get_unchecked_mut($rd) = $v };
            regs[0] = 0;
        }};
    }
    // Lectura de registro.
    macro_rules! rg {
        ($r:expr) => {
            // SAFETY: $r < 32 (enmascarado a 5 bits al predecodificar).
            unsafe { *regs.get_unchecked($r) }
        };
    }
    // Destino de salto relativo pc+1+imm, validado solo si el salto se toma.
    macro_rules! branch_target {
        ($imm:expr) => {{
            let t = pc as i64 + 1 + $imm as i64;
            if t < 0 || t as u64 >= n as u64 {
                return Err(format!("salto fuera del programa: pc {pc} -> {t}"));
            }
            t as usize
        }};
    }

    loop {
        if steps >= max_steps {
            return Err(format!("límite de pasos alcanzado ({max_steps})"));
        }
        steps += 1;

        // SAFETY: pc <= n siempre (saltos validados a < n; el avance secuencial
        // desde n-1 cae en el centinela de índice n) y los arrays miden n+1.
        let (op, rd, rs1, rs2, imm) = unsafe {
            (
                *ops.get_unchecked(pc),
                *rds.get_unchecked(pc) as usize,
                *rs1s.get_unchecked(pc) as usize,
                *rs2s.get_unchecked(pc) as usize,
                *imms.get_unchecked(pc),
            )
        };

        match op {
            OP_NOP => pc += 1,
            OP_ADD => {
                let v = rg!(rs1).wrapping_add(rg!(rs2));
                wr!(rd, v);
                pc += 1;
            }
            OP_SUB => {
                let v = rg!(rs1).wrapping_sub(rg!(rs2));
                wr!(rd, v);
                pc += 1;
            }
            OP_MUL => {
                let v = rg!(rs1).wrapping_mul(rg!(rs2));
                wr!(rd, v);
                pc += 1;
            }
            OP_DIVU => {
                let d = rg!(rs2);
                if d == 0 {
                    return Err(format!("división por cero en pc {pc}"));
                }
                let v = rg!(rs1) / d;
                wr!(rd, v);
                pc += 1;
            }
            OP_ADDI => {
                let v = rg!(rs1).wrapping_add(imm as i64 as u64);
                wr!(rd, v);
                pc += 1;
            }
            OP_AND => {
                let v = rg!(rs1) & rg!(rs2);
                wr!(rd, v);
                pc += 1;
            }
            OP_OR => {
                let v = rg!(rs1) | rg!(rs2);
                wr!(rd, v);
                pc += 1;
            }
            OP_XOR => {
                let v = rg!(rs1) ^ rg!(rs2);
                wr!(rd, v);
                pc += 1;
            }
            OP_SLL => {
                let v = rg!(rs1) << (rg!(rs2) & 63);
                wr!(rd, v);
                pc += 1;
            }
            OP_SRL => {
                let v = rg!(rs1) >> (rg!(rs2) & 63);
                wr!(rd, v);
                pc += 1;
            }
            OP_SLT => {
                let v = (rg!(rs1) < rg!(rs2)) as u64;
                wr!(rd, v);
                pc += 1;
            }
            OP_LOAD64 => {
                let addr = rg!(rs1).wrapping_add(imm as i64 as u64);
                if addr > mem_len || mem_len - addr < 8 {
                    return Err(format!("load64 fuera de rango: addr {addr} en pc {pc}"));
                }
                let a = addr as usize;
                let v = u64::from_le_bytes(mem[a..a + 8].try_into().unwrap());
                wr!(rd, v);
                pc += 1;
            }
            OP_STORE64 => {
                // rd = registro con el valor, rs1 = base (nota del assembler en SPEC).
                let addr = rg!(rs1).wrapping_add(imm as i64 as u64);
                if addr > mem_len || mem_len - addr < 8 {
                    return Err(format!("store64 fuera de rango: addr {addr} en pc {pc}"));
                }
                let a = addr as usize;
                let v = rg!(rd);
                mem[a..a + 8].copy_from_slice(&v.to_le_bytes());
                pc += 1;
            }
            OP_LOAD8 => {
                let addr = rg!(rs1).wrapping_add(imm as i64 as u64);
                if addr >= mem_len {
                    return Err(format!("load8 fuera de rango: addr {addr} en pc {pc}"));
                }
                let v = mem[addr as usize] as u64;
                wr!(rd, v);
                pc += 1;
            }
            OP_STORE8 => {
                let addr = rg!(rs1).wrapping_add(imm as i64 as u64);
                if addr >= mem_len {
                    return Err(format!("store8 fuera de rango: addr {addr} en pc {pc}"));
                }
                let v = rg!(rd) as u8;
                mem[addr as usize] = v;
                pc += 1;
            }
            OP_JMP => pc = branch_target!(imm),
            OP_JZ => {
                if rg!(rs1) == 0 {
                    pc = branch_target!(imm);
                } else {
                    pc += 1;
                }
            }
            OP_JNZ => {
                if rg!(rs1) != 0 {
                    pc = branch_target!(imm);
                } else {
                    pc += 1;
                }
            }
            OP_JAL => {
                let target = branch_target!(imm);
                wr!(rd, (pc + 1) as u64);
                pc = target;
            }
            OP_JMPREG => {
                let t = rg!(rs1);
                if t >= n as u64 {
                    return Err(format!("jmpreg fuera del programa: pc {pc} -> {t}"));
                }
                pc = t as usize;
            }
            OP_ECALL => {
                // Sin dispositivos: solo exit (imm=3) termina bien; resto = fault.
                if imm == 3 {
                    return Ok((regs, steps));
                }
                return Err(format!(
                    "ecall {imm} no soportado en run_fast (sin UART; solo exit=3) en pc {pc}"
                ));
            }
            OP_HALT => return Ok((regs, steps)),
            // Solo el centinela final (0xFE): la predecodificación ya rechazó
            // cualquier otro opcode desconocido.
            _ => return Err(format!("pc fuera del programa: {pc}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enc(op: u8, rd: u8, rs1: u8, rs2: u8, imm: i32) -> Word {
        ((op as u32) << 24)
            | ((rd as u32 & 0x1F) << 19)
            | ((rs1 as u32 & 0x1F) << 14)
            | ((rs2 as u32 & 0x1F) << 9)
            | (imm as u32 & 0x1FF)
    }

    /// Intérprete de referencia ingenuo: decodifica en cada paso, sin trucos.
    /// Sirve como oráculo de equivalencia para `run_fast` (misma semántica,
    /// incluido Ecall-solo-exit y el conteo de pasos con halt incluido).
    fn run_ref(
        program: &[Word],
        mem_bytes: usize,
        max_steps: u64,
    ) -> Result<([u64; 32], u64), String> {
        let mut regs = [0u64; 32];
        let mut mem = vec![0u8; mem_bytes];
        for (i, &w) in program.iter().enumerate() {
            mem[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        let mut pc: i64 = 0;
        let mut steps = 0u64;
        loop {
            if steps >= max_steps {
                return Err("step limit".into());
            }
            if pc < 0 || pc as usize >= program.len() {
                return Err("pc oob".into());
            }
            let w = program[pc as usize];
            let op = (w >> 24) as u8;
            let rd = ((w >> 19) & 0x1F) as usize;
            let rs1 = ((w >> 14) & 0x1F) as usize;
            let rs2 = ((w >> 9) & 0x1F) as usize;
            let imm = ((((w & 0x1FF) as i32) << 23) >> 23) as i64;
            steps += 1;
            let mut next = pc + 1;
            match op {
                0x00 => {}
                0x01 => regs[rd] = regs[rs1].wrapping_add(regs[rs2]),
                0x02 => regs[rd] = regs[rs1].wrapping_sub(regs[rs2]),
                0x03 => regs[rd] = regs[rs1].wrapping_mul(regs[rs2]),
                0x04 => {
                    if regs[rs2] == 0 {
                        return Err("div0".into());
                    }
                    regs[rd] = regs[rs1] / regs[rs2];
                }
                0x05 => regs[rd] = regs[rs1].wrapping_add(imm as u64),
                0x06 => regs[rd] = regs[rs1] & regs[rs2],
                0x07 => regs[rd] = regs[rs1] | regs[rs2],
                0x08 => regs[rd] = regs[rs1] ^ regs[rs2],
                0x09 => regs[rd] = regs[rs1] << (regs[rs2] & 63),
                0x0A => regs[rd] = regs[rs1] >> (regs[rs2] & 63),
                0x0B => regs[rd] = (regs[rs1] < regs[rs2]) as u64,
                0x10 => {
                    let a = regs[rs1].wrapping_add(imm as u64) as usize;
                    if a + 8 > mem.len() {
                        return Err("load64 oob".into());
                    }
                    regs[rd] = u64::from_le_bytes(mem[a..a + 8].try_into().unwrap());
                }
                0x11 => {
                    let a = regs[rs1].wrapping_add(imm as u64) as usize;
                    if a + 8 > mem.len() {
                        return Err("store64 oob".into());
                    }
                    let v = regs[rd];
                    mem[a..a + 8].copy_from_slice(&v.to_le_bytes());
                }
                0x12 => {
                    let a = regs[rs1].wrapping_add(imm as u64) as usize;
                    if a >= mem.len() {
                        return Err("load8 oob".into());
                    }
                    regs[rd] = mem[a] as u64;
                }
                0x13 => {
                    let a = regs[rs1].wrapping_add(imm as u64) as usize;
                    if a >= mem.len() {
                        return Err("store8 oob".into());
                    }
                    mem[a] = regs[rd] as u8;
                }
                0x20 => next = pc + 1 + imm,
                0x21 => {
                    if regs[rs1] == 0 {
                        next = pc + 1 + imm;
                    }
                }
                0x22 => {
                    if regs[rs1] != 0 {
                        next = pc + 1 + imm;
                    }
                }
                0x23 => {
                    regs[rd] = (pc + 1) as u64;
                    next = pc + 1 + imm;
                }
                0x24 => next = regs[rs1] as i64,
                0x30 => {
                    if imm == 3 {
                        regs[0] = 0;
                        return Ok((regs, steps));
                    }
                    return Err("ecall".into());
                }
                0xFF => {
                    regs[0] = 0;
                    return Ok((regs, steps));
                }
                _ => return Err("opcode".into()),
            }
            regs[0] = 0;
            pc = next;
        }
    }

    fn assert_equiv(program: &[Word], mem_bytes: usize) -> ([u64; 32], u64) {
        let fast = run_fast(program, mem_bytes, 10_000_000).expect("run_fast ok");
        let refr = run_ref(program, mem_bytes, 10_000_000).expect("run_ref ok");
        assert_eq!(fast, refr, "run_fast != referencia");
        fast
    }

    /// Suma 1..=100 = 5050 en r1.
    fn sum_program() -> Vec<Word> {
        vec![
            enc(OP_ADDI, 1, 0, 0, 0),   // r1 = 0 (acc)
            enc(OP_ADDI, 2, 0, 0, 1),   // r2 = 1 (i)
            enc(OP_ADDI, 3, 0, 0, 101), // r3 = 101 (límite)
            enc(OP_ADD, 1, 1, 2, 0),    // loop: r1 += r2
            enc(OP_ADDI, 2, 2, 0, 1),   // r2 += 1
            enc(OP_SLT, 4, 2, 3, 0),    // r4 = r2 < r3
            enc(OP_JNZ, 0, 4, 0, -4),   // si r4, a loop (pc6+1-4=3)
            enc(OP_HALT, 0, 0, 0, 0),
        ]
    }

    /// fib(20) = 6765 en r1, iterativo.
    fn fib_program() -> Vec<Word> {
        vec![
            enc(OP_ADDI, 1, 0, 0, 0),  // r1 = a = 0
            enc(OP_ADDI, 2, 0, 0, 1),  // r2 = b = 1
            enc(OP_ADDI, 3, 0, 0, 20), // r3 = n = 20
            enc(OP_ADDI, 4, 0, 0, 0),  // r4 = i = 0
            enc(OP_ADD, 5, 1, 2, 0),   // loop: r5 = a + b
            enc(OP_ADD, 1, 2, 0, 0),   // a = b
            enc(OP_ADD, 2, 5, 0, 0),   // b = r5
            enc(OP_ADDI, 4, 4, 0, 1),  // i += 1
            enc(OP_SLT, 6, 4, 3, 0),   // r6 = i < n
            enc(OP_JNZ, 0, 6, 0, -6),  // si r6, a loop (pc9+1-6=4)
            enc(OP_HALT, 0, 0, 0, 0),
        ]
    }

    #[test]
    fn suma_equivalente() {
        let (regs, steps) = assert_equiv(&sum_program(), 4096);
        assert_eq!(regs[1], 5050);
        assert_eq!(regs[2], 101);
        // 3 setup + 100*4 bucle + halt
        assert_eq!(steps, 3 + 400 + 1);
    }

    #[test]
    fn fib_equivalente() {
        let (regs, steps) = assert_equiv(&fib_program(), 4096);
        assert_eq!(regs[1], 6765); // fib(20)
        assert_eq!(regs[2], 10946); // fib(21)
                                    // 4 setup + 20*6 bucle + halt
        assert_eq!(steps, 4 + 120 + 1);
    }

    #[test]
    fn memoria_y_r0_equivalente() {
        // store64/load64/store8/load8 en 1024+, escritura a r0 ignorada,
        // y lectura del propio programa copiado en offset 0.
        let prog = vec![
            enc(OP_ADDI, 1, 0, 0, 255),
            enc(OP_SLL, 1, 1, 1, 0), // r1 = 255 << (255&63=63) ... ver referencia
            enc(OP_ADDI, 2, 0, 0, 200),
            enc(OP_SLL, 2, 2, 2, 0), // r2 = 200 << (200&63=8) = 51200 (base)
            enc(OP_ADDI, 3, 0, 0, 42),
            enc(OP_STORE64, 3, 2, 0, 16), // mem64[r2+16] = 42
            enc(OP_LOAD64, 4, 2, 0, 16),  // r4 = 42
            enc(OP_STORE8, 3, 2, 0, 24),  // mem8[r2+24] = 42
            enc(OP_LOAD8, 5, 2, 0, 24),   // r5 = 42
            enc(OP_LOAD64, 6, 0, 0, 0),   // r6 = dos primeras palabras del programa
            enc(OP_ADDI, 0, 0, 0, 99),    // r0 = 99 (ignorado)
            enc(OP_ADD, 7, 0, 4, 0),      // r7 = r0 + r4 = 42
            enc(OP_HALT, 0, 0, 0, 0),
        ];
        let (regs, _) = assert_equiv(&prog, 65536);
        assert_eq!(regs[0], 0);
        assert_eq!(regs[4], 42);
        assert_eq!(regs[5], 42);
        assert_eq!(regs[7], 42);
    }

    #[test]
    fn jal_jmpreg_ecall_exit_equivalente() {
        // jal a subrutina que hace r1=7 y vuelve con jmpreg r31; exit con r11=5.
        let prog = vec![
            enc(OP_JAL, 31, 0, 0, 2),  // r31=1, pc=3
            enc(OP_ADDI, 11, 0, 0, 5), // r11 = 5 (código exit)
            enc(OP_ECALL, 0, 0, 0, 3), // exit
            enc(OP_ADDI, 1, 0, 0, 7),  // sub: r1 = 7
            enc(OP_JMPREG, 0, 31, 0, 0),
        ];
        let (regs, steps) = assert_equiv(&prog, 4096);
        assert_eq!(regs[1], 7);
        assert_eq!(regs[11], 5);
        assert_eq!(regs[31], 1);
        assert_eq!(steps, 5);
    }

    #[test]
    fn faults() {
        // Ecall putc = fault en run_fast.
        let putc = vec![enc(OP_ECALL, 0, 0, 0, 1), enc(OP_HALT, 0, 0, 0, 0)];
        assert!(run_fast(&putc, 4096, 100).is_err());
        // División por cero.
        let div0 = vec![enc(OP_DIVU, 1, 0, 0, 0), enc(OP_HALT, 0, 0, 0, 0)];
        assert!(run_fast(&div0, 4096, 100).is_err());
        // Opcode inválido detectado al predecodificar.
        let bad = vec![enc(0x77, 0, 0, 0, 0)];
        assert!(run_fast(&bad, 4096, 100).is_err());
        // Salto tomado fuera del programa.
        let jmp = vec![enc(OP_JMP, 0, 0, 0, 50), enc(OP_HALT, 0, 0, 0, 0)];
        assert!(run_fast(&jmp, 4096, 100).is_err());
        // Salto no tomado fuera de rango: no es fault (equivale a la referencia).
        let jz = vec![
            enc(OP_ADDI, 1, 0, 0, 1),
            enc(OP_JZ, 0, 1, 0, 50),
            enc(OP_HALT, 0, 0, 0, 0),
        ];
        assert_equiv(&jz, 4096);
        // Load fuera de rango.
        let ld = vec![enc(OP_LOAD64, 1, 0, 0, -8), enc(OP_HALT, 0, 0, 0, 0)];
        assert!(run_fast(&ld, 4096, 100).is_err());
        // Límite de pasos (bucle infinito jmp -1).
        let inf = vec![enc(OP_JMP, 0, 0, 0, -1)];
        assert!(run_fast(&inf, 4096, 1000).is_err());
        // Caída fuera del final sin halt (centinela).
        let fall = vec![enc(OP_NOP, 0, 0, 0, 0)];
        assert!(run_fast(&fall, 4096, 100).is_err());
        // Programa vacío / memoria insuficiente para copiar el programa.
        assert!(run_fast(&[], 4096, 100).is_err());
        assert!(run_fast(&sum_program(), 8, 100).is_err());
    }
}
