//! CLI AEGIS-QEMU: shell | os | lang <file> | run <file.aegis> | bench | help
use aegis_qemu::interp::{Outcome, Vm};
use std::io::{Read, Write};
use std::time::Instant;

fn run_vm(vm: Vm, interactive: bool) -> i32 {
    run_vm_feed(vm, interactive, true)
}
fn run_vm_feed(mut vm: Vm, interactive: bool, feed_stdin: bool) -> i32 {
    let mut stdin = std::io::stdin().lock();
    let mut stdout = std::io::stdout().lock();
    if !interactive {
        let mut input = Vec::new();
        if feed_stdin {
            let _ = stdin.read_to_end(&mut input);
        }
        vm.devices.uart.push_input(&input);
        loop {
            match vm.run(1_000_000) {
                Outcome::StepLimit => {
                    let out = vm.devices.uart.take_output();
                    let _ = stdout.write_all(&out);
                    let _ = stdout.flush();
                    if out.is_empty() {
                        eprintln!("step limit");
                        return 1;
                    }
                }
                Outcome::Exited(c) => {
                    let _ = stdout.write_all(&vm.devices.uart.take_output());
                    return c as i32;
                }
                Outcome::Halted => {
                    let _ = stdout.write_all(&vm.devices.uart.take_output());
                    return 0;
                }
                Outcome::Fault(m) => {
                    let _ = stdout.write_all(&vm.devices.uart.take_output());
                    eprintln!("fault: {m}");
                    return 1;
                }
            }
        }
    }
    // Interactivo por líneas: correr hasta prompt, leer línea, repetir.
    let mut line = String::new();
    loop {
        // avanzar hasta prompt o fin
        let mut done: Option<i32> = None;
        for _ in 0..2_000_000u64 {
            if let Some(o) = vm.step() {
                done = Some(match o {
                    Outcome::Exited(c) => c as i32,
                    Outcome::Halted => 0,
                    Outcome::Fault(m) => {
                        eprintln!("fault: {m}");
                        1
                    }
                    Outcome::StepLimit => 1,
                });
                break;
            }
            if vm.devices.uart.output.ends_with(b"aegis# ")
                || vm.devices.uart.output.ends_with(b"aegis> ")
            {
                break;
            }
        }
        let out = vm.devices.uart.take_output();
        let _ = stdout.write_all(&out);
        let _ = stdout.flush();
        if let Some(c) = done {
            return c;
        }
        line.clear();
        match std::io::stdin().read_line(&mut line) {
            Ok(0) | Err(_) => {
                vm.devices.uart.push_input(b"exit\n");
            }
            Ok(_) => vm.devices.uart.push_input(line.as_bytes()),
        }
    }
}

fn bench() {
    use aegis_qemu::{bench, guest, threaded};
    // Lanzamiento completo
    let prog = vec![0xFF00_0000u32];
    let n = 20_000;
    for _ in 0..1_000 {
        let mut vm = Vm::new(prog.clone(), 4096).unwrap();
        std::hint::black_box(vm.run(10));
    }
    let t = Instant::now();
    for _ in 0..n {
        let mut vm = Vm::new(prog.clone(), 4096).unwrap();
        std::hint::black_box(vm.run(10));
    }
    println!(
        "lanzamiento completo HALT 4KiB: {:.0} ns mediana aprox (media de lote)",
        t.elapsed().as_nanos() as f64 / n as f64
    );
    // Snapshot pre-verificado
    {
        use aegis_qemu::snapshot::{VerifiedProgram, VmTemplate};
        let tpl = VmTemplate::new(VerifiedProgram::new(prog.clone()).unwrap(), 4096).unwrap();
        let mut pool = tpl.pool(1);
        let t = Instant::now();
        for _ in 0..n {
            let mut vm = pool.acquire();
            std::hint::black_box(vm.vm.run(10));
            pool.release(vm);
        }
        println!(
            "snapshot pool acquire+run+release: {:.0} ns",
            t.elapsed().as_nanos() as f64 / n as f64
        );
    }
    {
        use aegis_qemu::snapshot::{VerifiedProgram, VmTemplate};
        let tpl = VmTemplate::new(VerifiedProgram::new(prog.clone()).unwrap(), 128).unwrap();
        let mut vm = tpl.clone_launch();
        let t = Instant::now();
        for _ in 0..n {
            tpl.reset_vm(&mut vm);
            std::hint::black_box(vm.run(10));
        }
        println!(
            "snapshot reset+run HALT 128B: {:.0} ns",
            t.elapsed().as_nanos() as f64 / n as f64
        );
        let t = Instant::now();
        for _ in 0..n {
            let mut vm = tpl.clone_launch();
            std::hint::black_box(vm.run(10));
        }
        println!(
            "snapshot clone+run HALT 128B: {:.0} ns",
            t.elapsed().as_nanos() as f64 / n as f64
        );
    }
    // Arranque a prompt
    let (img, code) = guest::shell_image();
    let reps = 200;
    let t = Instant::now();
    let mut steps = 0;
    for _ in 0..reps {
        let mut vm = Vm::new_image(img.clone(), code, 9216).unwrap();
        loop {
            if vm.step().is_some() || vm.devices.uart.output.ends_with(b"aegis# ") {
                break;
            }
        }
        steps = vm.steps;
        std::hint::black_box(&vm.devices.uart.output);
    }
    println!(
        "arranque invitado a prompt: {:.0} ns ({} pasos)",
        t.elapsed().as_nanos() as f64 / reps as f64,
        steps
    );
    {
        // Arranque invitado desde snapshot pre-verificado (reset + prompt)
        use aegis_qemu::snapshot::{VerifiedProgram, VmTemplate};
        let (img, code) = guest::shell_image();
        let data: Vec<u8> = img[code..].iter().flat_map(|w| w.to_le_bytes()).collect();
        let tpl = VmTemplate::new(VerifiedProgram::new(img[..code].to_vec()).unwrap(), 9216)
            .unwrap()
            .with_initial_data(code * 4, &data)
            .unwrap();
        let mut vm = tpl.clone_launch();
        let reps = 500;
        let t = Instant::now();
        for _ in 0..reps {
            tpl.reset_vm(&mut vm);
            loop {
                if vm.step().is_some() || vm.devices.uart.output.ends_with(b"aegis# ") {
                    break;
                }
            }
            std::hint::black_box(&vm.devices.uart.output);
        }
        println!(
            "arranque invitado snapshot reset a prompt: {:.0} ns",
            t.elapsed().as_nanos() as f64 / reps as f64
        );
        // Descomposición lanzamiento frío por fases (programa HALT 1 palabra)
        let prog1 = vec![0xFF00_0000u32];
        let t = Instant::now();
        for _ in 0..n {
            std::hint::black_box(aegis_qemu::verifier::verify_only(&prog1).unwrap());
        }
        println!(
            "fase verificar (1 instr): {:.0} ns",
            t.elapsed().as_nanos() as f64 / n as f64
        );
        let t = Instant::now();
        for _ in 0..n {
            std::hint::black_box(aegis_qemu::memory::GuestMemory::new(4096));
        }
        println!(
            "fase memoria cero 4KiB: {:.0} ns",
            t.elapsed().as_nanos() as f64 / n as f64
        );
        let t = Instant::now();
        for _ in 0..n {
            std::hint::black_box(aegis_qemu::memory::GuestMemory::new(128));
        }
        println!(
            "fase memoria cero 128B: {:.0} ns",
            t.elapsed().as_nanos() as f64 / n as f64
        );
    }
    // MIPS
    let program = bench::loop_program(2_000_000);
    let t = Instant::now();
    let (regs, steps) = threaded::run_fast(&program, 4096, u64::MAX).unwrap();
    let dt = t.elapsed().as_secs_f64();
    println!(
        "threaded loop: {:.0} MIPS (r10={})",
        steps as f64 / dt / 1e6,
        regs[10]
    );
    #[cfg(target_arch = "x86_64")]
    if let Some(jit) = aegis_qemu::jit_x86::compile(&program) {
        let mut regs = [0u64; 32];
        let mut mem = vec![0u8; 4096];
        let t = Instant::now();
        let steps = jit.run(&mut regs, &mut mem, u64::MAX).unwrap();
        let dt = t.elapsed().as_secs_f64();
        println!(
            "JIT x86-64 loop: {:.0} MIPS (r10={})",
            steps as f64 / dt / 1e6,
            regs[10]
        );
    }
    #[cfg(target_arch = "aarch64")]
    if let Some(jit) = aegis_qemu::jit_aarch64::compile(&program) {
        let mut regs = [0u64; 32];
        let mut mem = vec![0u8; 4096];
        let t = Instant::now();
        let steps = jit.run(&mut regs, &mut mem, u64::MAX).unwrap();
        let dt = t.elapsed().as_secs_f64();
        println!(
            "JIT AArch64 loop: {:.0} MIPS (r10={})",
            steps as f64 / dt / 1e6,
            regs[10]
        );
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let cmd = args.get(1).map(|s| s.as_str()).unwrap_or("help");
    let interactive = std::io::IsTerminal::is_terminal(&std::io::stdin());
    let code = match cmd {
        "shell" => {
            let (img, code) = aegis_qemu::guest::shell_image();
            run_vm(Vm::new_image(img, code, 9216).expect("shell"), interactive)
        }
        "os" => run_vm(
            Vm::new(aegis_qemu::guest::os_program(), 65536).expect("os"),
            interactive,
        ),
        "lang" => {
            let src = std::fs::read_to_string(args.get(2).expect("uso: lang <file>")).unwrap();
            let prog = aegis_qemu::lang::compile(&src).expect("compilar");
            run_vm_feed(Vm::new(prog, 65536).expect("vm"), false, false)
        }
        "run" => {
            let src = std::fs::read_to_string(args.get(2).expect("uso: run <file.aegis>")).unwrap();
            let (img, code) = aegis_qemu::assembler::assemble_image(&src).expect("ensamblar");
            run_vm(Vm::new_image(img, code, 9216).expect("vm"), interactive)
        }
        "bench" | "bench_boot" | "bench-boot" | "bench_exec" | "bench-exec" => {
            bench();
            0
        }
        _ => {
            println!("AEGIS-QEMU — emulador propio AEGIS-V, sin KVM\nuso: aegis-qemu shell|os|lang <file>|run <file.aegis>|bench");
            0
        }
    };
    std::process::exit(code);
}
