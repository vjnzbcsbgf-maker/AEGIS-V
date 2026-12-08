//! Launch benchmark: how long does starting a MicroVM take?
//!
//! Run with:
//!   cargo run --release -p aegis-runtime --example launch_bench
//!   cargo run --profile dist -p aegis-runtime --example launch_bench
//!
//! "Launch" is defined exactly, with no step excluded:
//! `VmManager::new` + `create` (guest memory zeroed, memory capability
//! issued) + `verify_only` (full bytecode verification, zero
//! allocations) + `load_program` + `run` to HALT of the 8-instruction
//! demo program (loop summing 5+4+3+2+1, then STORE64/LOAD64 through
//! the memory capability; 20 steps, r1 = r3 = 15). Dropping the manager
//! is inside the timed window. The program words are pre-encoded
//! outside the window; encoding is a host-side authoring step, not
//! part of launching.
//!
//! This measures the in-process prototype with a warm allocator: no
//! process start, no I/O, no kernel/hypervisor isolation. Report the
//! median, not the mean — on a shared host, scheduler preemption
//! produces occasional multi-millisecond outliers that say nothing
//! about launch cost.

use std::hint::black_box;
use std::time::Instant;

use aegis_isa::{encode, verify_only, Opcode};
use aegis_runtime::{RunOutcome, VmConfig, VmManager};

fn word(opcode: Opcode, rd: u8, rs1: u8, rs2: u8, immediate: i16) -> u32 {
    encode(opcode, rd, rs1, rs2, immediate).expect("valid bench instruction")
}

fn demo_program() -> [u32; 8] {
    [
        word(Opcode::Addi, 2, 0, 0, 5),
        word(Opcode::Add, 1, 1, 2, 0),
        word(Opcode::Addi, 2, 2, 0, -1),
        word(Opcode::Jnz, 0, 2, 0, -3),
        word(Opcode::Addi, 4, 0, 0, 64),
        word(Opcode::Store64, 1, 4, 0, 0),
        word(Opcode::Load64, 3, 4, 0, 0),
        word(Opcode::Halt, 0, 0, 0, 0),
    ]
}

/// One full launch. Returns r3 + steps (= 35) so the caller can prove
/// no launch was optimised away or skipped verification/execution.
#[inline(never)]
fn launch(program: &[u32; 8], memory_bytes: usize) -> u64 {
    let mut manager = VmManager::new(memory_bytes.max(4096));
    let id = manager
        .create(VmConfig { memory_bytes })
        .expect("create VM");
    verify_only(black_box(program)).expect("demo program must verify");
    let vm = manager.get_mut(id).expect("VM exists");
    vm.load_program(program).expect("load program");
    let outcome = vm.run(1000).expect("run to HALT");
    let steps = match outcome {
        RunOutcome::Halted { steps } => steps,
        RunOutcome::StepLimitReached { .. } => panic!("demo program must halt"),
    };
    assert_eq!(vm.register(1), Some(15));
    vm.register(3).expect("r3") + steps as u64
}

fn percentile(sorted: &[u128], pct: usize) -> u128 {
    sorted[(sorted.len() - 1) * pct / 100]
}

fn bench(memory_bytes: usize) {
    let program = demo_program();

    // Warm up the allocator and caches.
    let mut checksum = 0u64;
    for _ in 0..5_000 {
        checksum += launch(&program, memory_bytes);
    }

    // Individual launches, timed one by one (includes ~50 ns of
    // Instant overhead per sample).
    let samples = 20_000;
    let mut times = Vec::with_capacity(samples);
    for _ in 0..samples {
        let start = Instant::now();
        checksum += launch(&program, memory_bytes);
        times.push(start.elapsed().as_nanos());
    }
    times.sort_unstable();

    // Batched launches: amortises the clock overhead away.
    let batches = 200;
    let per_batch = 1_000;
    let mut batch_times = Vec::with_capacity(batches);
    for _ in 0..batches {
        let start = Instant::now();
        for _ in 0..per_batch {
            checksum += launch(&program, memory_bytes);
        }
        batch_times.push(start.elapsed().as_nanos() / per_batch as u128);
    }
    batch_times.sort_unstable();

    let expected = 35 * (5_000 + samples as u64 + (batches * per_batch) as u64);
    assert_eq!(checksum, expected, "every launch must run to HALT");

    let median = percentile(&times, 50);
    println!(
        "memory {memory_bytes:>6} B: median {median} ns ({:.3} us, {:.6} ms)  \
         p95 {} ns  p99 {} ns  batch-median {} ns/launch  \
         (10 ms budget = {:.0}x the median)",
        median as f64 / 1_000.0,
        median as f64 / 1_000_000.0,
        percentile(&times, 95),
        percentile(&times, 99),
        percentile(&batch_times, 50),
        10_000_000.0 / median as f64,
    );
}

fn main() {
    println!("AEGIS-V MicroVM launch: create + verify + load + run to HALT (20 steps)");
    for memory_bytes in [128, 4096, 65_536] {
        bench(memory_bytes);
    }
}
