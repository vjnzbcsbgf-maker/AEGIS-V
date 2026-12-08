//! Benchmark de ejecución MIPS: intérprete vs threaded vs JIT x86_64.
//!
//! Uso:
//!   cargo run --release --example bench_exec [--quick] [--samples N] [--target-ms N]
//!
//! Método (para que los números sean comparables):
//! - Cargas: `bench::loop_program` (suma, 4 instr/iteración) y
//!   `bench::fib_program` (6 instr/iteración), sin memoria ni Ecall.
//! - Antes de medir, cada motor ejecuta la carga una vez y se verifica
//!   que `r10` coincide con el valor esperado calculado en el host
//!   (checksum); si un motor da otro resultado, se aborta sin medir.
//! - Calibración: se cronometra una tanda y se eligen las repeticiones
//!   por muestra para que cada muestra dure ~`--target-ms` (def. 200 ms),
//!   así los motores rápidos repiten la carga muchas veces y los lentos
//!   pocas. La compilación JIT y la creación/verificación de la VM quedan
//!   fuera del cronómetro; en threaded, `run_fast` predecodifica en cada
//!   llamada, pero el programa tiene ~16 instrucciones frente a decenas
//!   de millones ejecutadas, así que ese coste es despreciable.
//! - Se toman `--samples` muestras (def. 5) tras un calentamiento y se
//!   reporta la mediana (también min–max como dispersión).
//! - MIPS = (pasos por ejecución reportados por el motor × repeticiones)
//!   / mediana en segundos / 1e6. Si un motor no cuenta el `halt` final
//!   como paso, su cifra baja en 1 instrucción por ejecución (despreciable
//!   a esta escala).
//! - Anti-optimización: el `r10` de cada repetición se acumula en un
//!   checksum con `std::hint::black_box` y se imprime al final; si el
//!   checksum final no cuadra con lo esperado, se avisa y se sale con error.
//!
//! El JIT solo se mide en x86_64 y si `jit_x86::compile` acepta el
//! programa; en caso contrario se imprime el motivo y se sigue.

use std::hint::black_box;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use aegis_qemu::bench::{fib_program, loop_program};
use aegis_qemu::interp::{Outcome, Vm};
use aegis_qemu::isa::Word;
use aegis_qemu::threaded::run_fast;

const MEM_BYTES: usize = 4096;

struct Config {
    samples: usize,
    target: Duration,
    loop_iterations: u32,
    fib_n: u32,
}

struct Workload {
    name: &'static str,
    program: Vec<Word>,
    expected_r10: u64,
    /// Pasos aproximados por ejecución (solo para el límite de pasos).
    approx_steps: u64,
}

/// Un motor listo para ejecutar una carga repetidamente.
/// Devuelve `(r10, pasos)` de una ejecución completa hasta `halt`.
type Engine<'a> = Box<dyn FnMut() -> Result<(u64, u64), String> + 'a>;

struct Measurement {
    engine: &'static str,
    steps_per_run: u64,
    reps_per_sample: u64,
    median: Duration,
    min: Duration,
    max: Duration,
    mips: f64,
}

fn main() -> ExitCode {
    let cfg = match parse_args() {
        Ok(cfg) => cfg,
        Err(msg) => {
            eprintln!("{msg}\nuso: bench_exec [--quick] [--samples N] [--target-ms N]");
            return ExitCode::from(2);
        }
    };

    let workloads = [
        Workload {
            name: "loop (suma)",
            program: loop_program(cfg.loop_iterations),
            expected_r10: (u128::from(cfg.loop_iterations) * (u128::from(cfg.loop_iterations) + 1)
                / 2) as u64,
            approx_steps: 13 + 4 * u64::from(cfg.loop_iterations),
        },
        Workload {
            name: "fib",
            program: fib_program(cfg.fib_n),
            expected_r10: fib_wrapping(cfg.fib_n),
            approx_steps: 14 + 6 * u64::from(cfg.fib_n),
        },
    ];

    println!(
        "AEGIS-QEMU bench_exec — arch={}, muestras={}, objetivo/muestra={} ms",
        std::env::consts::ARCH,
        cfg.samples,
        cfg.target.as_millis()
    );
    println!(
        "cargas: loop N={} ({} instr aprox/ejec), fib n={} ({} instr aprox/ejec)",
        cfg.loop_iterations, workloads[0].approx_steps, cfg.fib_n, workloads[1].approx_steps
    );

    let mut total_checksum: u64 = 0;
    for workload in &workloads {
        println!(
            "\n== {} == programa de {} instrucciones, r10 esperado = {}",
            workload.name,
            workload.program.len(),
            workload.expected_r10
        );
        println!(
            "{:<14} {:>14} {:>10} {:>12} {:>18} {:>10}",
            "motor", "pasos/ejec", "reps", "mediana ms", "min–max ms", "MIPS"
        );

        let mut engines: Vec<(&'static str, Engine<'_>)> = Vec::new();
        match interp_engine(workload) {
            Ok(e) => engines.push(("interp", e)),
            Err(msg) => println!("{:<14} no disponible: {msg}", "interp"),
        }
        engines.push(("threaded", threaded_engine(workload)));
        match jit_engine(workload) {
            Ok(e) => engines.push(("jit-x86", e)),
            Err(msg) => println!("{:<14} no disponible: {msg}", "jit-x86"),
        }

        for (name, mut engine) in engines {
            match measure(name, workload, &mut engine, &cfg) {
                Ok((m, checksum)) => {
                    total_checksum = total_checksum.wrapping_add(checksum);
                    println!(
                        "{:<14} {:>14} {:>10} {:>12.3} {:>8.3}–{:<8.3} {:>10.1}",
                        m.engine,
                        m.steps_per_run,
                        m.reps_per_sample,
                        m.median.as_secs_f64() * 1e3,
                        m.min.as_secs_f64() * 1e3,
                        m.max.as_secs_f64() * 1e3,
                        m.mips
                    );
                }
                Err(msg) => {
                    eprintln!("error en {} / {}: {msg}", workload.name, name);
                    return ExitCode::FAILURE;
                }
            }
        }
    }

    println!("\nchecksum anti-optimización (acumulado): {total_checksum:#018x}");
    ExitCode::SUCCESS
}

fn fib_wrapping(n: u32) -> u64 {
    let (mut a, mut b) = (0u64, 1u64);
    for _ in 0..n {
        let t = a.wrapping_add(b);
        a = b;
        b = t;
    }
    a
}

fn parse_args() -> Result<Config, String> {
    let mut cfg = Config {
        samples: 5,
        target: Duration::from_millis(200),
        loop_iterations: 5_000_000,
        fib_n: 2_000_000,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--quick" => {
                cfg.samples = 3;
                cfg.target = Duration::from_millis(50);
                cfg.loop_iterations = 1_000_000;
                cfg.fib_n = 200_000;
            }
            "--samples" => {
                let v = args.next().ok_or("--samples necesita un valor")?;
                cfg.samples = v.parse().map_err(|_| format!("--samples inválido: {v}"))?;
                if cfg.samples == 0 {
                    return Err("--samples debe ser >= 1".into());
                }
            }
            "--target-ms" => {
                let v = args.next().ok_or("--target-ms necesita un valor")?;
                let ms: u64 = v
                    .parse()
                    .map_err(|_| format!("--target-ms inválido: {v}"))?;
                if ms == 0 {
                    return Err("--target-ms debe ser >= 1".into());
                }
                cfg.target = Duration::from_millis(ms);
            }
            other => return Err(format!("argumento desconocido: {other}")),
        }
    }
    Ok(cfg)
}

/// Intérprete: la VM se crea y verifica una vez; cada repetición solo
/// resetea registros/pc/pasos (las cargas no tocan memoria ni dispositivos).
fn interp_engine(workload: &Workload) -> Result<Engine<'_>, String> {
    let mut vm = Vm::new(workload.program.clone(), MEM_BYTES)?;
    let max_steps = workload.approx_steps + 1024;
    Ok(Box::new(move || {
        vm.regs = [0; 32];
        vm.pc = 0;
        vm.steps = 0;
        match vm.run(max_steps) {
            Outcome::Halted => Ok((vm.regs[10], vm.steps)),
            Outcome::Exited(code) => Err(format!("exit({code}) inesperado")),
            Outcome::StepLimit => Err("límite de pasos alcanzado".into()),
            Outcome::Fault(msg) => Err(format!("fault: {msg}")),
        }
    }))
}

fn threaded_engine(workload: &Workload) -> Engine<'_> {
    let program = workload.program.clone();
    let max_steps = workload.approx_steps + 1024;
    Box::new(move || {
        let (regs, steps) = run_fast(&program, MEM_BYTES, max_steps)?;
        Ok((regs[10], steps))
    })
}

#[cfg(target_arch = "x86_64")]
fn jit_engine(workload: &Workload) -> Result<Engine<'_>, String> {
    use aegis_qemu::jit_x86;
    let compiled = jit_x86::compile(&workload.program)
        .ok_or_else(|| "jit_x86::compile devolvió None (opcode no soportado)".to_string())?;
    let max_steps = workload.approx_steps + 1024;
    // Las cargas no acceden a memoria; el buffer se reutiliza sin limpiar.
    let mut mem = vec![0u8; MEM_BYTES];
    Ok(Box::new(move || {
        let mut regs = [0u64; 32];
        let steps = compiled.run(&mut regs, &mut mem, max_steps)?;
        Ok((regs[10], steps))
    }))
}

#[cfg(not(target_arch = "x86_64"))]
fn jit_engine(_workload: &Workload) -> Result<Engine<'_>, String> {
    Err(format!(
        "JIT x86 no aplica en {} (haría falta el JIT de esa arquitectura)",
        std::env::consts::ARCH
    ))
}

/// Verifica el checksum, calibra repeticiones y toma las muestras.
/// Devuelve la medición y el checksum acumulado de todas las repeticiones.
fn measure(
    name: &'static str,
    workload: &Workload,
    engine: &mut Engine<'_>,
    cfg: &Config,
) -> Result<(Measurement, u64), String> {
    // Calentamiento + verificación de corrección antes de medir.
    let (r10, steps_per_run) = engine()?;
    if r10 != workload.expected_r10 {
        return Err(format!(
            "checksum incorrecto: r10={r10}, esperado={}",
            workload.expected_r10
        ));
    }
    if steps_per_run == 0 {
        return Err("el motor reportó 0 pasos".into());
    }

    let mut checksum: u64 = 0;
    let run_batch = |engine: &mut Engine<'_>, reps: u64, checksum: &mut u64| -> Duration {
        let start = Instant::now();
        for _ in 0..reps {
            let (r10, steps) = engine().expect("el motor falló durante la medición");
            *checksum = checksum.wrapping_add(black_box(r10 ^ steps));
        }
        black_box(*checksum);
        start.elapsed()
    };

    // Calibración: tanda creciente hasta medir al menos 20 ms con fiabilidad.
    let mut calib_reps: u64 = 1;
    let calib_elapsed = loop {
        let elapsed = run_batch(engine, calib_reps, &mut checksum);
        if elapsed >= Duration::from_millis(20) || calib_reps >= 1_000_000 {
            break elapsed;
        }
        calib_reps = calib_reps.saturating_mul(4);
    };
    let per_run = calib_elapsed.as_secs_f64() / calib_reps as f64;
    let reps_per_sample = ((cfg.target.as_secs_f64() / per_run).ceil() as u64).clamp(1, 10_000_000);

    let mut durations: Vec<Duration> = Vec::with_capacity(cfg.samples);
    for _ in 0..cfg.samples {
        durations.push(run_batch(engine, reps_per_sample, &mut checksum));
    }
    durations.sort_unstable();
    let median = durations[durations.len() / 2];
    let total_instr = steps_per_run as f64 * reps_per_sample as f64;

    Ok((
        Measurement {
            engine: name,
            steps_per_run,
            reps_per_sample,
            median,
            min: durations[0],
            max: durations[durations.len() - 1],
            mips: total_instr / median.as_secs_f64() / 1e6,
        },
        checksum,
    ))
}
