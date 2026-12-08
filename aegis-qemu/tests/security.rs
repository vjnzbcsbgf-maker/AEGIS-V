//! Tests de seguridad (subagente 23/30): el verificador, la memoria guest,
//! las capabilities y el intérprete deben rechazar / fallar de forma
//! controlada (fault), nunca con panic ni con acceso fuera de rango.
//!
//! Solo usa las APIs exactas de SPEC.md. No asume `Debug`/`PartialEq` en
//! los enums públicos: todo se comprueba con `match`/`matches!`.

use aegis_qemu::caps::CapabilityTable;
use aegis_qemu::interp::{Outcome, Vm};
use aegis_qemu::isa::Word;
use aegis_qemu::verifier::{verify, verify_only, VerifyError};

// ---------------------------------------------------------------------------
// Helpers de encoding: opcode[31:24] rd[23:19] rs1[18:14] rs2[13:9] imm9[8:0]
// ---------------------------------------------------------------------------

const OP_NOP: u8 = 0x00;
const OP_ADD: u8 = 0x01;
const OP_DIVU: u8 = 0x04;
const OP_ADDI: u8 = 0x05;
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

fn enc(opcode: u8, rd: u8, rs1: u8, rs2: u8, imm: i16) -> Word {
    assert!((-256..=255).contains(&imm), "imm9 fuera de rango: {imm}");
    assert!(rd < 32 && rs1 < 32 && rs2 < 32, "registro fuera de rango");
    ((opcode as u32) << 24)
        | ((rd as u32) << 19)
        | ((rs1 as u32) << 14)
        | ((rs2 as u32) << 9)
        | ((imm as u32) & 0x1FF)
}

fn halt() -> Word {
    enc(OP_HALT, 0, 0, 0, 0)
}

fn verify_err(program: &[Word]) -> VerifyError {
    match verify(program) {
        Ok(_) => panic!("verify aceptó un programa que debía rechazar"),
        Err(e) => e,
    }
}

fn vm(program: Vec<Word>, mem_bytes: usize) -> Vm {
    match Vm::new(program, mem_bytes) {
        Ok(v) => v,
        Err(e) => panic!("Vm::new rechazó un programa válido: {e}"),
    }
}

/// Ejecuta y exige `Outcome::Fault` (ni panic, ni Halted, ni StepLimit).
fn run_expect_fault(v: &mut Vm) {
    match v.run(1_000) {
        Outcome::Fault(_) => {}
        Outcome::Halted => panic!("se esperaba Fault, la VM hizo Halt"),
        Outcome::Exited(code) => panic!("se esperaba Fault, la VM salió con código {code}"),
        Outcome::StepLimit => panic!("se esperaba Fault, la VM agotó los pasos"),
    }
}

// ---------------------------------------------------------------------------
// Verificador: opcode inválido
// ---------------------------------------------------------------------------

#[test]
fn verifier_rejects_invalid_opcodes() {
    // Huecos del mapa de opcodes de SPEC.md.
    for bad in [0x0Cu8, 0x0F, 0x14, 0x1F, 0x25, 0x2F, 0x31, 0x40, 0x80, 0xFE] {
        let program = [enc(bad, 0, 0, 0, 0), halt()];
        match verify_err(&program) {
            VerifyError::Decode { index } => assert_eq!(index, 0, "opcode {bad:#04x}"),
            _ => panic!("opcode {bad:#04x}: se esperaba VerifyError::Decode"),
        }
        assert!(
            verify_only(&program).is_err(),
            "verify_only aceptó opcode {bad:#04x}"
        );
    }
}

#[test]
fn verifier_rejects_invalid_opcode_at_its_index() {
    // El error debe señalar la instrucción mala, no la primera.
    let program = [
        enc(OP_NOP, 0, 0, 0, 0),
        enc(OP_ADDI, 1, 0, 0, 7),
        enc(0x7E, 0, 0, 0, 0),
        halt(),
    ];
    match verify_err(&program) {
        VerifyError::Decode { index } => assert_eq!(index, 2),
        _ => panic!("se esperaba VerifyError::Decode en el índice 2"),
    }
}

#[test]
fn verifier_rejects_empty_program() {
    match verify_err(&[]) {
        VerifyError::Empty => {}
        _ => panic!("se esperaba VerifyError::Empty"),
    }
    assert!(verify_only(&[]).is_err());
}

#[test]
fn vm_new_rejects_unverifiable_program() {
    // La VM no debe ni construirse con bytecode que el verificador rechaza.
    assert!(Vm::new(vec![enc(0x0C, 0, 0, 0, 0), halt()], 64).is_err());
    assert!(Vm::new(vec![], 64).is_err());
}

// ---------------------------------------------------------------------------
// Verificador: campos no usados deben ser cero
// ---------------------------------------------------------------------------

#[test]
fn verifier_rejects_unused_fields() {
    // (descripción, palabra con un campo que esa instrucción no usa != 0)
    let cases: &[(&str, Word)] = &[
        ("nop con rd", enc(OP_NOP, 1, 0, 0, 0)),
        ("nop con rs1", enc(OP_NOP, 0, 1, 0, 0)),
        ("nop con rs2", enc(OP_NOP, 0, 0, 1, 0)),
        ("nop con imm", enc(OP_NOP, 0, 0, 0, 1)),
        ("halt con rd", enc(OP_HALT, 1, 0, 0, 0)),
        ("halt con imm", enc(OP_HALT, 0, 0, 0, -1)),
        // ALU registro-registro: imm no se usa.
        ("add con imm", enc(OP_ADD, 3, 1, 2, 5)),
        ("divu con imm", enc(OP_DIVU, 3, 1, 2, -1)),
        // addi / load / store: rs2 no se usa.
        ("addi con rs2", enc(OP_ADDI, 3, 1, 2, 5)),
        ("load64 con rs2", enc(OP_LOAD64, 3, 1, 2, 0)),
        ("store64 con rs2", enc(OP_STORE64, 3, 1, 2, 0)),
        ("load8 con rs2", enc(OP_LOAD8, 3, 1, 2, 0)),
        ("store8 con rs2", enc(OP_STORE8, 3, 1, 2, 0)),
        // Saltos relativos: solo imm (jmp) o rs1+imm (jz/jnz) o rd+imm (jal).
        ("jmp con rd", enc(OP_JMP, 1, 0, 0, 0)),
        ("jmp con rs1", enc(OP_JMP, 0, 1, 0, 0)),
        ("jz con rd", enc(OP_JZ, 1, 2, 0, 0)),
        ("jz con rs2", enc(OP_JZ, 0, 2, 3, 0)),
        ("jnz con rd", enc(OP_JNZ, 1, 2, 0, 0)),
        ("jal con rs1", enc(OP_JAL, 31, 1, 0, 0)),
        ("jal con rs2", enc(OP_JAL, 31, 0, 1, 0)),
        // jmpreg: solo rs1.
        ("jmpreg con rd", enc(OP_JMPREG, 1, 31, 0, 0)),
        ("jmpreg con rs2", enc(OP_JMPREG, 0, 31, 1, 0)),
        ("jmpreg con imm", enc(OP_JMPREG, 0, 31, 0, 1)),
        // ecall: solo imm (nº de syscall).
        ("ecall con rd", enc(OP_ECALL, 1, 0, 0, 1)),
        ("ecall con rs1", enc(OP_ECALL, 0, 1, 0, 1)),
        ("ecall con rs2", enc(OP_ECALL, 0, 0, 1, 1)),
    ];
    for (name, word) in cases {
        // Se coloca en el índice 1 para comprobar también el índice reportado.
        let program = [enc(OP_NOP, 0, 0, 0, 0), *word, halt()];
        match verify_err(&program) {
            VerifyError::UnusedFields { index } => {
                assert_eq!(index, 1, "{name}: índice incorrecto")
            }
            _ => panic!("{name}: se esperaba VerifyError::UnusedFields"),
        }
    }
}

#[test]
fn verifier_accepts_used_fields() {
    // Control positivo: los mismos campos a cero / usados sí verifican.
    let program = [
        enc(OP_ADDI, 1, 0, 0, 10),
        enc(OP_ADD, 3, 1, 1, 0),
        enc(OP_LOAD64, 4, 1, 0, -8),
        enc(OP_STORE64, 4, 1, 0, 8),
        enc(OP_JZ, 0, 3, 0, 1), // salta el nop siguiente si r3 == 0
        enc(OP_NOP, 0, 0, 0, 0),
        enc(OP_ECALL, 0, 0, 0, 1),
        halt(),
    ];
    assert!(verify(&program).is_ok());
    assert!(verify_only(&program).is_ok());
}

// ---------------------------------------------------------------------------
// Verificador: saltos fuera del programa
// ---------------------------------------------------------------------------

#[test]
fn verifier_rejects_branch_out_of_bounds() {
    // target = pc + 1 + imm. Programa de 2 palabras: targets válidos 0 y 1.
    let cases: &[(&str, Word, i64)] = &[
        ("jmp más allá del final", enc(OP_JMP, 0, 0, 0, 5), 6),
        ("jmp justo al final (== len)", enc(OP_JMP, 0, 0, 0, 1), 2),
        ("jmp antes del inicio", enc(OP_JMP, 0, 0, 0, -2), -1),
        ("jmp muy negativo", enc(OP_JMP, 0, 0, 0, -256), -255),
        ("jz fuera", enc(OP_JZ, 0, 1, 0, 100), 101),
        ("jnz fuera", enc(OP_JNZ, 0, 1, 0, -10), -9),
        ("jal fuera", enc(OP_JAL, 31, 0, 0, 2), 3),
        ("jal antes del inicio", enc(OP_JAL, 31, 0, 0, -2), -1),
    ];
    for (name, word, target) in cases {
        let program = [*word, halt()];
        match verify_err(&program) {
            VerifyError::BranchOutOfBounds { index, target: got } => {
                assert_eq!(index, 0, "{name}: índice incorrecto");
                assert_eq!(got, *target, "{name}: target incorrecto");
            }
            _ => panic!("{name}: se esperaba VerifyError::BranchOutOfBounds"),
        }
    }
}

#[test]
fn verifier_branch_bounds_depend_on_pc() {
    // El mismo imm es válido o no según la posición de la instrucción.
    // jz en el índice 2 con imm -3 -> target 0: válido (bucle).
    let ok = [
        enc(OP_ADDI, 1, 1, 0, -1),
        enc(OP_NOP, 0, 0, 0, 0),
        enc(OP_JNZ, 0, 1, 0, -3),
        halt(),
    ];
    assert!(verify(&ok).is_ok());

    // jz en el índice 2 con imm -4 -> target -1: fuera.
    let bad = [
        enc(OP_ADDI, 1, 1, 0, -1),
        enc(OP_NOP, 0, 0, 0, 0),
        enc(OP_JNZ, 0, 1, 0, -4),
        halt(),
    ];
    match verify_err(&bad) {
        VerifyError::BranchOutOfBounds { index, target } => {
            assert_eq!(index, 2);
            assert_eq!(target, -1);
        }
        _ => panic!("se esperaba VerifyError::BranchOutOfBounds en el índice 2"),
    }

    // Saltar a la última instrucción (halt) sí es válido.
    let to_last = [enc(OP_JMP, 0, 0, 0, 0), halt()];
    assert!(verify(&to_last).is_ok());
    // Saltarse a sí mismo (bucle infinito) verifica; lo corta el step limit.
    let self_loop = [enc(OP_JMP, 0, 0, 0, -1), halt()];
    assert!(verify(&self_loop).is_ok());
}

// ---------------------------------------------------------------------------
// Memoria: load/store fuera de rango = fault, sin panic ni efectos parciales
// ---------------------------------------------------------------------------

const MEM: usize = 64;

#[test]
fn load64_out_of_range_faults() {
    // Dirección base en r1; destino r2 con centinela que no debe cambiar.
    for addr in [
        MEM as u64,       // justo al final
        MEM as u64 - 7,   // solapa el final: 57..65
        MEM as u64 + 100, // muy fuera
        u64::MAX,         // extremo
        u64::MAX - 3,     // addr+8 desbordaría si se sumara sin checked
    ] {
        let mut v = vm(vec![enc(OP_LOAD64, 2, 1, 0, 0), halt()], MEM);
        v.regs[1] = addr;
        v.regs[2] = 0xDEAD_BEEF;
        run_expect_fault(&mut v);
        assert_eq!(v.regs[2], 0xDEAD_BEEF, "load64 @{addr} tocó el destino");
    }
}

#[test]
fn load64_address_arithmetic_overflow_faults() {
    // regs[rs1] + imm no debe dar la vuelta (wrap) a una dirección válida.
    let mut v = vm(vec![enc(OP_LOAD64, 2, 1, 0, 1), halt()], MEM);
    v.regs[1] = u64::MAX; // MAX + 1 envolvería a 0
    run_expect_fault(&mut v);

    // Dirección negativa vía imm: 0 + (-1) no es una dirección válida.
    let mut v = vm(vec![enc(OP_LOAD64, 2, 1, 0, -1), halt()], MEM);
    v.regs[1] = 0;
    run_expect_fault(&mut v);
}

#[test]
fn store64_out_of_range_faults_without_partial_write() {
    for addr in [MEM as u64, MEM as u64 - 7, MEM as u64 + 100, u64::MAX] {
        // store64 r2, 0(r1): rd = registro valor, rs1 = base.
        let mut v = vm(vec![enc(OP_STORE64, 2, 1, 0, 0), halt()], MEM);
        v.regs[1] = addr;
        v.regs[2] = 0xFFFF_FFFF_FFFF_FFFF;
        let before = v.mem.data.clone();
        run_expect_fault(&mut v);
        assert_eq!(
            v.mem.data, before,
            "store64 @{addr} modificó la memoria pese al fault"
        );
    }
}

#[test]
fn load8_store8_out_of_range_fault() {
    let mut v = vm(vec![enc(OP_LOAD8, 2, 1, 0, 0), halt()], MEM);
    v.regs[1] = MEM as u64; // primer byte fuera
    v.regs[2] = 0xAB;
    run_expect_fault(&mut v);
    assert_eq!(v.regs[2], 0xAB);

    let mut v = vm(vec![enc(OP_STORE8, 2, 1, 0, 0), halt()], MEM);
    v.regs[1] = u64::MAX;
    v.regs[2] = 0xFF;
    let before = v.mem.data.clone();
    run_expect_fault(&mut v);
    assert_eq!(v.mem.data, before, "store8 fuera de rango escribió algo");

    // store8 con imm que empuja la dirección fuera: (MEM-1) + 1 == MEM.
    let mut v = vm(vec![enc(OP_STORE8, 2, 1, 0, 1), halt()], MEM);
    v.regs[1] = MEM as u64 - 1;
    v.regs[2] = 0xFF;
    let before = v.mem.data.clone();
    run_expect_fault(&mut v);
    assert_eq!(v.mem.data, before);
}

#[test]
fn load_store_at_exact_boundary_succeed() {
    // Control positivo: el último rango válido sí funciona (sin alineación).
    let mut v = vm(
        vec![
            enc(OP_STORE64, 2, 1, 0, 0), // mem[55..63] = r2 (no alineado)
            enc(OP_LOAD64, 3, 1, 0, 0),  // r3 = mem[55..63]
            enc(OP_STORE8, 2, 1, 0, 8),  // mem[63] = byte bajo de r2
            enc(OP_LOAD8, 4, 1, 0, 8),   // r4 = mem[63]
            halt(),
        ],
        MEM,
    );
    v.regs[1] = (MEM - 9) as u64; // 55; 55+8 = 63, último byte válido
    v.regs[2] = 0x0102_0304_0506_0708;
    match v.run(100) {
        Outcome::Halted => {}
        Outcome::Fault(e) => panic!("acceso en el borde válido dio fault: {e}"),
        _ => panic!("se esperaba Halted"),
    }
    assert_eq!(v.regs[3], 0x0102_0304_0506_0708);
    assert_eq!(v.regs[4], 0x08);
}

// ---------------------------------------------------------------------------
// Capabilities: revocada no valida ni resucita
// ---------------------------------------------------------------------------

#[test]
fn capability_valid_then_revoked() {
    let mut caps = CapabilityTable::new();
    let h = caps.issue(0x1000, 0x100, true, true);
    assert!(caps.check(h, 0x1000, 8, false), "lectura válida rechazada");
    assert!(caps.check(h, 0x1000, 8, true), "escritura válida rechazada");
    // Borde exacto: [base, base+len) completo es válido.
    assert!(caps.check(h, 0x1000, 0x100, false));
    assert!(caps.check(h, 0x10F8, 8, true));

    caps.revoke(h);
    assert!(!caps.check(h, 0x1000, 8, false), "capability revocada lee");
    assert!(
        !caps.check(h, 0x1000, 8, true),
        "capability revocada escribe"
    );
    assert!(!caps.check(h, 0x1000, 1, false));

    // Revocar dos veces / revocar un handle inexistente: sin panic.
    caps.revoke(h);
    caps.revoke(u64::MAX);
    assert!(!caps.check(h, 0x1000, 8, false));
}

#[test]
fn revoked_capability_does_not_resurrect_on_reissue() {
    let mut caps = CapabilityTable::new();
    let old = caps.issue(0x2000, 0x40, true, true);
    caps.revoke(old);

    // Emitir otra capability sobre el mismo rango no debe reactivar la vieja:
    // el handle antiguo sigue muerto aunque exista una nueva equivalente.
    let new = caps.issue(0x2000, 0x40, true, true);
    assert_ne!(old, new, "el handle revocado fue reutilizado");
    assert!(
        !caps.check(old, 0x2000, 8, false),
        "la capability revocada resucitó al emitir otra"
    );
    assert!(caps.check(new, 0x2000, 8, false), "la nueva debe validar");

    // Y revocar la nueva tampoco revive la vieja.
    caps.revoke(new);
    assert!(!caps.check(old, 0x2000, 8, false));
    assert!(!caps.check(new, 0x2000, 8, false));
}

#[test]
fn revoke_all_kills_everything_and_stays_dead() {
    let mut caps = CapabilityTable::new();
    let a = caps.issue(0x0000, 0x100, true, false);
    let b = caps.issue(0x1000, 0x100, false, true);
    assert!(caps.check(a, 0, 8, false));
    assert!(caps.check(b, 0x1000, 8, true));

    caps.revoke_all();
    assert!(!caps.check(a, 0, 8, false), "revoke_all dejó viva a");
    assert!(!caps.check(b, 0x1000, 8, true), "revoke_all dejó viva b");

    // Emitir después de revoke_all funciona, pero los handles viejos no vuelven.
    let c = caps.issue(0x0000, 0x100, true, false);
    assert!(caps.check(c, 0, 8, false));
    assert!(!caps.check(a, 0, 8, false), "a resucitó tras revoke_all");
    assert!(
        !caps.check(b, 0x1000, 8, true),
        "b resucitó tras revoke_all"
    );
}

#[test]
fn capability_permissions_and_bounds() {
    let mut caps = CapabilityTable::new();
    let ro = caps.issue(0x4000, 0x10, true, false);
    let wo = caps.issue(0x5000, 0x10, false, true);
    let none = caps.issue(0x6000, 0x10, false, false);

    assert!(caps.check(ro, 0x4000, 4, false));
    assert!(
        !caps.check(ro, 0x4000, 4, true),
        "read-only permite escribir"
    );
    assert!(caps.check(wo, 0x5000, 4, true));
    assert!(!caps.check(wo, 0x5000, 4, false), "write-only permite leer");
    assert!(!caps.check(none, 0x6000, 1, false));
    assert!(!caps.check(none, 0x6000, 1, true));

    // Fuera de rango: antes, después y solapando el borde.
    assert!(!caps.check(ro, 0x3FF8, 8, false), "acceso antes de la base");
    assert!(!caps.check(ro, 0x4010, 1, false), "acceso tras el final");
    assert!(
        !caps.check(ro, 0x400C, 8, false),
        "acceso que solapa el final"
    );
    assert!(
        !caps.check(ro, 0x4000, 0x11, false),
        "len mayor que la capability"
    );

    // addr + len con overflow no debe envolver a un rango válido.
    assert!(!caps.check(ro, u64::MAX - 3, 8, false));
    assert!(!caps.check(ro, 0x4000, u64::MAX, false));
}

#[test]
fn unknown_capability_handles_never_validate() {
    let mut caps = CapabilityTable::new();
    // Sin emitir nada, ningún handle valida.
    assert!(!caps.check(0, 0, 1, false));
    assert!(!caps.check(1, 0, 1, false));
    assert!(!caps.check(u64::MAX, 0, 1, false));

    let h = caps.issue(0, 0x1000, true, true);
    // Handles vecinos / inventados no heredan los permisos del válido.
    assert!(!caps.check(h.wrapping_add(1), 0, 1, false));
    assert!(!caps.check(h.wrapping_add(1000), 0, 1, true));
    assert!(!caps.check(u64::MAX, 0, 1, false));
}

// ---------------------------------------------------------------------------
// División por cero = fault, sin panic
// ---------------------------------------------------------------------------

#[test]
fn div_by_zero_faults() {
    let mut v = vm(vec![enc(OP_DIVU, 3, 1, 2, 0), halt()], MEM);
    v.regs[1] = 100;
    v.regs[2] = 0;
    v.regs[3] = 0x5EED;
    run_expect_fault(&mut v);
    assert_eq!(v.regs[3], 0x5EED, "div por cero tocó el destino");
}

#[test]
fn div_by_r0_faults_and_normal_div_works() {
    // r0 siempre es 0: dividir por r0 es dividir por cero.
    let mut v = vm(vec![enc(OP_DIVU, 3, 1, 0, 0), halt()], MEM);
    v.regs[1] = 100;
    run_expect_fault(&mut v);

    // 0 / 0 también es fault, no 0.
    let mut v = vm(vec![enc(OP_DIVU, 3, 1, 2, 0), halt()], MEM);
    v.regs[1] = 0;
    v.regs[2] = 0;
    run_expect_fault(&mut v);

    // Control positivo.
    let mut v = vm(vec![enc(OP_DIVU, 3, 1, 2, 0), halt()], MEM);
    v.regs[1] = 100;
    v.regs[2] = 7;
    match v.run(100) {
        Outcome::Halted => {}
        _ => panic!("división válida no terminó en Halt"),
    }
    assert_eq!(v.regs[3], 14);
}

// ---------------------------------------------------------------------------
// Ecall desconocido = fault
// ---------------------------------------------------------------------------

#[test]
fn unknown_ecall_faults() {
    // Válidos: 1 putc, 2 getc, 3 exit, 4 ticks, 5 puts, 6 syscall Linux.
    for code in [0i16, 7, 42, 255, -1, -256] {
        let mut v = vm(vec![enc(OP_ECALL, 0, 0, 0, code), halt()], MEM);
        run_expect_fault(&mut v);
    }
}

#[test]
fn known_ecalls_still_work() {
    // putc('A') vía r11, luego halt: salida exactamente "A".
    let mut v = vm(
        vec![
            enc(OP_ADDI, 11, 0, 0, 65),
            enc(OP_ECALL, 0, 0, 0, 1),
            halt(),
        ],
        MEM,
    );
    match v.run(100) {
        Outcome::Halted => {}
        Outcome::Fault(e) => panic!("ecall putc válido dio fault: {e}"),
        _ => panic!("se esperaba Halted tras putc"),
    }
    assert_eq!(v.devices.uart.output, vec![b'A']);

    // exit(código en r11).
    let mut v = vm(
        vec![enc(OP_ADDI, 11, 0, 0, 7), enc(OP_ECALL, 0, 0, 0, 3), halt()],
        MEM,
    );
    match v.run(100) {
        Outcome::Exited(7) => {}
        _ => panic!("se esperaba Exited(7)"),
    }
}

// ---------------------------------------------------------------------------
// Extra: salto indirecto fuera del programa y bucle infinito acotado
// ---------------------------------------------------------------------------

#[test]
fn jmpreg_out_of_bounds_faults() {
    // El verificador no puede conocer el destino de jmpreg: debe fallar
    // en runtime, sin panic ni ejecutar fuera del programa.
    for target in [2u64, 3, 1_000, u64::MAX] {
        let mut v = vm(vec![enc(OP_JMPREG, 0, 1, 0, 0), halt()], MEM);
        v.regs[1] = target;
        run_expect_fault(&mut v);
    }

    // Control positivo: jmpreg a la instrucción halt.
    let mut v = vm(vec![enc(OP_JMPREG, 0, 1, 0, 0), halt()], MEM);
    v.regs[1] = 1;
    match v.run(100) {
        Outcome::Halted => {}
        _ => panic!("jmpreg válido no terminó en Halt"),
    }
}

#[test]
fn infinite_loop_hits_step_limit_not_hang() {
    let mut v = vm(vec![enc(OP_JMP, 0, 0, 0, -1), halt()], MEM);
    match v.run(50) {
        Outcome::StepLimit => {}
        _ => panic!("bucle infinito no cortó por step limit"),
    }
}
