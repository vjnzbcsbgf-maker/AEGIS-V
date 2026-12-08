//! Runnable AEGIS-V demo: `cargo run -p aegis-runtime --example demo`
//!
//! Shows the three things that make the prototype real today:
//! 1. A verified program with a loop runs to HALT (5+4+3+2+1 = 15).
//! 2. STORE64/LOAD64 round-trip through the VM's own memory capability.
//! 3. Revoking that capability makes the next access trap, in a second,
//!    isolated VM.

use aegis_isa::{encode, verify_only, Opcode};
use aegis_runtime::{RunOutcome, Trap, VmConfig, VmManager};

fn word(opcode: Opcode, rd: u8, rs1: u8, rs2: u8, immediate: i16) -> u32 {
    encode(opcode, rd, rs1, rs2, immediate).expect("valid demo instruction")
}

fn main() {
    // r1 = sum, r2 = counter counting down from 5; then store the sum at
    // address 64 and load it back into r3.
    let program = [
        word(Opcode::Addi, 2, 0, 0, 5),
        word(Opcode::Add, 1, 1, 2, 0),
        word(Opcode::Addi, 2, 2, 0, -1),
        word(Opcode::Jnz, 0, 2, 0, -3),
        word(Opcode::Addi, 4, 0, 0, 64),
        word(Opcode::Store64, 1, 4, 0, 0),
        word(Opcode::Load64, 3, 4, 0, 0),
        word(Opcode::Halt, 0, 0, 0, 0),
    ];

    verify_only(&program).expect("demo program must pass the bytecode verifier");
    println!("verifier: {} instructions accepted", program.len());

    let mut manager = VmManager::new(4096);
    let id = manager
        .create(VmConfig { memory_bytes: 128 })
        .expect("create VM");
    let vm = manager.get_mut(id).expect("VM exists");
    vm.load_program(&program).expect("load program");

    match vm.run(1000) {
        Ok(RunOutcome::Halted { steps }) => {
            println!("vm {}: halted after {steps} steps", id.get());
            println!("  r1 (sum 5+4+3+2+1) = {:?}", vm.register(1));
            println!(
                "  r3 (loaded back from guest memory) = {:?}",
                vm.register(3)
            );
        }
        other => panic!("unexpected run outcome: {other:?}"),
    }

    // A second VM cannot touch memory once its capability is revoked.
    let id2 = manager
        .create(VmConfig { memory_bytes: 128 })
        .expect("create second VM");
    let vm2 = manager.get_mut(id2).expect("second VM exists");
    vm2.load_program(&[
        word(Opcode::Load64, 1, 0, 0, 64),
        word(Opcode::Halt, 0, 0, 0, 0),
    ])
    .expect("load second program");
    let capability = vm2.memory_capability();
    vm2.capabilities_mut()
        .revoke(capability)
        .expect("revoke memory capability");
    assert_eq!(vm2.step(), Err(Trap::CapabilityFault));
    println!(
        "vm {}: LOAD64 after revoking its memory capability -> CapabilityFault (pc stays at {})",
        id2.get(),
        vm2.pc()
    );
}
