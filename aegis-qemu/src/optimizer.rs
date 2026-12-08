//! Optimizador peephole seguro para palabras AEGIS (ver `SPEC.md`).
//!
//! Encoding: `opcode[31:24] rd[23:19] rs1[18:14] rs2[13:9] imm9[8:0]`
//! con signo. Este módulo es autocontenido: decodifica los campos
//! directamente y no depende de `isa.rs`.
//!
//! # Reglas aplicadas (solo estas)
//!
//! 1. **Eliminación de identidad**: se elimina `nop` canónico
//!    (`0x0000_0000`) y `addi r, r, 0` (con el campo no usado `rs2 == 0`).
//!    Un `nop`/`addi` con campos no usados a distinto de cero no se toca:
//!    el verificador podría rechazarlo y eliminarlo cambiaría ese fault.
//!    `addi rd, rs1, 0` con `rd != rs1` es un *move* y se conserva.
//! 2. **Constant folding de `addi` consecutivos**: una cadena
//!    `addi rd, rs1, a` seguida de uno o más `addi rd, rd, b_i`
//!    (con `rd != 0`, `rs2 == 0` en todos) se fusiona en un solo
//!    `addi rd, rs1, a + Σb_i` si la suma cabe en `imm9` (`-256..=255`).
//!    La suma es asociativa módulo 2^64, así que el resultado en `rd`
//!    es idéntico. Si la suma no cabe, la cadena se corta ahí y el
//!    siguiente `addi` puede iniciar su propia cadena. Si la suma total
//!    es 0 y `rs1 == rd`, la instrucción fusionada es la identidad y
//!    también se elimina (regla 1).
//! 3. **Nada más se toca**: `ecall`, `load64/8`, `store64/8` y el resto
//!    de instrucciones se copian *verbatim* y en el mismo orden. Nunca
//!    se fusiona a través de ellas (solo se fusionan `addi` adyacentes),
//!    nunca se reordenan y nunca se eliminan: sus efectos (I/O, memoria,
//!    faults por dirección o división) quedan intactos. Por ejemplo un
//!    `divu r0, ...` se conserva porque puede hacer fault por cero.
//!
//! # Seguridad de saltos
//!
//! Se asume, como fija la SPEC para `jal`, que los saltos relativos
//! `jmp`/`jz`/`jnz` calculan `destino = pc + 1 + imm`. Con esa fórmula:
//!
//! - Los `imm` de `jmp`/`jz`/`jnz` se **recalculan** tras eliminar o
//!   fusionar instrucciones, preservando todos los demás bits de la
//!   palabra (incluidos campos no usados).
//! - Un salto cuyo destino es una instrucción identidad eliminada se
//!   redirige a la siguiente instrucción superviviente, que es la que
//!   se habría ejecutado a continuación de la identidad. Si no hay
//!   ninguna (identidad al final), se devuelve copia: redirigirlo al
//!   final dejaría un destino `== len`, que el verificador rechaza.
//! - **No se fusiona** una cadena si algún salto apunta a un `addi`
//!   intermedio de la cadena (aterrizar ahí debe aplicar solo el resto
//!   de la suma, no la suma completa). Apuntar al primer `addi` sí es
//!   seguro: aterriza sobre la instrucción fusionada.
//! - Se devuelve una **copia intacta** del programa si la seguridad no
//!   se puede garantizar:
//!   - hay un `jal`: escribe `rd = pc + 1`, un índice absoluto que el
//!     programa puede observar (guardarlo, imprimirlo) además de usarlo
//!     para volver; desplazar instrucciones cambiaría ese valor;
//!   - hay un `jmpreg`: su destino es un índice absoluto en un registro,
//!     desconocido en tiempo de compilación, y podría aterrizar en
//!     cualquier instrucción eliminada o fusionada;
//!   - hay un opcode desconocido (no se conocen sus efectos ni si es
//!     control de flujo), o un salto con destino fuera de `0..len`
//!     (programa inválido: no se toca), o un `imm` recalculado que no
//!     cupiera en `imm9` (no debería ocurrir al acortar, pero se
//!     comprueba igualmente), o el resultado quedaría vacío (el
//!     verificador rechaza programas vacíos). Así, un programa que
//!     verificaba antes sigue verificando después.
//!
//! # Supuestos del llamante
//!
//! - El programa es código, sin referencias absolutas a sí mismo: sin
//!   datos embebidos (p. ej. `.asciz`) direccionados por índice absoluto
//!   y sin lecturas del propio código vía `load64`. Desplazar
//!   instrucciones invalidaría esos punteros y no son detectables aquí
//!   (`jal`/`jmpreg`, los casos detectables, ya fuerzan copia).
//! - No se preserva el número exacto de pasos: eliminar instrucciones
//!   cambia cualquier observación de `ticks` (ecall 4) o de un límite
//!   de pasos ajustado al paso.

const OP_ADDI: u8 = 0x05;
const OP_JMP: u8 = 0x20;
const OP_JZ: u8 = 0x21;
const OP_JNZ: u8 = 0x22;
const OP_JAL: u8 = 0x23;
const OP_JMPREG: u8 = 0x24;

/// Opcodes conocidos según la SPEC. Cualquier otro fuerza copia intacta.
fn is_known_opcode(op: u8) -> bool {
    matches!(
        op,
        0x00..=0x0B | 0x10..=0x13 | 0x20..=0x24 | 0x30 | 0xFF
    )
}

fn opcode(word: u32) -> u8 {
    (word >> 24) as u8
}

fn rd(word: u32) -> u8 {
    ((word >> 19) & 0x1F) as u8
}

fn rs1(word: u32) -> u8 {
    ((word >> 14) & 0x1F) as u8
}

fn rs2(word: u32) -> u8 {
    ((word >> 9) & 0x1F) as u8
}

/// `imm9` con signo, en `-256..=255`.
fn imm(word: u32) -> i32 {
    let raw = (word & 0x1FF) as i32;
    if raw >= 256 {
        raw - 512
    } else {
        raw
    }
}

fn with_imm(word: u32, new_imm: i32) -> u32 {
    (word & !0x1FF) | ((new_imm as u32) & 0x1FF)
}

/// `nop` canónico o `addi r, r, 0` con campos no usados a cero:
/// ejecutarla no cambia registros, memoria ni control de flujo.
fn is_identity(word: u32) -> bool {
    word == 0
        || (opcode(word) == OP_ADDI && rs2(word) == 0 && rd(word) == rs1(word) && imm(word) == 0)
}

/// `addi` transformable (campo no usado `rs2` a cero).
fn is_clean_addi(word: u32) -> bool {
    opcode(word) == OP_ADDI && rs2(word) == 0
}

/// Optimiza `words` según las reglas del módulo. Nunca devuelve un
/// programa más largo que la entrada; si la seguridad de saltos lo
/// impide, devuelve una copia exacta de la entrada.
pub fn optimize(words: &[u32]) -> Vec<u32> {
    let len = words.len();

    // Fase de validación: opcodes conocidos, sin jal/jmpreg, y destinos
    // de salto relativos dentro de rango. Si algo falla, copia intacta.
    let mut branch_targets = vec![false; len];
    for (i, &word) in words.iter().enumerate() {
        let op = opcode(word);
        if !is_known_opcode(op) || op == OP_JAL || op == OP_JMPREG {
            return words.to_vec();
        }
        if matches!(op, OP_JMP | OP_JZ | OP_JNZ) {
            let target = i as i64 + 1 + imm(word) as i64;
            if target < 0 || target >= len as i64 {
                return words.to_vec();
            }
            branch_targets[target as usize] = true;
        }
    }

    // Construcción en una pasada. `map[i]` es el índice en la salida al
    // que corresponde el índice `i` de la entrada: para una instrucción
    // superviviente, su posición; para una identidad eliminada, la
    // posición que ocupará la siguiente superviviente (o el final).
    let mut out: Vec<u32> = Vec::with_capacity(len);
    let mut map: Vec<usize> = vec![0; len + 1];
    // Saltos emitidos pendientes de recalcular: (índice en salida,
    // destino en índices de entrada).
    let mut branches: Vec<(usize, usize)> = Vec::new();

    let mut i = 0;
    while i < len {
        let word = words[i];
        let op = opcode(word);

        if is_identity(word) {
            map[i] = out.len();
            i += 1;
            continue;
        }

        if is_clean_addi(word) && rd(word) != 0 {
            // Cadena de addi sobre el mismo registro: absorber los
            // siguientes `addi rd, rd, b` adyacentes mientras la suma
            // quepa en imm9 y ningún salto aterrice en ellos.
            let reg = rd(word);
            let mut sum = imm(word);
            let mut j = i + 1;
            while j < len {
                let next = words[j];
                if branch_targets[j]
                    || !is_clean_addi(next)
                    || rd(next) != reg
                    || rs1(next) != reg
                    || !(-256..=255).contains(&(sum + imm(next)))
                {
                    break;
                }
                sum += imm(next);
                map[j] = out.len();
                j += 1;
            }
            map[i] = out.len();
            if sum == 0 && rs1(word) == reg {
                // La cadena entera es la identidad: se elimina.
            } else {
                out.push(with_imm(word, sum));
            }
            i = j;
            continue;
        }

        // Cualquier otra instrucción (ecall, load/store, saltos, ALU,
        // halt, addi no transformable): verbatim y en orden.
        map[i] = out.len();
        if matches!(op, OP_JMP | OP_JZ | OP_JNZ) {
            let target = (i as i64 + 1 + imm(word) as i64) as usize;
            branches.push((out.len(), target));
        }
        out.push(word);
        i += 1;
    }
    map[len] = out.len();

    // Un programa no vacío no debe quedar vacío (el verificador lo
    // rechaza): p. ej. un programa de solo nops se devuelve intacto.
    if out.is_empty() && len > 0 {
        return words.to_vec();
    }

    // Recalcular los imm de salto con destino = pc + 1 + imm.
    for (out_index, target) in branches {
        if map[target] >= out.len() {
            // El destino era una identidad final eliminada: quedaría
            // un destino == len, que el verificador rechaza.
            return words.to_vec();
        }
        let new_imm = map[target] as i64 - (out_index as i64 + 1);
        if !(-256..=255).contains(&new_imm) {
            return words.to_vec();
        }
        out[out_index] = with_imm(out[out_index], new_imm as i32);
    }

    out
}

#[cfg(test)]
mod tests {
    use super::optimize;

    fn enc(op: u8, rd: u8, rs1: u8, rs2: u8, imm: i32) -> u32 {
        ((op as u32) << 24)
            | ((rd as u32) << 19)
            | ((rs1 as u32) << 14)
            | ((rs2 as u32) << 9)
            | ((imm as u32) & 0x1FF)
    }

    fn nop() -> u32 {
        0
    }
    fn halt() -> u32 {
        enc(0xFF, 0, 0, 0, 0)
    }
    fn addi(rd: u8, rs1: u8, imm: i32) -> u32 {
        enc(0x05, rd, rs1, 0, imm)
    }
    fn jmp(imm: i32) -> u32 {
        enc(0x20, 0, 0, 0, imm)
    }
    fn jz(rs1: u8, imm: i32) -> u32 {
        enc(0x21, 0, rs1, 0, imm)
    }
    fn jnz(rs1: u8, imm: i32) -> u32 {
        enc(0x22, 0, rs1, 0, imm)
    }

    #[test]
    fn empty_and_plain_program_unchanged() {
        assert_eq!(optimize(&[]), Vec::<u32>::new());
        let prog = [addi(1, 0, 7), halt()];
        assert_eq!(optimize(&prog), prog);
    }

    #[test]
    fn removes_nop_and_identity_addi() {
        assert_eq!(optimize(&[nop(), halt()]), [halt()]);
        assert_eq!(optimize(&[addi(1, 1, 0), halt()]), [halt()]);
        assert_eq!(optimize(&[addi(0, 0, 0), nop(), nop(), halt()]), [halt()]);
    }

    #[test]
    fn keeps_move_and_noncanonical_identity() {
        // addi rd, rs1, 0 con rd != rs1 es un move.
        let prog = [addi(1, 2, 0), halt()];
        assert_eq!(optimize(&prog), prog);
        // nop con campos no usados != 0 y addi identidad con rs2 != 0:
        // podrían ser fault del verificador, no se tocan.
        let prog = [0x0000_0001, halt()];
        assert_eq!(optimize(&prog), prog);
        let prog = [enc(0x05, 1, 1, 3, 0), halt()];
        assert_eq!(optimize(&prog), prog);
    }

    #[test]
    fn folds_consecutive_addi_same_register() {
        assert_eq!(
            optimize(&[addi(1, 0, 10), addi(1, 1, 5), halt()]),
            [addi(1, 0, 15), halt()]
        );
        // Cadena de tres, con negativos.
        assert_eq!(
            optimize(&[addi(2, 3, 100), addi(2, 2, -30), addi(2, 2, 7), halt()]),
            [addi(2, 3, 77), halt()]
        );
        // Suma total cero sobre el mismo registro: identidad, se elimina.
        assert_eq!(optimize(&[addi(1, 1, 5), addi(1, 1, -5), halt()]), [halt()]);
        // Suma total cero desde otro registro: queda el move.
        assert_eq!(
            optimize(&[addi(1, 2, 5), addi(1, 1, -5), halt()]),
            [addi(1, 2, 0), halt()]
        );
    }

    #[test]
    fn fold_respects_imm9_range_and_restarts_chain() {
        // 200 + 200 no cabe en imm9: no se fusiona.
        let prog = [addi(1, 0, 200), addi(1, 1, 200), halt()];
        assert_eq!(optimize(&prog), prog);
        // 200, 200, -200: la primera queda; 200 + (-200) = identidad.
        assert_eq!(
            optimize(&[addi(1, 1, 200), addi(1, 1, 200), addi(1, 1, -200), halt()]),
            [addi(1, 1, 200), halt()]
        );
        // Límites exactos de imm9.
        assert_eq!(
            optimize(&[addi(1, 0, 255), addi(1, 1, 0), halt()]),
            [addi(1, 0, 255), halt()]
        );
        assert_eq!(
            optimize(&[addi(1, 0, -256), addi(1, 1, 0), halt()]),
            [addi(1, 0, -256), halt()]
        );
    }

    #[test]
    fn no_fold_across_registers_or_r0() {
        // El segundo addi no lee el registro que escribe el primero.
        let prog = [addi(1, 0, 10), addi(2, 2, 5), halt()];
        assert_eq!(optimize(&prog), prog);
        // Escrituras a r0 se ignoran; no se fusiona sobre r0.
        let prog = [addi(0, 1, 5), addi(0, 0, 5), halt()];
        assert_eq!(optimize(&prog), prog);
    }

    #[test]
    fn ecall_load_store_verbatim_and_block_folding() {
        let ecall_putc = enc(0x30, 0, 0, 0, 1);
        let load64 = enc(0x10, 3, 4, 0, 16);
        let store64 = enc(0x11, 3, 4, 0, 24);
        let load8 = enc(0x12, 5, 4, 0, -1);
        let store8 = enc(0x13, 5, 4, 0, 0);
        // Sin fusión a través de ecall.
        let prog = [addi(1, 0, 10), ecall_putc, addi(1, 1, 5), halt()];
        assert_eq!(optimize(&prog), prog);
        // load/store intactos y en orden aunque se elimine un nop previo.
        assert_eq!(
            optimize(&[nop(), load64, store64, load8, store8, ecall_putc, halt()]),
            [load64, store64, load8, store8, ecall_putc, halt()]
        );
        // divu con rd = r0 puede hacer fault por cero: se conserva.
        let divu = enc(0x04, 0, 1, 2, 0);
        assert_eq!(optimize(&[divu, halt()]), [divu, halt()]);
    }

    #[test]
    fn branch_forward_recalculated_over_removed_nop() {
        // jmp -> índice 3, saltando un nop y un addi.
        let prog = [jmp(2), nop(), addi(1, 0, 99), halt()];
        // Sin el nop, halt queda en 2: imm = 2 - (0 + 1) = 1.
        assert_eq!(optimize(&prog), [jmp(1), addi(1, 0, 99), halt()]);
    }

    #[test]
    fn branch_to_removed_identity_lands_on_next_instruction() {
        // jmp -> nop (índice 1); debe aterrizar en halt.
        let prog = [jmp(0), nop(), halt()];
        assert_eq!(optimize(&prog), [jmp(0), halt()]);
        // jz -> addi identidad (índice 2); debe aterrizar en halt.
        let prog = [jz(1, 1), addi(2, 0, 7), addi(2, 2, 0), halt()];
        assert_eq!(optimize(&prog), [jz(1, 1), addi(2, 0, 7), halt()]);
    }

    #[test]
    fn branch_backward_recalculated_over_removed_nop() {
        // Bucle: r1 = 3; (1) r1 -= 1; nop; jnz r1 -> 1; halt.
        let prog = [addi(1, 0, 3), addi(1, 1, -1), nop(), jnz(1, -3), halt()];
        // Sin el nop, jnz queda en 2 y su destino sigue en 1: imm = -2.
        assert_eq!(
            optimize(&prog),
            [addi(1, 0, 3), addi(1, 1, -1), jnz(1, -2), halt()]
        );
    }

    #[test]
    fn fold_blocked_when_branch_targets_middle_of_chain() {
        // jz -> segundo addi (índice 2): aterrizar ahí suma solo 5.
        let prog = [jz(1, 1), addi(2, 0, 10), addi(2, 2, 5), halt()];
        assert_eq!(optimize(&prog), prog);
    }

    #[test]
    fn fold_allowed_when_branch_targets_chain_head() {
        // jmp -> primer addi (índice 1): aterriza en la fusionada.
        let prog = [jmp(0), addi(2, 0, 10), addi(2, 2, 5), halt()];
        assert_eq!(optimize(&prog), [jmp(0), addi(2, 0, 15), halt()]);
    }

    #[test]
    fn jal_and_jmpreg_force_exact_copy() {
        // jal escribe pc+1 (índice absoluto observable): no se desplaza nada.
        let prog = [nop(), enc(0x23, 31, 0, 0, 0), halt()];
        assert_eq!(optimize(&prog), prog);
        // jmpreg salta a un índice absoluto desconocido.
        let prog = [nop(), addi(1, 1, 5), addi(1, 1, 5), enc(0x24, 0, 31, 0, 0)];
        assert_eq!(optimize(&prog), prog);
    }

    #[test]
    fn unknown_opcode_and_bad_branch_force_exact_copy() {
        let prog = [nop(), enc(0x40, 1, 2, 3, 0), halt()];
        assert_eq!(optimize(&prog), prog);
        // Destino fuera del programa.
        let prog = [nop(), jmp(10), halt()];
        assert_eq!(optimize(&prog), prog);
        let prog = [jmp(-5), nop(), halt()];
        assert_eq!(optimize(&prog), prog);
    }

    #[test]
    fn result_stays_verifiable() {
        // jmp -> len ya es inválido para el verificador: copia intacta.
        let prog = [jmp(1), nop()];
        assert_eq!(optimize(&prog), prog);
        // jmp -> nop final: eliminarlo dejaría destino == len.
        let prog = [jmp(0), nop()];
        assert_eq!(optimize(&prog), prog);
        // Un programa de solo identidades no queda vacío.
        let prog = [nop(), addi(1, 1, 0)];
        assert_eq!(optimize(&prog), prog);
    }
}
