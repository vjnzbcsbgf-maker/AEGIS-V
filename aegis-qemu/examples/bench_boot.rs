//! Benchmark de arranque de AEGIS-QEMU (sin dependencias, solo `std::time::Instant`).
//!
//! Ejecutar en release (en debug los números no son representativos):
//!   cargo run --release --example bench_boot
//!
//! Qué se mide
//! -----------
//! (a) Lanzamiento MicroVM completo: clonar la imagen (1 palabra HALT),
//!     `Vm::new` (verifica el bytecode y copia el programa a la memoria
//!     guest en offset 0, con la memoria guest a cero) y `run` hasta HALT.
//!     Se mide con 4 KiB y con 64 KiB de memoria guest para ver el coste
//!     de ponerla a cero.
//! (b) Arranque del invitado hasta el primer prompt: `Vm` con
//!     `guest::shell_image()`, entrada UART vacía, hasta que la salida
//!     contiene `aegis# ` por primera vez. Dos variantes:
//!       - imagen pre-ensamblada (clonada en cada corrida): es el arranque
//!         "de VM" propiamente dicho;
//!       - incluyendo `shell_program()` en cada corrida: suma el coste de
//!         ensamblar `guest/shell.aegis` en tiempo de carga.
//!     Como con la entrada vacía `getc` devuelve -1, la shell, tras pintar
//!     el prompt, se queda sondeando `getc` indefinidamente: por eso NO se
//!     mide un `run(límite_grande)` (incluiría ese sondeo hasta agotar el
//!     límite), sino que se avanza con `step()` y se comprueba la salida
//!     tras cada instrucción, parando en el paso exacto en que aparece el
//!     prompt. La búsqueda del prompt es incremental (solo se mira la cola
//!     nueva de la salida, con solape de `len(prompt)-1` bytes por si el
//!     prompt llega partido entre dos `putc`). Como contraste se mide
//!     también por bloques de `run(128)`: más parecido a la ejecución
//!     normal, pero puede ejecutar hasta 127 pasos extra de sondeo tras
//!     el prompt, así que es una cota superior ligeramente pesimista.
//! (c) Frío vs caliente:
//!       - "Frío en proceso": la primera corrida de la shell en este
//!         proceso (una sola muestra, ruidosa: incluye fallos de página,
//!         arenas del asignador y cachés de CPU frías para ese código).
//!       - "Frío de proceso": se relanza este mismo binario como proceso
//!         hijo (`--cold-child=shell|halt`), que hace un único arranque y
//!         sale; se mide spawn+ejecución+salida. Es frío de proceso, pero
//!         con la caché de páginas del SO caliente (el binario ya se ha
//!         ejecutado); un frío de disco real exigiría vaciar esa caché y
//!         no se intenta aquí.
//!       - "Caliente": todas las medianas principales, tras una fase de
//!         calentamiento explícita. Es el régimen de un lanzador que crea
//!         MicroVMs de forma repetida (asignador y cachés ya calientes).
//!
//! Método
//! ------
//! Cada cifra caliente es la mediana de muchas muestras; cada muestra es
//! un lote de N operaciones cronometrado con un solo `Instant` y dividido
//! entre N (así el coste de leer el reloj, ~decenas de ns, no domina en
//! operaciones sub-microsegundo). También se imprime la mediana de
//! muestras individuales (lote = 1) para que se vea ese efecto, junto con
//! mínimo y p95 del lote. Todos los resultados (outcome, pasos, longitud
//! de salida) se comprueban y se pasan por `black_box` para que el
//! compilador no elimine el trabajo medido.

use std::hint::black_box;
use std::process::{Command, Stdio};
use std::time::Instant;

use aegis_qemu::guest;
use aegis_qemu::interp::{Outcome, Vm};

/// HALT: opcode 0xFF en el byte alto, resto de campos a cero.
const HALT_WORD: u32 = 0xFF00_0000;
const PROMPT: &[u8] = b"aegis# ";
/// Memoria guest para la shell. Si la shell necesitara más, subir aquí.
const SHELL_MEM_BYTES: usize = 16 * 1024;
/// Tope de pasos hasta el prompt: si se supera, la shell no arrancó.
const MAX_BOOT_STEPS: u64 = 2_000_000;
/// Bloque de `run()` en la variante por bloques de (b).
const RUN_CHUNK: u64 = 128;

// ---------------------------------------------------------------------------
// Operaciones medidas. Devuelven un checksum (pasos/longitudes) para
// `black_box`; cualquier resultado inesperado es un panic con diagnóstico,
// porque un benchmark de algo que no arrancó no significa nada.
// ---------------------------------------------------------------------------

/// (a) Lanzamiento completo: crear + verificar + cargar + run hasta HALT.
fn launch_halt(mem_bytes: usize) -> u64 {
    let program = vec![HALT_WORD];
    let mut vm = Vm::new(program, mem_bytes).expect("Vm::new(HALT) debe verificar");
    match vm.run(16) {
        Outcome::Halted => vm.steps,
        other => panic!("se esperaba Halted, se obtuvo {}", outcome_name(&other)),
    }
}

/// (b) Arranque de la shell hasta el primer prompt, paso a paso.
/// Devuelve (pasos hasta el prompt, bytes de salida hasta el prompt).
fn boot_shell_to_prompt(image: (Vec<u32>, usize)) -> (u64, usize) {
    // Entrada vacía: no se hace push_input; getc devolverá -1.
    let mut vm = Vm::new_image(image.0, image.1, SHELL_MEM_BYTES)
        .expect("Vm::new_image(shell) debe verificar");
    let mut scanned = 0usize; // bytes de salida ya descartados (sin prompt)
    loop {
        if let Some(outcome) = vm.step() {
            panic!(
                "la shell terminó ({}) antes del prompt; salida: {:?}",
                outcome_name(&outcome),
                String::from_utf8_lossy(&vm.devices.uart.output)
            );
        }
        let out = &vm.devices.uart.output;
        if out.len() > scanned {
            // Solo la cola nueva, con solape por si el prompt viene partido.
            let start = scanned.saturating_sub(PROMPT.len() - 1);
            if contains(&out[start..], PROMPT) {
                return (vm.steps, out.len());
            }
            scanned = out.len();
        }
        if vm.steps >= MAX_BOOT_STEPS {
            panic!(
                "sin prompt tras {MAX_BOOT_STEPS} pasos; salida: {:?}",
                String::from_utf8_lossy(&vm.devices.uart.output)
            );
        }
    }
}

/// (b, contraste) Igual, pero avanzando con `run(RUN_CHUNK)` y comprobando
/// el prompt entre bloques. Puede pasarse hasta RUN_CHUNK-1 pasos de sondeo.
fn boot_shell_to_prompt_chunked(image: (Vec<u32>, usize)) -> (u64, usize) {
    let mut vm = Vm::new_image(image.0, image.1, SHELL_MEM_BYTES)
        .expect("Vm::new_image(shell) debe verificar");
    loop {
        let outcome = vm.run(RUN_CHUNK);
        if contains(&vm.devices.uart.output, PROMPT) {
            return (vm.steps, vm.devices.uart.output.len());
        }
        match outcome {
            Outcome::StepLimit => {
                if vm.steps >= MAX_BOOT_STEPS {
                    panic!(
                        "sin prompt tras {} pasos; salida: {:?}",
                        vm.steps,
                        String::from_utf8_lossy(&vm.devices.uart.output)
                    );
                }
            }
            other => panic!(
                "la shell terminó ({}) antes del prompt; salida: {:?}",
                outcome_name(&other),
                String::from_utf8_lossy(&vm.devices.uart.output)
            ),
        }
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.len() >= needle.len() && haystack.windows(needle.len()).any(|w| w == needle)
}

fn outcome_name(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Halted => "Halted".to_string(),
        Outcome::Exited(code) => format!("Exited({code})"),
        Outcome::StepLimit => "StepLimit".to_string(),
        Outcome::Fault(msg) => format!("Fault({msg})"),
    }
}

// ---------------------------------------------------------------------------
// Estadística: mediana (y min/p95) de muestras por lote.
// ---------------------------------------------------------------------------

struct Stats {
    median_ns: f64,
    min_ns: f64,
    p95_ns: f64,
    samples: usize,
    batch: usize,
    checksum: u64,
}

/// Calienta `warmup` veces y luego toma `samples` muestras de `batch`
/// operaciones; cada muestra se cronometra con un solo `Instant`.
fn measure<F: FnMut() -> u64>(warmup: usize, samples: usize, batch: usize, mut f: F) -> Stats {
    let mut checksum: u64 = 0;
    for _ in 0..warmup {
        checksum = checksum.wrapping_add(black_box(f()));
    }
    let mut per_op_ns: Vec<f64> = Vec::with_capacity(samples);
    for _ in 0..samples {
        let start = Instant::now();
        for _ in 0..batch {
            checksum = checksum.wrapping_add(black_box(f()));
        }
        per_op_ns.push(start.elapsed().as_nanos() as f64 / batch as f64);
    }
    per_op_ns.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let median_ns = if samples % 2 == 1 {
        per_op_ns[samples / 2]
    } else {
        (per_op_ns[samples / 2 - 1] + per_op_ns[samples / 2]) / 2.0
    };
    let p95_ns = per_op_ns[((samples as f64 * 0.95) as usize).min(samples - 1)];
    Stats {
        median_ns,
        min_ns: per_op_ns[0],
        p95_ns,
        samples,
        batch,
        checksum,
    }
}

/// "1234 ns (1.23 µs / 0.001 ms)": siempre las tres unidades.
fn fmt_ns(ns: f64) -> String {
    format!("{ns:.0} ns ({:.2} µs / {:.3} ms)", ns / 1e3, ns / 1e6)
}

fn print_stats(label: &str, stats: &Stats) {
    println!(
        "  {label:<58} mediana {}  [min {}, p95 {}; {} muestras x lote {}; checksum {}]",
        fmt_ns(stats.median_ns),
        fmt_ns(stats.min_ns),
        fmt_ns(stats.p95_ns),
        stats.samples,
        stats.batch,
        stats.checksum,
    );
}

// ---------------------------------------------------------------------------
// (c) Frío de proceso: relanzar este binario haciendo un solo arranque.
// ---------------------------------------------------------------------------

fn cold_child(kind: &str) {
    match kind {
        "shell" => {
            // Incluye ensamblar la shell: es lo que haría un proceso que
            // arranca la VM desde cero.
            let (steps, out_len) = boot_shell_to_prompt(guest::shell_image());
            black_box((steps, out_len));
        }
        "halt" => {
            black_box(launch_halt(4 * 1024));
        }
        other => panic!("--cold-child desconocido: {other}"),
    }
}

/// Mediana de `runs` procesos hijos nuevos (spawn + arranque + salida).
/// `None` si no se puede relanzar el binario (p. ej. current_exe falla).
fn measure_cold_process(kind: &str, runs: usize) -> Option<Stats> {
    let exe = std::env::current_exe().ok()?;
    let arg = format!("--cold-child={kind}");
    let mut per_op_ns: Vec<f64> = Vec::with_capacity(runs);
    for _ in 0..runs {
        let start = Instant::now();
        let status = Command::new(&exe)
            .arg(&arg)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .ok()?;
        let elapsed = start.elapsed().as_nanos() as f64;
        if !status.success() {
            eprintln!("  aviso: el hijo frío '{kind}' salió con {status}; se descarta la medición");
            return None;
        }
        per_op_ns.push(elapsed);
    }
    per_op_ns.sort_by(|a, b| a.partial_cmp(b).unwrap());
    Some(Stats {
        median_ns: per_op_ns[runs / 2],
        min_ns: per_op_ns[0],
        p95_ns: per_op_ns[((runs as f64 * 0.95) as usize).min(runs - 1)],
        samples: runs,
        batch: 1,
        checksum: 0,
    })
}

// ---------------------------------------------------------------------------

fn main() {
    let args: Vec<String> = std::env::args().collect();
    for arg in &args[1..] {
        if let Some(kind) = arg.strip_prefix("--cold-child=") {
            cold_child(kind);
            return;
        }
    }

    println!("AEGIS-QEMU bench_boot — medianas con Instant (usar --release)");
    println!(
        "prompt buscado: {:?}, memoria guest shell: {} KiB",
        String::from_utf8_lossy(PROMPT),
        SHELL_MEM_BYTES / 1024
    );
    println!();

    // (c) Frío en proceso: lo primero que toca la shell/el intérprete en
    // este proceso. Una sola muestra; incluye ensamblar la shell.
    let start = Instant::now();
    let (cold_steps, cold_out_len) = boot_shell_to_prompt(guest::shell_image());
    let cold_in_process_ns = start.elapsed().as_nanos() as f64;
    println!("(c) Frío vs caliente");
    println!(
        "  {:<58} {}  [1 muestra; {cold_steps} pasos, {cold_out_len} bytes hasta el prompt]",
        "frío en proceso: 1ª shell (ensamblar+crear+prompt)",
        fmt_ns(cold_in_process_ns),
    );
    // Frío de proceso: procesos hijos nuevos, un arranque cada uno.
    match measure_cold_process("shell", 31) {
        Some(stats) => print_stats("frío de proceso: spawn+shell hasta prompt+salida", &stats),
        None => {
            println!("  frío de proceso (shell): no disponible (no se pudo relanzar el binario)")
        }
    }
    match measure_cold_process("halt", 31) {
        Some(stats) => print_stats("frío de proceso: spawn+MicroVM HALT+salida", &stats),
        None => {
            println!("  frío de proceso (halt): no disponible (no se pudo relanzar el binario)")
        }
    }
    println!("  (frío de proceso = proceso nuevo, pero caché de páginas del SO caliente)");
    println!();

    // Imagen de la shell ensamblada una vez; en caliente se clona por corrida.
    let shell = guest::shell_image();
    println!(
        "imagen shell: {} palabras ({} bytes)",
        shell.0.len(),
        shell.0.len() * 4
    );
    println!();

    // (a) Lanzamiento MicroVM completo hasta HALT.
    println!("(a) Lanzamiento MicroVM completo (crear+verificar+cargar+run HALT), caliente");
    print_stats(
        "HALT, 4 KiB guest, por lote",
        &measure(1_000, 101, 200, || launch_halt(4 * 1024)),
    );
    print_stats(
        "HALT, 4 KiB guest, muestras individuales",
        &measure(1_000, 1_001, 1, || launch_halt(4 * 1024)),
    );
    print_stats(
        "HALT, 64 KiB guest, por lote",
        &measure(1_000, 101, 200, || launch_halt(64 * 1024)),
    );
    println!();

    // (b) Arranque del invitado hasta el primer prompt, entrada vacía.
    println!("(b) Arranque invitado hasta primer prompt 'aegis# ' (entrada vacía), caliente");
    let (steps, out_len) = boot_shell_to_prompt(shell.clone());
    println!("  referencia: {steps} pasos y {out_len} bytes de salida hasta el prompt");
    print_stats(
        "shell pre-ensamblada, step() exacto, por lote",
        &measure(50, 101, 20, || {
            let (steps, out_len) = boot_shell_to_prompt(shell.clone());
            steps.wrapping_add(out_len as u64)
        }),
    );
    print_stats(
        "shell pre-ensamblada, step() exacto, individuales",
        &measure(50, 201, 1, || {
            let (steps, out_len) = boot_shell_to_prompt(shell.clone());
            steps.wrapping_add(out_len as u64)
        }),
    );
    print_stats(
        "shell pre-ensamblada, run(128) por bloques, por lote",
        &measure(50, 101, 20, || {
            let (steps, out_len) = boot_shell_to_prompt_chunked(shell.clone());
            steps.wrapping_add(out_len as u64)
        }),
    );
    print_stats(
        "shell ensamblando en cada corrida, step() exacto",
        &measure(20, 51, 5, || {
            let (steps, out_len) = boot_shell_to_prompt(guest::shell_image());
            steps.wrapping_add(out_len as u64)
        }),
    );
}
