//! Fuzzing ligero y determinista (sin dependencias externas).
//!
//! Propiedades comprobadas sobre miles de programas generados con un PRNG
//! propio (splitmix64 + xorshift64*) y semillas fijas, por lo que cualquier
//! fallo es reproducible ejecutando el mismo test:
//!
//! 1. `decode` nunca entra en pánico con ninguna palabra de 32 bits, y si
//!    acepta una, sus campos están en rango y re-codificarla (cuando
//!    `encode` la acepta) produce una palabra decodificable con el mismo
//!    opcode.
//! 2. `verify` / `verify_only` nunca entran en pánico, ni con palabras
//!    puramente aleatorias, ni con programas estructurados, ni con
//!    mutaciones de programas válidos.
//! 3. Todo programa que verifica puede construirse en la VM y ejecutarse
//!    con un límite de pasos terminando sin pánico (halt, exit, fault o
//!    step-limit), con `r0 == 0` y sin superar el límite de pasos.
//!
//! No se usa `catch_unwind`: un pánico en el código bajo prueba debe hacer
//! fallar el test, que es exactamente lo que se quiere detectar.

use aegis_qemu::interp::{Outcome, Vm};
use aegis_qemu::isa::{decode, encode, Opcode, Word};
use aegis_qemu::verifier::{verify, verify_only};

// ---------------------------------------------------------------------------
// PRNG determinista propio (sin crates): splitmix64 para sembrar y
// xorshift64* para generar. Misma semilla => misma secuencia, siempre.
// ---------------------------------------------------------------------------

struct Rng {
    state: u64,
}

impl Rng {
    fn new(seed: u64) -> Self {
        // splitmix64: dispersa semillas parecidas (0, 1, 2, ...) y evita el
        // estado 0, que es un punto fijo de xorshift.
        let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        Rng { state: z | 1 }
    }

    fn next_u64(&mut self) -> u64 {
        // xorshift64*
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn next_u32(&mut self) -> u32 {
        (self.next_u64() >> 32) as u32
    }

    /// Entero en `0..n` (n > 0). El sesgo de módulo es irrelevante aquí.
    fn below(&mut self, n: u64) -> u64 {
        debug_assert!(n > 0);
        self.next_u64() % n
    }

    /// Entero en `lo..=hi`.
    fn range_i64(&mut self, lo: i64, hi: i64) -> i64 {
        debug_assert!(lo <= hi);
        lo + self.below((hi - lo + 1) as u64) as i64
    }

    fn chance(&mut self, num: u64, den: u64) -> bool {
        self.below(den) < num
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len() as u64) as usize]
    }
}

// ---------------------------------------------------------------------------
// Generación de programas
// ---------------------------------------------------------------------------

/// Todos los opcodes de la ISA según SPEC.md, por índice (sin asumir que
/// `Opcode` sea `Copy`/`Clone`).
fn opcode_by_index(i: u64) -> Opcode {
    match i % 23 {
        0 => Opcode::Nop,
        1 => Opcode::Add,
        2 => Opcode::Sub,
        3 => Opcode::Mul,
        4 => Opcode::DivU,
        5 => Opcode::Addi,
        6 => Opcode::And,
        7 => Opcode::Or,
        8 => Opcode::Xor,
        9 => Opcode::Sll,
        10 => Opcode::Srl,
        11 => Opcode::Slt,
        12 => Opcode::Load64,
        13 => Opcode::Store64,
        14 => Opcode::Load8,
        15 => Opcode::Store8,
        16 => Opcode::Jmp,
        17 => Opcode::Jz,
        18 => Opcode::Jnz,
        19 => Opcode::Jal,
        20 => Opcode::JmpReg,
        21 => Opcode::Ecall,
        _ => Opcode::Halt,
    }
}

/// Registro con sesgo: pocos registros reutilizados (interacciones reales,
/// incluidos r10/r11/r12 de las syscalls y r31 de retorno) y a veces
/// cualquiera de los 32, incluido r0.
fn gen_reg(rng: &mut Rng) -> u8 {
    const HOT: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 10, 11, 12, 31];
    if rng.chance(3, 4) {
        *rng.pick(&HOT)
    } else {
        rng.below(32) as u8
    }
}

/// Offset de salto tal que el destino queda dentro del programa tanto si la
/// semántica es `pc + imm` como si es `pc + 1 + imm` (SPEC fija la segunda
/// para `jal`; así el generador no depende de la interpretación de `jmp`).
fn gen_branch_imm(rng: &mut Rng, index: usize, total_len: usize) -> i16 {
    let idx = index as i64;
    let len = total_len as i64;
    // imm válido: 0 <= idx+imm < len  y  0 <= idx+1+imm < len.
    let lo = (-idx).max(-idx - 1);
    let hi = (len - 1 - idx).min(len - 2 - idx);
    // Sesgo a saltos cortos (bucles pequeños), sin salir del rango válido.
    let lo = lo.max(-8);
    let hi = hi.min(8);
    if lo > hi {
        0
    } else {
        rng.range_i64(lo, hi) as i16
    }
}

/// Una instrucción estructurada: campos no usados a cero (para que el
/// verificador la acepte), inmediatos pequeños y bases de memoria a menudo
/// r0 (dirección = imm, dentro de rango) para ejercitar también los caminos
/// de éxito de load/store, no solo los faults.
fn gen_instruction(rng: &mut Rng, index: usize, total_len: usize) -> Word {
    // Halt solo como cierre del programa; dentro sería terminar demasiado
    // pronto casi siempre. Ecall con peso bajo (putc/puts ensucian salida).
    let roll = rng.below(100);
    let (opcode, rd, rs1, rs2, imm): (Opcode, u8, u8, u8, i16) = match roll {
        0..=4 => (Opcode::Nop, 0, 0, 0, 0),
        5..=34 => {
            // ALU registro-registro.
            let op = match rng.below(10) {
                0 => Opcode::Add,
                1 => Opcode::Sub,
                2 => Opcode::Mul,
                3 => Opcode::DivU,
                4 => Opcode::And,
                5 => Opcode::Or,
                6 => Opcode::Xor,
                7 => Opcode::Sll,
                8 => Opcode::Srl,
                _ => Opcode::Slt,
            };
            (op, gen_reg(rng), gen_reg(rng), gen_reg(rng), 0)
        }
        35..=54 => {
            // addi: valores pequeños la mayoría de las veces.
            let imm = if rng.chance(4, 5) {
                rng.range_i64(-16, 32) as i16
            } else {
                rng.range_i64(-256, 255) as i16
            };
            (Opcode::Addi, gen_reg(rng), gen_reg(rng), 0, imm)
        }
        55..=69 => {
            // Memoria: base r0 la mitad de las veces, offset pequeño.
            let op = match rng.below(4) {
                0 => Opcode::Load64,
                1 => Opcode::Store64,
                2 => Opcode::Load8,
                _ => Opcode::Store8,
            };
            let base = if rng.chance(1, 2) { 0 } else { gen_reg(rng) };
            let imm = rng.range_i64(0, 64) as i16;
            (op, gen_reg(rng), base, 0, imm)
        }
        70..=84 => {
            // Saltos relativos dentro del programa.
            let imm = gen_branch_imm(rng, index, total_len);
            match rng.below(4) {
                0 => (Opcode::Jmp, 0, 0, 0, imm),
                1 => (Opcode::Jz, 0, gen_reg(rng), 0, imm),
                2 => (Opcode::Jnz, 0, gen_reg(rng), 0, imm),
                _ => (Opcode::Jal, gen_reg(rng), 0, 0, imm),
            }
        }
        85..=89 => (Opcode::JmpReg, 0, gen_reg(rng), 0, 0),
        90..=96 => {
            // Ecall: syscalls válidas casi siempre; de vez en cuando una
            // inválida, que debe ser fault, no pánico.
            let imm = if rng.chance(9, 10) {
                *rng.pick(&[1i16, 1, 2, 4, 4, 3, 5])
            } else {
                *rng.pick(&[0i16, 6, 99, -1])
            };
            (Opcode::Ecall, 0, 0, 0, imm)
        }
        _ => (Opcode::Halt, 0, 0, 0, 0),
    };
    match encode(opcode, rd, rs1, rs2, imm) {
        Some(word) => word,
        // Con campos en rango encode no debería rechazar; si lo hace, un
        // nop mantiene el programa bien formado y el test sigue siendo
        // válido (la propiedad de encode se comprueba aparte).
        None => encode(Opcode::Nop, 0, 0, 0, 0).unwrap_or(0),
    }
}

/// Programa estructurado de `body_len` instrucciones + halt final.
fn gen_program(rng: &mut Rng) -> Vec<Word> {
    let body_len = 1 + rng.below(48) as usize;
    let total_len = body_len + 1;
    let mut program: Vec<Word> = (0..body_len)
        .map(|i| gen_instruction(rng, i, total_len))
        .collect();
    program.push(encode(Opcode::Halt, 0, 0, 0, 0).unwrap_or(0xFF00_0000));
    program
}

/// Mutaciones: volteo de bits, sustitución por palabra aleatoria, truncado
/// y extensión. La mayoría romperá la verificación; las que no, deben
/// ejecutarse sin pánico.
fn mutate(rng: &mut Rng, program: &mut Vec<Word>) {
    let mutations = 1 + rng.below(4);
    for _ in 0..mutations {
        if program.is_empty() {
            program.push(rng.next_u32());
            continue;
        }
        let idx = rng.below(program.len() as u64) as usize;
        match rng.below(5) {
            0 => program[idx] ^= 1u32 << rng.below(32),
            1 => program[idx] = rng.next_u32(),
            2 => {
                // Opcode aleatorio conservando el resto de campos.
                let op = rng.below(256) as u32;
                program[idx] = (program[idx] & 0x00FF_FFFF) | (op << 24);
            }
            3 => {
                if program.len() > 1 {
                    program.truncate(1 + rng.below(program.len() as u64) as usize);
                }
            }
            _ => program.push(rng.next_u32()),
        }
    }
}

// ---------------------------------------------------------------------------
// Propiedad central: verificar y, si verifica, ejecutar con límite
// ---------------------------------------------------------------------------

const MEM_BYTES: usize = 4096;
const MAX_STEPS: u64 = 1_000;

/// Devuelve `true` si el programa verificó (y por tanto se ejecutó).
fn check_program(program: &[Word], context: &str) -> bool {
    // verify y verify_only deben coincidir y no entrar en pánico.
    let verified = verify(program);
    let verified_only = verify_only(program);
    assert_eq!(
        verified.is_ok(),
        verified_only.is_ok(),
        "{context}: verify y verify_only discrepan en {program:08x?}"
    );

    let decoded = match verified {
        Ok(decoded) => decoded,
        Err(_) => return false,
    };
    assert_eq!(
        decoded.len(),
        program.len(),
        "{context}: verify devolvió {} decodificadas para {} palabras",
        decoded.len(),
        program.len()
    );
    for (i, d) in decoded.iter().enumerate() {
        assert!(
            d.rd < 32 && d.rs1 < 32 && d.rs2 < 32,
            "{context}: registro fuera de rango en {i}"
        );
        assert!(
            (-256..=255).contains(&d.imm),
            "{context}: imm9 fuera de rango en {i}: {}",
            d.imm
        );
    }

    // Si verifica, la VM debe aceptarlo (memoria de sobra para el programa)
    // y ejecutarlo hasta un Outcome sin pánico ni bucle infinito: el
    // límite de pasos es la garantía de terminación bajo prueba.
    let mut vm = match Vm::new(program.to_vec(), MEM_BYTES) {
        Ok(vm) => vm,
        Err(e) => panic!("{context}: Vm::new rechazó un programa verificado {program:08x?}: {e}"),
    };
    let outcome = vm.run(MAX_STEPS);
    match outcome {
        Outcome::Halted | Outcome::Exited(_) | Outcome::StepLimit | Outcome::Fault(_) => {}
    }
    assert_eq!(
        vm.regs[0], 0,
        "{context}: r0 dejó de ser 0 tras {program:08x?}"
    );
    assert!(
        vm.steps <= MAX_STEPS + 1,
        "{context}: steps={} supera el límite {MAX_STEPS} en {program:08x?}",
        vm.steps
    );
    true
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn decode_never_panics_on_random_words() {
    let mut rng = Rng::new(0xAE61_5EED);
    let mut accepted = 0u64;
    for i in 0..200_000u64 {
        // Mezcla: palabra totalmente aleatoria y palabra con opcode
        // plausible pero campos aleatorios (más probabilidad de decodificar).
        let word = if i % 2 == 0 {
            rng.next_u32()
        } else {
            let op = opcode_by_index(rng.below(23)) as u32;
            (op << 24) | (rng.next_u32() & 0x00FF_FFFF)
        };
        if let Ok(d) = decode(word) {
            accepted += 1;
            assert!(
                d.rd < 32 && d.rs1 < 32 && d.rs2 < 32,
                "registro fuera de rango: {word:08x}"
            );
            assert!(
                (-256..=255).contains(&d.imm),
                "imm fuera de rango: {word:08x} -> {}",
                d.imm
            );
            // Re-codificar los campos decodificados nunca debe entrar en
            // pánico; si encode acepta, el resultado debe decodificar con
            // el mismo opcode (los campos no usados pueden normalizarse).
            if let Some(reencoded) = encode(d.opcode, d.rd, d.rs1, d.rs2, d.imm) {
                match decode(reencoded) {
                    Ok(d2) => assert_eq!(
                        d2.opcode as u8, d.opcode as u8,
                        "roundtrip cambió el opcode: {word:08x} -> {reencoded:08x}"
                    ),
                    Err(_) => {
                        panic!("encode produjo una palabra no decodificable: {reencoded:08x}")
                    }
                }
            }
        }
    }
    // El test no debe ser vacío: con opcode plausible, miles decodifican.
    assert!(
        accepted > 10_000,
        "solo {accepted} palabras decodificaron; generador sospechoso"
    );
}

#[test]
fn encode_never_panics_on_random_fields() {
    let mut rng = Rng::new(0xE11C_0DE5);
    for _ in 0..50_000 {
        // Campos a veces fuera de rango a propósito (rd/rs hasta 63,
        // imm más allá de imm9): encode debe devolver None, no pánico.
        let opcode = opcode_by_index(rng.below(23));
        let rd = rng.below(64) as u8;
        let rs1 = rng.below(64) as u8;
        let rs2 = rng.below(64) as u8;
        let imm = rng.range_i64(-600, 600) as i16;
        if let Some(word) = encode(opcode, rd, rs1, rs2, imm) {
            // Toda palabra producida por encode debe ser decodificable.
            assert!(
                decode(word).is_ok(),
                "encode produjo {word:08x}, no decodificable"
            );
        }
    }
}

#[test]
fn structured_programs_verify_and_run_without_panic() {
    let mut rng = Rng::new(0x57A0_C7ED);
    let mut verified = 0u64;
    const PROGRAMS: u64 = 4_000;
    for i in 0..PROGRAMS {
        let program = gen_program(&mut rng);
        if check_program(&program, &format!("estructurado #{i}")) {
            verified += 1;
        }
    }
    // El generador pone los campos no usados a cero y los saltos dentro de
    // rango: la inmensa mayoría debe verificar. Si no, o el generador o el
    // verificador se han desviado de SPEC.md, y este test dejaría de
    // ejercitar el intérprete.
    assert!(
        verified > PROGRAMS * 9 / 10,
        "solo {verified}/{PROGRAMS} programas estructurados verificaron"
    );
}

#[test]
fn mutated_programs_never_panic() {
    let mut rng = Rng::new(0x9A7A_7105);
    let mut verified = 0u64;
    const PROGRAMS: u64 = 4_000;
    for i in 0..PROGRAMS {
        let mut program = gen_program(&mut rng);
        mutate(&mut rng, &mut program);
        if check_program(&program, &format!("mutado #{i}")) {
            verified += 1;
        }
    }
    // Algunas mutaciones son inocuas (p. ej. cambiar un registro): debe
    // haber una cantidad no trivial que siga verificando y ejecutándose.
    assert!(
        verified > 100,
        "solo {verified}/{PROGRAMS} mutados verificaron"
    );
}

#[test]
fn purely_random_programs_never_panic() {
    let mut rng = Rng::new(0x12A0_D0A5);
    let mut verified = 0u64;
    for i in 0..4_000u64 {
        let len = rng.below(33) as usize; // incluye el programa vacío
        let program: Vec<Word> = (0..len).map(|_| rng.next_u32()).collect();
        if check_program(&program, &format!("aleatorio #{i}")) {
            verified += 1;
        }
    }
    // No se exige que ninguno verifique (es improbable); solo que ninguno
    // haya entrado en pánico, cosa que ya garantiza llegar hasta aquí.
    let _ = verified;
}

#[test]
fn edge_cases_terminate() {
    // Vacío: no verifica.
    assert!(verify(&[]).is_err());
    assert!(verify_only(&[]).is_err());

    // Halt solo: verifica y termina halted.
    let halt = encode(Opcode::Halt, 0, 0, 0, 0).expect("encode halt");
    assert!(check_program(&[halt], "halt solo"));
    let mut vm = Vm::new(vec![halt], MEM_BYTES).expect("vm halt");
    assert!(matches!(vm.run(10), Outcome::Halted));

    // Nop solo: salirse del programa debe terminar (fault o halt), nunca
    // pánico ni step-limit con pasos de sobra.
    let nop = encode(Opcode::Nop, 0, 0, 0, 0).expect("encode nop");
    if check_program(&[nop], "nop solo") {
        let mut vm = Vm::new(vec![nop], MEM_BYTES).expect("vm nop");
        assert!(
            !matches!(vm.run(10), Outcome::StepLimit),
            "un nop no debería agotar 10 pasos"
        );
    }

    // Bucle infinito explícito (jmp a sí mismo, imm=-1 si pc+1+imm o
    // imm=0 si pc+imm; se prueban ambas codificaciones): debe cortar por
    // step-limit o fault, sin colgarse.
    for imm in [-1i16, 0] {
        if let Some(jmp) = encode(Opcode::Jmp, 0, 0, 0, imm) {
            let program = [jmp, halt];
            if verify(&program).is_ok() {
                let mut vm = Vm::new(program.to_vec(), MEM_BYTES).expect("vm bucle");
                let outcome = vm.run(100);
                // imm=-1 es el bucle consigo mismo con pc+1+imm (SPEC);
                // imm=0 cae en el halt siguiente. En ambos casos `run`
                // debe volver: ni cuelgue ni pánico.
                assert!(
                    matches!(
                        outcome,
                        Outcome::StepLimit | Outcome::Fault(_) | Outcome::Halted
                    ),
                    "bucle infinito no cortado por el límite (imm={imm})"
                );
                assert!(vm.steps <= 101, "steps={} con límite 100", vm.steps);
            }
        }
    }

    // Cada opcode en solitario con campos a cero, seguido de halt: o no
    // verifica, o se ejecuta sin pánico.
    for i in 0..23 {
        if let Some(word) = encode(opcode_by_index(i), 0, 0, 0, 0) {
            check_program(&[word, halt], &format!("opcode #{i} solo"));
        }
    }
}
