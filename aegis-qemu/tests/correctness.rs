//! Tests de integración de corrección para AEGIS-QEMU.
//!
//! Cubren, usando solo las APIs públicas del SPEC.md:
//! aritmética/lógica/shifts/slt, r0 inmutable, saltos (jmp/jz/jnz/jal/ret/
//! jmpreg), load/store 64 y 8 (LE, sin alineación, faults fuera de rango),
//! ecall (putc/getc/exit/ticks/puts), assembler (etiquetas, comentarios,
//! pseudo-instrucciones, .asciz, errores), AegisLang (let/asignación/while/
//! if-else/print/putc/return/comparaciones), shell invitada con
//! "help\nexit\n", equivalencia threaded vs interp, y las piezas base
//! (isa encode/decode, verifier, caps, memory, uart, timer, devices,
//! loader, bench).
//!
//! Nota: no se asume `PartialEq`/`Debug` en `Outcome`/`Opcode`/`VerifyError`
//! (el SPEC no lo promete); se usa `matches!`.

use aegis_qemu::assembler::assemble;
use aegis_qemu::bench::{fib_program, loop_program};
use aegis_qemu::caps::CapabilityTable;
use aegis_qemu::devices::Devices;
use aegis_qemu::guest::shell_image;
use aegis_qemu::interp::{Outcome, Vm};
use aegis_qemu::isa::{decode, encode, Opcode, Word};
use aegis_qemu::lang::compile;
use aegis_qemu::loader::{load_words, words_to_bytes};
use aegis_qemu::memory::GuestMemory;
use aegis_qemu::threaded::run_fast;
use aegis_qemu::timer::Timer;
use aegis_qemu::uart::Uart;
use aegis_qemu::verifier::{verify, verify_only, VerifyError};

const MEM: usize = 16_384;
const MAX_STEPS: u64 = 1_000_000;

// ---------------------------------------------------------------- helpers

fn w(op: Opcode, rd: u8, rs1: u8, rs2: u8, imm: i16) -> Word {
    encode(op, rd, rs1, rs2, imm).expect("encode válido")
}

fn run_words(program: Vec<Word>) -> (Vm, Outcome) {
    let mut vm = Vm::new(program, MEM).expect("Vm::new");
    let outcome = vm.run(MAX_STEPS);
    (vm, outcome)
}

fn run_asm(src: &str) -> (Vm, Outcome) {
    let program = assemble(src).unwrap_or_else(|e| panic!("assemble falló: {e}\n{src}"));
    run_words(program)
}

fn run_lang(src: &str) -> (Vm, Outcome) {
    let program = compile(src).unwrap_or_else(|e| panic!("compile falló: {e}\n{src}"));
    run_words(program)
}

fn output(vm: &Vm) -> String {
    String::from_utf8_lossy(&vm.devices.uart.output).into_owned()
}

fn assert_halted(outcome: &Outcome) {
    assert!(
        matches!(outcome, Outcome::Halted | Outcome::Exited(0)),
        "se esperaba halt/exit(0)"
    );
}

fn assert_fault(outcome: &Outcome) {
    assert!(matches!(outcome, Outcome::Fault(_)), "se esperaba fault");
}

// ------------------------------------------------------------------- isa

#[test]
fn encode_decode_roundtrip_y_signo_imm() {
    let word = w(Opcode::Addi, 5, 6, 0, -123);
    let d = decode(word).expect("decode");
    assert!(matches!(d.opcode, Opcode::Addi));
    assert_eq!(d.rd, 5);
    assert_eq!(d.rs1, 6);
    assert_eq!(d.rs2, 0);
    assert_eq!(d.imm, -123);

    // Extremos del imm9 con signo.
    for imm in [-256i16, -1, 0, 1, 255] {
        let d = decode(w(Opcode::Jmp, 0, 0, 0, imm)).expect("decode imm");
        assert_eq!(d.imm, imm);
    }
    // Fuera de rango / registro inválido -> None.
    assert!(encode(Opcode::Addi, 1, 0, 0, 256).is_none());
    assert!(encode(Opcode::Addi, 1, 0, 0, -257).is_none());
    assert!(encode(Opcode::Add, 32, 0, 0, 0).is_none());
}

#[test]
fn decode_opcode_invalido_es_error() {
    assert!(decode(0x7F00_0000).is_err());
    assert!(decode(0xFFFF_FFFF).is_ok()); // Halt con campos: decodifica
}

#[test]
fn verifier_rechaza_vacio_invalido_unused_y_salto_fuera() {
    assert!(matches!(verify(&[]), Err(VerifyError::Empty)));
    assert!(matches!(verify_only(&[]), Err(VerifyError::Empty)));

    assert!(matches!(
        verify(&[0x7F00_0000]),
        Err(VerifyError::Decode { index: 0 })
    ));

    // Nop con rd != 0: campos no usados.
    let nop_con_rd: Word = 1 << 19;
    assert!(matches!(
        verify(&[nop_con_rd]),
        Err(VerifyError::UnusedFields { index: 0 })
    ));

    // Salto muy fuera del programa.
    let salto = w(Opcode::Jmp, 0, 0, 0, 100);
    let halt = w(Opcode::Halt, 0, 0, 0, 0);
    assert!(matches!(
        verify(&[salto, halt]),
        Err(VerifyError::BranchOutOfBounds { index: 0, .. })
    ));

    // Programa mínimo válido.
    assert!(verify_only(&[halt]).is_ok());
    assert_eq!(verify(&[halt]).expect("verify").len(), 1);
}

// ------------------------------------------------------------- aritmética

#[test]
fn aritmetica_basica_raw() {
    let prog = vec![
        w(Opcode::Addi, 1, 0, 0, 20),  // r1 = 20
        w(Opcode::Addi, 2, 0, 0, 6),   // r2 = 6
        w(Opcode::Add, 3, 1, 2, 0),    // 26
        w(Opcode::Sub, 4, 1, 2, 0),    // 14
        w(Opcode::Mul, 5, 1, 2, 0),    // 120
        w(Opcode::DivU, 6, 1, 2, 0),   // 3
        w(Opcode::Addi, 7, 1, 0, -25), // -5 (wrap)
        w(Opcode::Halt, 0, 0, 0, 0),
    ];
    let (vm, outcome) = run_words(prog);
    assert_halted(&outcome);
    assert_eq!(vm.regs[3], 26);
    assert_eq!(vm.regs[4], 14);
    assert_eq!(vm.regs[5], 120);
    assert_eq!(vm.regs[6], 3);
    assert_eq!(vm.regs[7], u64::MAX - 4);
}

#[test]
fn sub_y_mul_envuelven_mod_2_64() {
    let (vm, outcome) = run_asm(
        "addi r1, r0, 3\n\
         addi r2, r0, 5\n\
         sub r3, r1, r2\n\
         addi r4, r0, -1\n\
         mul r5, r4, r4\n\
         halt\n",
    );
    assert_halted(&outcome);
    assert_eq!(vm.regs[3], u64::MAX - 1); // 3 - 5
    assert_eq!(vm.regs[5], 1); // (-1) * (-1)
}

#[test]
fn logica_shifts_y_slt_unsigned() {
    let (vm, outcome) = run_asm(
        "addi r1, r0, 12\n\
         addi r2, r0, 10\n\
         and r3, r1, r2\n\
         or r4, r1, r2\n\
         xor r5, r1, r2\n\
         addi r6, r0, 65\n\
         addi r7, r0, 1\n\
         sll r8, r7, r6\n\
         addi r9, r0, 128\n\
         addi r10, r0, 3\n\
         srl r11, r9, r10\n\
         addi r12, r0, -1\n\
         slt r13, r12, r7\n\
         slt r14, r7, r12\n\
         slt r15, r7, r7\n\
         halt\n",
    );
    assert_halted(&outcome);
    assert_eq!(vm.regs[3], 12 & 10);
    assert_eq!(vm.regs[4], 12 | 10);
    assert_eq!(vm.regs[5], 12 ^ 10);
    assert_eq!(vm.regs[8], 2); // desplazamiento 65 & 63 = 1
    assert_eq!(vm.regs[11], 16); // 128 >> 3
    assert_eq!(vm.regs[13], 0); // MAX < 1 es falso (unsigned)
    assert_eq!(vm.regs[14], 1); // 1 < MAX
    assert_eq!(vm.regs[15], 0);
}

#[test]
fn r0_siempre_cero() {
    let (vm, outcome) = run_asm(
        "addi r0, r0, 99\n\
         addi r1, r0, 7\n\
         add r0, r1, r1\n\
         halt\n",
    );
    assert_halted(&outcome);
    assert_eq!(vm.regs[0], 0);
    assert_eq!(vm.regs[1], 7);
}

#[test]
fn divu_por_cero_es_fault() {
    let (_vm, outcome) = run_asm(
        "addi r1, r0, 10\n\
         divu r2, r1, r0\n\
         halt\n",
    );
    assert_fault(&outcome);
}

// ----------------------------------------------------------------- saltos

#[test]
fn jmp_jz_jnz_con_etiquetas() {
    let (vm, outcome) = run_asm(
        "addi r1, r0, 1\n\
         jmp salta\n\
         addi r1, r0, 99\n\
         salta:\n\
         jz r0, cero\n\
         addi r2, r0, 99\n\
         cero:\n\
         jnz r1, nocero\n\
         addi r3, r0, 99\n\
         nocero:\n\
         jz r1, mal\n\
         jnz r0, mal\n\
         addi r4, r0, 42\n\
         halt\n\
         mal:\n\
         addi r4, r0, 99\n\
         halt\n",
    );
    assert_halted(&outcome);
    assert_eq!(vm.regs[1], 1);
    assert_eq!(vm.regs[2], 0);
    assert_eq!(vm.regs[3], 0);
    assert_eq!(vm.regs[4], 42);
}

#[test]
fn jal_y_ret_subrutina() {
    let (vm, outcome) = run_asm(
        "addi r1, r0, 21\n\
         jal r31, doble\n\
         halt\n\
         doble:\n\
         add r1, r1, r1\n\
         ret\n",
    );
    assert_halted(&outcome);
    assert_eq!(vm.regs[1], 42);
    assert_eq!(vm.regs[31], 2); // dirección de retorno = pc+1 del jal
}

#[test]
fn jal_raw_semantica_pc_mas_1_mas_imm() {
    // pc=0: jal r31, +1 -> r31=1, pc=2 (salta el addi de pc=1)
    let prog = vec![
        w(Opcode::Jal, 31, 0, 0, 1),
        w(Opcode::Addi, 1, 0, 0, 99),
        w(Opcode::Halt, 0, 0, 0, 0),
    ];
    let (vm, outcome) = run_words(prog);
    assert_halted(&outcome);
    assert_eq!(vm.regs[31], 1);
    assert_eq!(vm.regs[1], 0);
}

#[test]
fn jmpreg_salta_a_registro() {
    let prog = vec![
        w(Opcode::Addi, 1, 0, 0, 3),
        w(Opcode::JmpReg, 0, 1, 0, 0),
        w(Opcode::Addi, 2, 0, 0, 99),
        w(Opcode::Halt, 0, 0, 0, 0),
    ];
    let (vm, outcome) = run_words(prog);
    assert_halted(&outcome);
    assert_eq!(vm.regs[2], 0);
}

#[test]
fn bucle_suma_1_a_100() {
    let (vm, outcome) = run_asm(
        "addi r1, r0, 0\n\
         addi r2, r0, 1\n\
         li r3, 101\n\
         loop:\n\
         add r1, r1, r2\n\
         addi r2, r2, 1\n\
         slt r4, r2, r3\n\
         jnz r4, loop\n\
         halt\n",
    );
    assert_halted(&outcome);
    assert_eq!(vm.regs[1], 5050);
}

#[test]
fn bucle_infinito_alcanza_step_limit() {
    let program = assemble("loop:\n jmp loop\n").expect("assemble");
    let mut vm = Vm::new(program, MEM).expect("Vm::new");
    assert!(matches!(vm.run(100), Outcome::StepLimit));
}

#[test]
fn step_avanza_de_a_una_instruccion() {
    let program = assemble("addi r1, r0, 5\naddi r1, r1, 1\nhalt\n").expect("assemble");
    let mut vm = Vm::new(program, MEM).expect("Vm::new");
    assert!(vm.step().is_none());
    assert_eq!(vm.regs[1], 5);
    assert!(vm.step().is_none());
    assert_eq!(vm.regs[1], 6);
    assert!(matches!(vm.step(), Some(Outcome::Halted)));
}

// ------------------------------------------------------------- load/store

#[test]
fn load_store_64_y_8_little_endian() {
    let (vm, outcome) = run_asm(
        "li r1, 4096\n\
         li r2, 305419896\n\
         store64 r2, 0(r1)\n\
         load64 r3, 0(r1)\n\
         load8 r4, 0(r1)\n\
         load8 r5, 1(r1)\n\
         load8 r6, 3(r1)\n\
         addi r7, r0, 171\n\
         store8 r7, 1(r1)\n\
         load64 r8, 0(r1)\n\
         halt\n",
    );
    assert_halted(&outcome);
    assert_eq!(vm.regs[3], 0x1234_5678);
    assert_eq!(vm.regs[4], 0x78);
    assert_eq!(vm.regs[5], 0x56);
    assert_eq!(vm.regs[6], 0x12);
    assert_eq!(vm.regs[8], 0x1234_AB78); // byte 1 sobrescrito con 0xAB
}

#[test]
fn load_store_sin_alineacion_y_con_offset() {
    let (vm, outcome) = run_asm(
        "li r1, 4096\n\
         li r2, 1000000\n\
         store64 r2, 3(r1)\n\
         load64 r3, 3(r1)\n\
         store8 r2, -1(r1)\n\
         load8 r4, -1(r1)\n\
         halt\n",
    );
    assert_halted(&outcome);
    assert_eq!(vm.regs[3], 1_000_000);
    assert_eq!(vm.regs[4], 1_000_000u64 & 0xFF);
}

#[test]
fn load_fuera_de_rango_es_fault() {
    // Dirección exactamente en el límite de la memoria.
    let (_vm, outcome) = run_asm("li r1, 16384\nload64 r2, 0(r1)\nhalt\n");
    assert_fault(&outcome);
    // load64 que cruza el límite.
    let (_vm, outcome) = run_asm("li r1, 16380\nload64 r2, 0(r1)\nhalt\n");
    assert_fault(&outcome);
    // Dirección que envuelve por debajo de 0.
    let (_vm, outcome) = run_asm("addi r1, r0, 100\nload8 r2, -200(r1)\nhalt\n");
    assert_fault(&outcome);
}

#[test]
fn store_fuera_de_rango_es_fault() {
    let (_vm, outcome) = run_asm("li r1, 20000\naddi r2, r0, 1\nstore64 r2, 0(r1)\nhalt\n");
    assert_fault(&outcome);
}

#[test]
fn programa_copiado_a_memoria_guest_offset_0() {
    let program = assemble("load8 r5, 0(r0)\nhalt\n").expect("assemble");
    let primer_byte = (program[0] & 0xFF) as u64;
    let (vm, outcome) = run_words(program);
    assert_halted(&outcome);
    assert_eq!(vm.regs[5], primer_byte);
}

// ------------------------------------------------------------------ ecall

#[test]
fn ecall_putc_y_puts() {
    let (vm, outcome) = run_asm(
        "addi r11, r0, 65\n\
         ecall 1\n\
         li r1, 4096\n\
         addi r2, r0, 66\n\
         store8 r2, 0(r1)\n\
         addi r2, r0, 67\n\
         store8 r2, 1(r1)\n\
         mv r11, r1\n\
         addi r12, r0, 2\n\
         ecall 5\n\
         halt\n",
    );
    assert_halted(&outcome);
    assert_eq!(output(&vm), "ABC");
}

#[test]
fn ecall_getc_con_y_sin_input() {
    let program = assemble("ecall 2\nmv r5, r10\nhalt\n").expect("assemble");

    let mut vm = Vm::new(program.clone(), MEM).expect("Vm::new");
    vm.devices.uart.push_input(b"Z");
    assert_halted(&vm.run(MAX_STEPS));
    assert_eq!(vm.regs[5], b'Z' as u64);

    let mut vm = Vm::new(program, MEM).expect("Vm::new");
    assert_halted(&vm.run(MAX_STEPS));
    assert_eq!(vm.regs[5], u64::MAX); // -1 si no hay input
}

#[test]
fn ecall_exit_con_codigo_y_ecall_invalida() {
    let (_vm, outcome) = run_asm("addi r11, r0, 7\necall 3\nhalt\n");
    assert!(matches!(outcome, Outcome::Exited(7)));

    let (_vm, outcome) = run_asm("ecall 99\nhalt\n");
    assert_fault(&outcome);
}

#[test]
fn ecall_ticks_no_falla() {
    let (_vm, outcome) = run_asm("ecall 4\nmv r5, r10\nhalt\n");
    assert_halted(&outcome);
}

// -------------------------------------------------------------- assembler

#[test]
fn assembler_etiquetas_comentarios_y_pseudo() {
    let (vm, outcome) = run_asm(
        "# comentario con almohadilla\n\
         li r1, 100000 ; comentario con punto y coma\n\
         mv r2, r1\n\
         j fin\n\
         addi r2, r0, 99\n\
         fin:\n\
         li r3, -12345\n\
         nop\n\
         halt\n",
    );
    assert_halted(&outcome);
    assert_eq!(vm.regs[1], 100_000);
    assert_eq!(vm.regs[2], 100_000);
    assert_eq!(vm.regs[3], (-12345i64) as u64);
}

#[test]
fn assembler_asciz_emite_bytes_con_nul() {
    let program = assemble("halt\nmsg: .asciz \"hi\"\n").expect("assemble .asciz");
    assert!(program.len() >= 2);
    let bytes = words_to_bytes(&program);
    assert!(
        bytes.windows(3).any(|v| v == b"hi\0"),
        ".asciz debe emitir \"hi\\0\": {bytes:?}"
    );
}

#[test]
fn assembler_errores() {
    assert!(assemble("instruccion_rara r1\n").is_err());
    assert!(assemble("jmp etiqueta_que_no_existe\n").is_err());
    assert!(assemble("add r32, r0, r0\n").is_err());
}

// ------------------------------------------------------------------- lang

#[test]
fn lang_let_print_y_return() {
    let (vm, outcome) = run_lang("let x = 6; let y = 7; print(x * y); return 0;");
    assert_halted(&outcome);
    assert_eq!(output(&vm), "42\n");
}

#[test]
fn lang_while_suma_e_if_else() {
    let (vm, outcome) = run_lang(
        "let s = 0; let i = 1;\n\
         while i < 11 { s = s + i; i = i + 1; }\n\
         print(s);\n\
         if s == 55 { print(1); } else { print(0); }\n\
         if s != 55 { print(9); } else { print(2); }\n\
         return 0;",
    );
    assert_halted(&outcome);
    assert_eq!(output(&vm), "55\n1\n2\n");
}

#[test]
fn lang_expresiones_precedencia_y_division() {
    let (vm, outcome) =
        run_lang("print(2 + 3 * 4); print(100 / 7); print(50 - 8); print(123456); return 0;");
    assert_halted(&outcome);
    assert_eq!(output(&vm), "14\n14\n42\n123456\n");
}

#[test]
fn lang_putc_y_bucle_anidado() {
    let (vm, outcome) = run_lang(
        "putc(65); putc(10);\n\
         let total = 0; let i = 0;\n\
         while i < 3 { let j = 0; while j < 3 { total = total + 1; j = j + 1; } i = i + 1; }\n\
         print(total);\n\
         return 0;",
    );
    assert_halted(&outcome);
    assert_eq!(output(&vm), "A\n9\n");
}

#[test]
fn lang_fibonacci_iterativo() {
    let (vm, outcome) = run_lang(
        "let a = 0; let b = 1; let i = 0;\n\
         while i < 10 { let t = a + b; a = b; b = t; i = i + 1; }\n\
         print(a);\n\
         return 0;",
    );
    assert_halted(&outcome);
    assert_eq!(output(&vm), "55\n");
}

#[test]
fn lang_error_de_sintaxis() {
    assert!(compile("let = ;").is_err());
    assert!(compile("print(;").is_err());
}

// ------------------------------------------------------------------ shell

#[test]
fn shell_help_y_exit() {
    // La shell usa un buffer de línea fijo en 0x2000: memoria holgada.
    let mut vm = Vm::new_image(shell_image().0, shell_image().1, 1 << 20).expect("Vm::new shell");
    vm.devices.uart.push_input(b"help\nexit\n");
    let outcome = vm.run(5_000_000);
    assert!(
        matches!(outcome, Outcome::Exited(0)),
        "la shell debe terminar con exit(0), no agotar pasos ni fallar"
    );
    let out = output(&vm);
    // Banner, prompt, eco del input y listado de comandos de `help`.
    assert!(out.contains("AEGIS-V shell (help)\n"), "banner: {out:?}");
    assert!(out.contains("aegis# help\n"), "prompt + eco: {out:?}");
    assert!(out.contains("help          show this help\n"), "{out:?}");
    assert!(out.contains("echo <text>   print text\n"), "{out:?}");
    assert!(out.contains("exit          quit shell\n"), "{out:?}");
    assert!(out.contains("aegis# exit\n"), "prompt final: {out:?}");
}

#[test]
fn shell_echo_uname_y_comando_desconocido() {
    let mut vm = Vm::new_image(shell_image().0, shell_image().1, 1 << 20).expect("Vm::new shell");
    vm.devices
        .uart
        .push_input(b"echo hola aegis\nuname\nfoobar\nexit\n");
    let outcome = vm.run(5_000_000);
    assert!(matches!(outcome, Outcome::Exited(0)));
    let out = output(&vm);
    assert!(out.contains("\nhola aegis\n"), "echo: {out:?}");
    assert!(out.contains("AEGIS-QEMU AEGIS-V 0.1.0\n"), "uname: {out:?}");
    assert!(
        out.contains("unknown command: foobar\n"),
        "desconocido: {out:?}"
    );
}

#[test]
fn shell_solo_exit_termina() {
    let mut vm = Vm::new_image(shell_image().0, shell_image().1, 1 << 20).expect("Vm::new shell");
    vm.devices.uart.push_input(b"exit\n");
    let outcome = vm.run(5_000_000);
    assert!(matches!(outcome, Outcome::Exited(0)));
}

// ------------------------------------------------- threaded vs interp

fn assert_threaded_equivale(program: Vec<Word>) {
    let (vm, outcome) = run_words(program.clone());
    assert_halted(&outcome);
    let (regs_fast, pasos) = run_fast(&program, MEM, MAX_STEPS).expect("run_fast");
    assert!(pasos > 0);
    assert_eq!(regs_fast, vm.regs, "threaded e interp deben coincidir");
}

#[test]
fn threaded_equivale_en_aritmetica_y_saltos() {
    assert_threaded_equivale(
        assemble(
            "addi r1, r0, 20\naddi r2, r0, 6\nadd r3, r1, r2\nsub r4, r1, r2\n\
             mul r5, r1, r2\ndivu r6, r1, r2\nand r7, r1, r2\nor r8, r1, r2\n\
             xor r9, r1, r2\nslt r10, r2, r1\nhalt\n",
        )
        .expect("assemble"),
    );
    assert_threaded_equivale(
        assemble(
            "addi r1, r0, 0\naddi r2, r0, 1\nli r3, 101\nloop:\nadd r1, r1, r2\n\
             addi r2, r2, 1\nslt r4, r2, r3\njnz r4, loop\nhalt\n",
        )
        .expect("assemble"),
    );
    assert_threaded_equivale(
        assemble("addi r1, r0, 21\njal r31, doble\nhalt\ndoble:\nadd r1, r1, r1\nret\n")
            .expect("assemble"),
    );
}

#[test]
fn threaded_equivale_en_load_store() {
    assert_threaded_equivale(
        assemble(
            "li r1, 4096\nli r2, 305419896\nstore64 r2, 0(r1)\nload64 r3, 0(r1)\n\
             load8 r4, 2(r1)\naddi r5, r0, 9\nstore8 r5, 5(r1)\nload64 r6, 0(r1)\nhalt\n",
        )
        .expect("assemble"),
    );
}

#[test]
fn threaded_equivale_en_bench() {
    assert_threaded_equivale(loop_program(100));
    assert_threaded_equivale(fib_program(10));
}

#[test]
fn threaded_fault_y_step_limit_son_error() {
    let div0 = assemble("addi r1, r0, 1\ndivu r2, r1, r0\nhalt\n").expect("assemble");
    assert!(run_fast(&div0, MEM, MAX_STEPS).is_err());
    let infinito = assemble("loop:\n jmp loop\n").expect("assemble");
    assert!(run_fast(&infinito, MEM, 1_000).is_err());
}

// ------------------------------------------------------------------ bench

#[test]
fn bench_loop_y_fib_resultados() {
    // Convención de bench.rs: resultado en r10.
    let (vm, outcome) = run_words(loop_program(100));
    assert_halted(&outcome);
    assert_eq!(vm.regs[10], 5050);

    let (vm, outcome) = run_words(fib_program(10));
    assert_halted(&outcome);
    assert_eq!(vm.regs[10], 55);
}

// ------------------------------------------------------- piezas base

#[test]
fn caps_issue_check_revoke() {
    let mut caps = CapabilityTable::new();
    let lectura = caps.issue(0x1000, 0x100, true, false);
    let escritura = caps.issue(0x2000, 0x100, true, true);

    assert!(caps.check(lectura, 0x1000, 8, false));
    assert!(caps.check(lectura, 0x10F8, 8, false));
    assert!(!caps.check(lectura, 0x1000, 8, true)); // sin permiso de escritura
    assert!(!caps.check(lectura, 0x0FF8, 8, false)); // antes de la base
    assert!(!caps.check(lectura, 0x10FC, 8, false)); // cruza el final
    assert!(caps.check(escritura, 0x2000, 8, true));
    assert!(!caps.check(999_999, 0x1000, 8, false)); // handle inexistente

    caps.revoke(lectura);
    assert!(!caps.check(lectura, 0x1000, 8, false));
    assert!(caps.check(escritura, 0x2000, 8, true));

    caps.revoke_all();
    assert!(!caps.check(escritura, 0x2000, 8, true));
}

#[test]
fn memory_load_store_y_limites() {
    let mut mem = GuestMemory::new(64);
    assert_eq!(mem.len(), 64);
    assert!(mem.store64(8, 0x1122_3344_5566_7788));
    assert_eq!(mem.load64(8), Some(0x1122_3344_5566_7788));
    assert_eq!(mem.load8(8), Some(0x88)); // LE
    assert!(mem.store8(9, 0xAB));
    assert_eq!(mem.load8(9), Some(0xAB));
    assert_eq!(mem.load64(60), None); // cruza el final
    assert!(!mem.store64(60, 1));
    assert_eq!(mem.load8(64), None);
    assert!(!mem.store8(64, 1));
}

#[test]
fn uart_y_timer_directos() {
    let mut uart = Uart::new();
    assert_eq!(uart.getc(), None);
    uart.push_input(b"ab");
    assert_eq!(uart.getc(), Some(b'a'));
    assert_eq!(uart.getc(), Some(b'b'));
    assert_eq!(uart.getc(), None);
    uart.putc(b'x');
    uart.putc(b'y');
    assert_eq!(uart.take_output(), b"xy".to_vec());
    assert!(uart.output.is_empty());

    let mut timer = Timer::new();
    let t0 = timer.read();
    timer.tick(5);
    assert_eq!(timer.read(), t0 + 5);
    assert_eq!(timer.ticks, t0 + 5);
}

#[test]
fn devices_ecall_directo() {
    let mut dev = Devices::new();
    let mut regs = [0u64; 32];

    // Nota: la firma real de Devices::ecall añade `mem: &[u8]` respecto al
    // SPEC (imprescindible para que `puts` lea la memoria guest).
    regs[11] = b'H' as u64;
    assert_eq!(dev.ecall(1, &mut regs, &[]), Ok(false)); // putc, no exit
    assert_eq!(dev.uart.output, b"H".to_vec());

    dev.uart.push_input(b"q");
    assert_eq!(dev.ecall(2, &mut regs, &[]), Ok(false)); // getc
    assert_eq!(regs[10], b'q' as u64);
    assert_eq!(dev.ecall(2, &mut regs, &[]), Ok(false)); // getc sin input
    assert_eq!(regs[10], u64::MAX);

    assert_eq!(dev.ecall(4, &mut regs, &[]), Ok(false)); // ticks -> r10

    // puts: ptr r11, len r12 sobre la memoria guest pasada.
    let mem = b"....hola....";
    regs[11] = 4;
    regs[12] = 4;
    assert_eq!(dev.ecall(5, &mut regs, mem), Ok(false));
    assert_eq!(dev.uart.output, b"Hhola".to_vec());
    regs[11] = 10_000; // fuera de rango -> fault
    assert!(dev.ecall(5, &mut regs, mem).is_err());

    regs[11] = 3;
    assert_eq!(dev.ecall(3, &mut regs, &[]), Ok(true)); // exit
    assert!(dev.ecall(99, &mut regs, &[]).is_err());
}

#[test]
fn loader_roundtrip_y_errores() {
    let words = vec![0x0102_0304u32, 0xFF00_0000, 42];
    let bytes = words_to_bytes(&words);
    assert_eq!(bytes.len(), 12);
    assert_eq!(&bytes[0..4], &[0x04, 0x03, 0x02, 0x01]); // LE
    assert_eq!(load_words(&bytes).expect("load_words"), words);
    assert_eq!(load_words(&[]).expect("vacío"), Vec::<Word>::new());
    assert!(load_words(&[1, 2, 3]).is_err()); // no múltiplo de 4
}

#[test]
fn vm_rechaza_programa_invalido() {
    assert!(Vm::new(vec![], MEM).is_err());
    assert!(Vm::new(vec![0x7F00_0000], MEM).is_err());
}
