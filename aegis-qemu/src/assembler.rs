//! Ensamblador propio de AEGIS-QEMU (ver SPEC.md, sección assembler).
//!
//! API: [`assemble`]`(src) -> Result<Vec<Word>, String>`.
//! Todos los errores llevan el número de línea (1-based): `line N: ...`.
//!
//! # Sintaxis exacta
//!
//! - Una instrucción/directiva por línea. Comentarios con `#`, `;` o `//`
//!   (no dentro de literales de cadena/carácter). Líneas en blanco ignoradas.
//! - Etiquetas: `nombre:` solas en la línea o seguidas de instrucción en la
//!   misma línea; varias etiquetas pueden preceder a una instrucción.
//!   Nombre: `[A-Za-z_.$][A-Za-z0-9_.$]*`, sensible a mayúsculas.
//!   Una etiqueta de salto vale el índice de palabra; usada como valor
//!   (`li`, `.word`, `addi`, offset de memoria) vale su dirección en bytes
//!   en memoria guest, es decir `índice * 4` (el programa se copia en el
//!   offset 0). Se admite `etiqueta+imm` / `etiqueta-imm` como valor.
//! - Registros `r0`..`r31` (r0 siempre 0). Alias: `zero`=r0, `ra`=r31,
//!   `sp`=r2, `a0`..`a7`=r10..r17, `t0`..`t5`=r5,r6,r7,r28,r29,r30
//!   (sin `t6`: r31 es `ra` en esta ISA),
//!   `s0`..`s11`=r8,r9,r18..r27. Mnemónicos y registros sin distinción de
//!   mayúsculas; la sintaxis canónica es en minúscula.
//! - Inmediatos: decimal, `0x` hex, `0b` binario, `0o` octal, con signo y
//!   `_` separadores; literal de carácter `'A'`, `'\n'`, etc.
//! - Constantes: `.equ NOMBRE, valor` (o `.set`, o `NOMBRE = valor`);
//!   luego `NOMBRE` vale ese entero en cualquier operando inmediato.
//!
//! ## Instrucciones (imm9 con signo: -256..=255)
//! ```text
//! nop | halt
//! add|sub|mul|divu|and|or|xor|sll|srl|slt  rd, rs1, rs2   (div = divu)
//! addi  rd, rs1, imm9
//! load64|load8    rd,   imm9(rbase)     ; rd=destino, rs1=rbase
//! store64|store8  rsrc, imm9(rbase)     ; rd=rsrc (valor), rs1=rbase
//! jmp etiqueta | jz rs1, etiqueta | jnz rs1, etiqueta
//! jal rd, etiqueta                      ; rd=pc+1, pc=pc+1+imm
//! jmpreg rs1                            ; pc=regs[rs1]  (jr = alias)
//! ecall imm9                            ; 1=putc 2=getc 3=exit 4=ticks 5=puts
//! ```
//! Los saltos codifican `imm = destino - (pc + 1)` en palabras y deben
//! caber en imm9 (±256 palabras) o es error. Un destino numérico se
//! interpreta como índice absoluto de palabra (como una etiqueta).
//! Los campos no usados se codifican a 0 (lo exige el verificador).
//!
//! ## Pseudo-instrucciones
//! ```text
//! li rd, imm32        ; también li rd, etiqueta[±imm]
//! la rd, etiqueta     ; = li rd, etiqueta
//! mv rd, rs           ; = addi rd, rs, 0
//! neg rd, rs          ; = sub rd, r0, rs
//! j etiqueta          ; = jmp etiqueta
//! beqz rs, etiqueta   ; = jz  ;  bnez rs, etiqueta = jnz
//! call etiqueta       ; = jal r31, etiqueta
//! ret                 ; = jmpreg r31
//! slli rd, rs, k      ; k en 0..=63
//! srli rd, rs, k      ; k en 0..=63, requiere rd != rs si k > 0
//! ```
//! `li` acepta `-2^31 ..= 2^32-1`: un valor negativo se extiende con signo
//! a 64 bits (`li rd,-1` => `u64::MAX`) y uno no negativo se extiende con
//! ceros (`li rd,0xFFFFFFFF` => `0x0000_0000_FFFF_FFFF`). Expansión sin
//! pisar ningún registro ajeno: `Sll` necesita el conteo en un registro y
//! la SPEC no reserva ningún scratch, así que `li` construye el valor por
//! bytes con `addi` + `add rd,rd,rd` (desplazar 1 bit) repetido; el primer
//! byte de un negativo entra como byte con signo, de ahí la extensión
//! correcta. Tamaño: 1 palabra si cabe en imm9, 2 si cabe en dos `addi`
//! (-512..=510), si no 1 + 9 por byte restante (máx. 28), menos los
//! `addi` de byte 0 omitidos. `slli/srli` con `rd != rs` sí se expanden
//! vía `addi rd,r0,k` + `sll/srl rd,rs,rd`; `slli rd,rd,k` usa `k`
//! duplicaciones `add rd,rd,rd`.
//!
//! ## Directivas de datos (flujo único código+datos, palabras de 4 bytes)
//! ```text
//! .asciz "texto"      ; bytes UTF-8 + NUL final, empaquetados LE en palabras
//! .ascii "texto"      ; igual sin NUL   (.string = .asciz)
//! .byte  b, ...       ; bytes empaquetados LE, relleno 0 hasta palabra
//! .word  v, ...       ; una palabra cruda por valor (etiqueta = dir. bytes)
//! .zero  n            ; n bytes a cero, redondeado a palabra (.space = alias)
//! .align n            ; rellena con nop hasta dirección múltiplo de n BYTES
//! .balign n           ; alias de .align ; n potencia de dos, 1..=65536
//! .p2align k          ; alinea a 2^k bytes, k en 0..=16
//! .text .data .rodata .bss .section ... .globl/.global nombre
//!                     ; aceptadas como no-op (hay un solo flujo)
//! ```
//! Escapes en cadenas: `\n \r \t \0 \\ \" \' \xHH \u{...}`. Se admiten
//! varias cadenas separadas por comas; en `.asciz` cada una lleva su NUL.
//! Cada directiva de bytes empieza en frontera de palabra y rellena la
//! última con ceros, así que su etiqueta es dirección byte `índice*4`.
//! OJO: los datos embebidos quedan dentro del programa verificado; unas
//! palabras de cadena pueden no decodificar como instrucciones válidas.
//!
//! Fuente vacía => `Ok(vec![])` (el verificador rechazará Empty después).

use crate::isa::{encode, Opcode, Word};
use std::collections::HashMap;

/// Ensambla `src` a palabras AEGIS. Ver la documentación del módulo.
pub fn assemble(src: &str) -> Result<Vec<Word>, String> {
    Ok(assemble_inner(src, false)?.0)
}

/// Ensambla una imagen código+datos: devuelve (palabras, nº de palabras de
/// código). Los datos (.asciz/.byte/.word/.zero) deben ir al final; el
/// verificador solo debe verificar el prefijo de código.
pub fn assemble_image(src: &str) -> Result<(Vec<Word>, usize), String> {
    assemble_inner(src, true)
}

fn assemble_inner(src: &str, strict_image: bool) -> Result<(Vec<Word>, usize), String> {
    let mut constants: HashMap<String, i64> = HashMap::new();
    let mut stmts: Vec<Stmt> = Vec::new();
    for (i, raw) in src.lines().enumerate() {
        parse_line(raw, i + 1, &mut constants, &mut stmts)?;
    }
    // Etiquetas duplicadas o en conflicto con constantes: error temprano.
    let mut seen: HashMap<&str, usize> = HashMap::new();
    for stmt in &stmts {
        for (name, line) in &stmt.labels {
            if let Some(first) = seen.insert(name.as_str(), *line) {
                return Err(err(
                    *line,
                    &format!("duplicate label '{name}' (first defined at line {first})"),
                ));
            }
            if constants.contains_key(name) {
                return Err(err(
                    *line,
                    &format!("label '{name}' conflicts with a .equ constant of the same name"),
                ));
            }
        }
    }
    // Layout iterativo: el tamaño de `li rd, etiqueta` depende de la
    // dirección de la etiqueta, que depende de los tamaños anteriores.
    // Partiendo de tamaños mínimos, las direcciones solo crecen y el
    // proceso converge en pocas pasadas.
    let mut labels: HashMap<String, usize> = HashMap::new();
    let mut passes = 0;
    let (sizes, total) = loop {
        passes += 1;
        if passes > 100 {
            return Err("assembler: label layout did not converge".to_string());
        }
        let (new_labels, sizes, total) = layout(&stmts, &labels, &constants)?;
        if new_labels == labels {
            break (sizes, total);
        }
        labels = new_labels;
    };
    let mut out: Vec<Word> = Vec::with_capacity(total);
    let mut index = 0usize;
    for (stmt, &size) in stmts.iter().zip(&sizes) {
        let words = encode_stmt(stmt, index, &labels, &constants)?;
        if words.len() != size {
            return Err(err(
                stmt.line,
                "internal error: statement size changed during encoding",
            ));
        }
        out.extend(words);
        index += size;
    }
    debug_assert_eq!(out.len(), total);
    // Primera palabra de datos: todo lo posterior debe ser datos.
    let mut code_len = total;
    let mut idx = 0usize;
    for (stmt, &size) in stmts.iter().zip(&sizes) {
        let is_data = matches!(stmt.kind, Kind::Bytes(_) | Kind::Words(_) | Kind::Zero(_));
        if is_data && code_len == total {
            code_len = idx;
        } else if strict_image
            && !is_data
            && code_len != total
            && !matches!(stmt.kind, Kind::Empty | Kind::Align(_))
        {
            return Err(err(
                stmt.line,
                "código después de datos: la imagen exige datos al final",
            ));
        }
        idx += size;
    }
    Ok((out, code_len))
}

fn err(line: usize, msg: &str) -> String {
    format!("line {line}: {msg}")
}

// ---------------------------------------------------------------- parseo

#[derive(Debug, Clone)]
enum Value {
    Const(i64),
    /// Etiqueta (dirección en bytes) más desplazamiento.
    Label(String, i64),
}

#[derive(Debug, Clone)]
enum Kind {
    Empty,
    Instr {
        mnemonic: String,
        operands: Vec<String>,
    },
    Bytes(Vec<u8>),
    Words(Vec<Value>),
    Align(usize), // alineación en bytes, potencia de dos
    Zero(usize),  // bytes a cero
}

#[derive(Debug, Clone)]
struct Stmt {
    line: usize,
    labels: Vec<(String, usize)>,
    kind: Kind,
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || c == '.' || c == '$'
}
fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '$'
}
fn is_valid_ident(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if is_ident_start(c) => chars.all(is_ident_char),
        _ => false,
    }
}

/// Quita el comentario (`#`, `;`, `//`) respetando cadenas y caracteres.
fn strip_comment(line: &str) -> &str {
    let b = line.as_bytes();
    let (mut in_str, mut in_chr, mut esc) = (false, false, false);
    let mut i = 0;
    while i < b.len() {
        let c = b[i] as char;
        if esc {
            esc = false;
        } else if (in_str || in_chr) && c == '\\' {
            esc = true;
        } else if in_str {
            if c == '"' {
                in_str = false;
            }
        } else if in_chr {
            if c == '\'' {
                in_chr = false;
            }
        } else if c == '"' {
            in_str = true;
        } else if c == '\'' {
            in_chr = true;
        } else if c == '#' || c == ';' || (c == '/' && b.get(i + 1) == Some(&b'/')) {
            return &line[..i];
        }
        i += 1;
    }
    line
}

/// Si `s` empieza por `nombre:` devuelve (nombre, resto).
fn take_label(s: &str) -> Option<(&str, &str)> {
    let mut end = 0;
    for (i, c) in s.char_indices() {
        if i == 0 {
            if !is_ident_start(c) {
                return None;
            }
        } else if !is_ident_char(c) {
            end = i;
            break;
        }
        end = i + c.len_utf8();
    }
    let (name, rest) = s.split_at(end);
    let rest = rest.trim_start();
    rest.strip_prefix(':').map(|r| (name, r.trim_start()))
}

fn parse_line(
    raw: &str,
    line: usize,
    constants: &mut HashMap<String, i64>,
    stmts: &mut Vec<Stmt>,
) -> Result<(), String> {
    let mut rest = strip_comment(raw).trim();
    let mut labels: Vec<(String, usize)> = Vec::new();
    while let Some((name, after)) = take_label(rest) {
        labels.push((name.to_string(), line));
        rest = after;
    }
    if rest.is_empty() {
        if !labels.is_empty() {
            stmts.push(Stmt {
                line,
                labels,
                kind: Kind::Empty,
            });
        }
        return Ok(());
    }
    // Asignación de constante: NOMBRE = valor
    if labels.is_empty() {
        if let Some(eq) = find_assignment(rest) {
            let (name, value_src) = rest.split_at(eq);
            let name = name.trim();
            if is_valid_ident(name) {
                let value = parse_const(value_src[1..].trim(), constants, line)?;
                insert_constant(constants, name, value, line)?;
                return Ok(());
            }
        }
    }
    if let Some(directive) = rest.strip_prefix('.') {
        // Ojo: una etiqueta local tipo `.L1:` ya se consumió arriba; aquí
        // solo llegan directivas (sin ':').
        let (name, args) = split_mnemonic(directive);
        let kind = parse_directive(&name.to_ascii_lowercase(), args, line, constants)?;
        stmts.push(Stmt { line, labels, kind });
        return Ok(());
    }
    let (mnemonic, args) = split_mnemonic(rest);
    if mnemonic.is_empty() || !mnemonic.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(err(line, &format!("expected an instruction, got '{rest}'")));
    }
    stmts.push(Stmt {
        line,
        labels,
        kind: Kind::Instr {
            mnemonic: mnemonic.to_ascii_lowercase(),
            operands: split_operands(args),
        },
    });
    Ok(())
}

/// Posición de un `=` de asignación (no `==`) fuera de literales.
fn find_assignment(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let (mut in_str, mut in_chr) = (false, false);
    for i in 0..b.len() {
        match b[i] as char {
            '"' if !in_chr => in_str = !in_str,
            '\'' if !in_str => in_chr = !in_chr,
            '=' if !in_str && !in_chr && b.get(i + 1) != Some(&b'=') => return Some(i),
            _ => {}
        }
    }
    None
}

fn split_mnemonic(s: &str) -> (&str, &str) {
    let s = s.trim_start();
    match s.find(|c: char| c.is_whitespace()) {
        Some(i) => (&s[..i], s[i..].trim()),
        None => (s, ""),
    }
}

/// Operandos separados por comas y/o espacios, respetando literales.
/// `8 ( r2 )` se recompone como un solo operando `8(r2)`.
fn split_operands(s: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let (mut in_str, mut in_chr, mut esc) = (false, false, false);
    // Separador que precedía al token actual: solo se recompone un
    // operando partido por espacios (`8 ( r2 )`), nunca tras una coma
    // (`load8 r10, (r11)` son dos operandos).
    let mut cur_sep: Option<char> = None;
    let push = |out: &mut Vec<String>, tok: String, sep: Option<char>| {
        if tok.is_empty() {
            return;
        }
        let merge = sep == Some(' ')
            && matches!(out.last(), Some(last)
            if last.ends_with('(') || tok.starts_with('(') || tok.starts_with(')'));
        if merge {
            out.last_mut().unwrap().push_str(&tok);
        } else {
            out.push(tok);
        }
    };
    for c in s.chars() {
        if esc {
            cur.push(c);
            esc = false;
        } else if (in_str || in_chr) && c == '\\' {
            cur.push(c);
            esc = true;
        } else if in_str {
            cur.push(c);
            if c == '"' {
                in_str = false;
            }
        } else if in_chr {
            cur.push(c);
            if c == '\'' {
                in_chr = false;
            }
        } else if c == '"' {
            cur.push(c);
            in_str = true;
        } else if c == '\'' {
            cur.push(c);
            in_chr = true;
        } else if c == ',' || c.is_whitespace() {
            if !cur.is_empty() {
                push(&mut out, std::mem::take(&mut cur), cur_sep);
                cur_sep = Some(if c == ',' { ',' } else { ' ' });
            } else if c == ',' {
                cur_sep = Some(',');
            }
        } else {
            cur.push(c);
        }
    }
    push(&mut out, cur, cur_sep);
    out
}

fn insert_constant(
    constants: &mut HashMap<String, i64>,
    name: &str,
    value: i64,
    line: usize,
) -> Result<(), String> {
    if constants.insert(name.to_string(), value).is_some() {
        return Err(err(line, &format!("duplicate constant '{name}'")));
    }
    Ok(())
}

fn parse_directive(
    name: &str,
    args: &str,
    line: usize,
    constants: &mut HashMap<String, i64>,
) -> Result<Kind, String> {
    match name {
        "asciz" | "string" | "ascii" => {
            let mut bytes = Vec::new();
            for s in parse_strings(args, line)? {
                bytes.extend_from_slice(&s);
                if name != "ascii" {
                    bytes.push(0);
                }
            }
            Ok(Kind::Bytes(bytes))
        }
        "byte" => {
            let ops = split_operands(args);
            if ops.is_empty() {
                return Err(err(line, ".byte needs at least one value"));
            }
            let mut bytes = Vec::new();
            for op in &ops {
                let v = parse_const(op, constants, line)?;
                if !(-128..=255).contains(&v) {
                    return Err(err(
                        line,
                        &format!(".byte value {v} out of range -128..=255"),
                    ));
                }
                bytes.push(v as u8);
            }
            Ok(Kind::Bytes(bytes))
        }
        "word" => {
            let ops = split_operands(args);
            if ops.is_empty() {
                return Err(err(line, ".word needs at least one value"));
            }
            let mut values = Vec::new();
            for op in &ops {
                values.push(parse_value(op, constants, line)?);
            }
            Ok(Kind::Words(values))
        }
        "zero" | "space" => {
            let ops = split_operands(args);
            if ops.len() != 1 {
                return Err(err(line, &format!(".{name} needs exactly one byte count")));
            }
            let n = parse_const(&ops[0], constants, line)?;
            if !(0..=16_777_216).contains(&n) {
                return Err(err(
                    line,
                    &format!(".{name} count {n} out of range 0..=16777216"),
                ));
            }
            Ok(Kind::Zero(n as usize))
        }
        "align" | "balign" => {
            let ops = split_operands(args);
            if ops.len() != 1 {
                return Err(err(
                    line,
                    &format!(".{name} needs exactly one byte alignment"),
                ));
            }
            let n = parse_const(&ops[0], constants, line)?;
            if !(1..=65_536).contains(&n) || !(n as u64).is_power_of_two() {
                return Err(err(
                    line,
                    &format!(
                        ".{name} {n}: alignment must be a power of two in bytes, 1..=65536 \
                     (use .p2align k for 2^k)"
                    ),
                ));
            }
            Ok(Kind::Align(n as usize))
        }
        "p2align" => {
            let ops = split_operands(args);
            if ops.len() != 1 {
                return Err(err(line, ".p2align needs exactly one exponent"));
            }
            let k = parse_const(&ops[0], constants, line)?;
            if !(0..=16).contains(&k) {
                return Err(err(
                    line,
                    &format!(".p2align exponent {k} out of range 0..=16"),
                ));
            }
            Ok(Kind::Align(1usize << k))
        }
        "equ" | "set" => {
            let ops = split_operands(args);
            if ops.len() != 2 || !is_valid_ident(&ops[0]) {
                return Err(err(line, &format!(".{name} syntax: .{name} NAME, value")));
            }
            let value = parse_const(&ops[1], constants, line)?;
            insert_constant(constants, &ops[0], value, line)?;
            Ok(Kind::Empty)
        }
        // Un solo flujo código+datos: estas directivas no hacen nada.
        "text" | "data" | "rodata" | "bss" | "section" | "globl" | "global" | "type" | "size" => {
            Ok(Kind::Empty)
        }
        _ => Err(err(line, &format!("unknown directive '.{name}'"))),
    }
}

/// Una o varias cadenas `"..."` separadas por comas.
fn parse_strings(args: &str, line: usize) -> Result<Vec<Vec<u8>>, String> {
    let chars: Vec<char> = args.chars().collect();
    let mut i = 0usize;
    let mut out = Vec::new();
    loop {
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        if chars[i] != '"' {
            return Err(err(line, "expected a \"...\" string literal"));
        }
        i += 1;
        let mut bytes = Vec::new();
        loop {
            if i >= chars.len() {
                return Err(err(line, "unterminated string literal"));
            }
            let c = chars[i];
            i += 1;
            match c {
                '"' => break,
                '\\' => {
                    let (b, consumed) = parse_escape(&chars[i..], line)?;
                    bytes.extend_from_slice(&b);
                    i += consumed;
                }
                _ => {
                    let mut buf = [0u8; 4];
                    bytes.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                }
            }
        }
        out.push(bytes);
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        if i < chars.len() {
            if chars[i] != ',' {
                return Err(err(line, "expected ',' between string literals"));
            }
            i += 1;
        }
    }
    if out.is_empty() {
        return Err(err(line, "expected a \"...\" string literal"));
    }
    Ok(out)
}

/// Escape tras la `\`: devuelve los bytes y cuántos chars consumió.
fn parse_escape(chars: &[char], line: usize) -> Result<(Vec<u8>, usize), String> {
    let bad = |what: &str| err(line, &format!("invalid escape {what} in string literal"));
    match chars.first() {
        None => Err(err(line, "unterminated string literal")),
        Some('n') => Ok((vec![b'\n'], 1)),
        Some('r') => Ok((vec![b'\r'], 1)),
        Some('t') => Ok((vec![b'\t'], 1)),
        Some('0') => Ok((vec![0], 1)),
        Some('\\') => Ok((vec![b'\\'], 1)),
        Some('"') => Ok((vec![b'"'], 1)),
        Some('\'') => Ok((vec![b'\''], 1)),
        Some('x') => {
            let hex: String = chars.iter().skip(1).take(2).collect();
            if hex.len() != 2 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(bad("\\x (needs two hex digits)"));
            }
            Ok((vec![u8::from_str_radix(&hex, 16).unwrap()], 3))
        }
        Some('u') => {
            // \u{XXXX}
            if chars.get(1) != Some(&'{') {
                return Err(bad("\\u (use \\u{...})"));
            }
            let close = chars
                .iter()
                .position(|&c| c == '}')
                .ok_or_else(|| bad("\\u{...} (missing '}')"))?;
            let hex: String = chars[2..close].iter().collect();
            let cp = u32::from_str_radix(&hex, 16).map_err(|_| bad("\\u{...} (bad hex)"))?;
            let c = char::from_u32(cp).ok_or_else(|| bad("\\u{...} (bad code point)"))?;
            let mut buf = [0u8; 4];
            Ok((c.encode_utf8(&mut buf).as_bytes().to_vec(), close + 1))
        }
        Some(other) => Err(bad(&format!("\\{other}"))),
    }
}

// ---------------------------------------------------------------- valores

/// Entero: decimal/0x/0b/0o, signo opcional, `_` separadores.
fn parse_integer(s: &str) -> Option<i64> {
    let s = s.trim().replace('_', "");
    let (sign, rest) = match s.strip_prefix('-') {
        Some(r) => (-1i64, r),
        None => (1i64, s.strip_prefix('+').unwrap_or(&s)),
    };
    let (radix, digits) = if let Some(d) = rest.strip_prefix("0x").or(rest.strip_prefix("0X")) {
        (16, d)
    } else if let Some(d) = rest.strip_prefix("0b").or(rest.strip_prefix("0B")) {
        (2, d)
    } else if let Some(d) = rest.strip_prefix("0o").or(rest.strip_prefix("0O")) {
        (8, d)
    } else {
        (10, rest)
    };
    if digits.is_empty() {
        return None;
    }
    // Magnitud en u64 para aceptar -2^63 y valores hasta 2^32-1 sin desbordar.
    let mag = u64::from_str_radix(digits, radix).ok()?;
    if sign > 0 {
        i64::try_from(mag).ok()
    } else if mag == (i64::MAX as u64) + 1 {
        Some(i64::MIN)
    } else {
        i64::try_from(mag).ok().map(|v| -v)
    }
}

/// Literal de carácter `'A'` / `'\n'` / `'\x41'` como entero.
fn parse_char_literal(s: &str) -> Option<i64> {
    let inner = s.strip_prefix('\'')?.strip_suffix('\'')?;
    let chars: Vec<char> = inner.chars().collect();
    match chars.as_slice() {
        [c] if *c != '\\' => Some(*c as i64),
        ['\\', e] => match e {
            'n' => Some('\n' as i64),
            'r' => Some('\r' as i64),
            't' => Some('\t' as i64),
            '0' => Some(0),
            '\\' => Some('\\' as i64),
            '\'' => Some('\'' as i64),
            '"' => Some('"' as i64),
            _ => None,
        },
        ['\\', 'x', a, b] => {
            let hex: String = [*a, *b].iter().collect();
            i64::from_str_radix(&hex, 16).ok()
        }
        _ => None,
    }
}

/// Valor: entero, carácter, constante .equ, etiqueta o etiqueta±imm.
fn parse_value(
    token: &str,
    constants: &HashMap<String, i64>,
    line: usize,
) -> Result<Value, String> {
    let token = token.trim();
    if let Some(v) = parse_integer(token).or_else(|| parse_char_literal(token)) {
        return Ok(Value::Const(v));
    }
    // etiqueta[+imm|-imm]: el signo separador no puede ser el primero.
    let split = token
        .bytes()
        .enumerate()
        .skip(1)
        .find(|(_, b)| *b == b'+' || *b == b'-')
        .map(|(i, _)| i);
    let (name, offset) = match split {
        Some(i) => {
            let off = parse_integer(&token[i..])
                .ok_or_else(|| err(line, &format!("bad offset in value '{token}'")))?;
            (&token[..i], off)
        }
        None => (token, 0),
    };
    if !is_valid_ident(name) {
        return Err(err(line, &format!("bad value '{token}'")));
    }
    if let Some(&v) = constants.get(name) {
        return Ok(Value::Const(v + offset));
    }
    Ok(Value::Label(name.to_string(), offset))
}

fn parse_const(token: &str, constants: &HashMap<String, i64>, line: usize) -> Result<i64, String> {
    match parse_value(token, constants, line)? {
        Value::Const(v) => Ok(v),
        Value::Label(name, _) => Err(err(
            line,
            &format!("'{name}' is not a constant here (labels are not allowed)"),
        )),
    }
}

/// Resuelve un valor a entero; una etiqueta vale su dirección en bytes.
fn resolve(value: &Value, labels: &HashMap<String, usize>, line: usize) -> Result<i64, String> {
    match value {
        Value::Const(v) => Ok(*v),
        Value::Label(name, offset) => labels
            .get(name)
            .map(|&index| index as i64 * 4 + offset)
            .ok_or_else(|| err(line, &format!("undefined label '{name}'"))),
    }
}

fn parse_register(token: &str, line: usize) -> Result<u8, String> {
    let t = token.trim().to_ascii_lowercase();
    let bad = || err(line, &format!("bad register '{token}' (expected r0..r31)"));
    if let Some(num) = t.strip_prefix('r') {
        if let Ok(n) = num.parse::<u32>() {
            return if n <= 31 { Ok(n as u8) } else { Err(bad()) };
        }
    }
    let alias = match t.as_str() {
        "zero" => 0,
        "ra" => 31,
        "sp" => 2,
        "a0" | "a1" | "a2" | "a3" | "a4" | "a5" | "a6" | "a7" => 10 + (t.as_bytes()[1] - b'0'),
        "t0" | "t1" | "t2" => 5 + (t.as_bytes()[1] - b'0'),
        "t3" | "t4" | "t5" => 28 + (t.as_bytes()[1] - b'3'),
        "s0" => 8,
        "s1" => 9,
        "s2" | "s3" | "s4" | "s5" | "s6" | "s7" | "s8" | "s9" => 18 + (t.as_bytes()[1] - b'2'),
        "s10" => 26,
        "s11" => 27,
        _ => return Err(bad()),
    };
    Ok(alias)
}

// ---------------------------------------------------------------- layout

/// Resultado de una pasada de layout: etiquetas, tamaño por sentencia, total.
type Layout = (HashMap<String, usize>, Vec<usize>, usize);

/// Una pasada de layout usando `prev_labels` para dimensionar los `li`
/// con etiqueta.
fn layout(
    stmts: &[Stmt],
    prev_labels: &HashMap<String, usize>,
    constants: &HashMap<String, i64>,
) -> Result<Layout, String> {
    let mut labels = HashMap::new();
    let mut sizes = Vec::with_capacity(stmts.len());
    let mut index = 0usize;
    for stmt in stmts {
        for (name, _) in &stmt.labels {
            labels.insert(name.clone(), index);
        }
        let size = match &stmt.kind {
            Kind::Empty => 0,
            Kind::Bytes(b) => b.len().div_ceil(4),
            Kind::Words(w) => w.len(),
            Kind::Zero(n) => n.div_ceil(4),
            Kind::Align(align) => {
                let addr = index * 4;
                (align - addr % align) % align / 4
            }
            Kind::Instr { mnemonic, operands } => {
                instr_size(mnemonic, operands, prev_labels, constants, stmt.line)?
            }
        };
        sizes.push(size);
        index += size;
    }
    Ok((labels, sizes, index))
}

/// Tamaño en palabras de una instrucción (casi siempre 1).
fn instr_size(
    mnemonic: &str,
    operands: &[String],
    labels: &HashMap<String, usize>,
    constants: &HashMap<String, i64>,
    line: usize,
) -> Result<usize, String> {
    match mnemonic {
        "li" | "la" => {
            expect(operands, 2, mnemonic, line)?;
            let rd = parse_register(&operands[0], line)?;
            let value = parse_value(&operands[1], constants, line)?;
            // Etiqueta aún desconocida en esta pasada (o indefinida):
            // tamaño mínimo provisional; la pasada final lo resuelve o
            // la codificación reporta la etiqueta indefinida con su línea.
            let v = resolve(&value, labels, line).unwrap_or(0);
            Ok(expand_li(rd, v, line)?.len())
        }
        "slli" | "srli" => {
            expect(operands, 3, mnemonic, line)?;
            let rd = parse_register(&operands[0], line)?;
            let rs = parse_register(&operands[1], line)?;
            let k = shift_amount(&operands[2], constants, line)?;
            Ok(shift_size(mnemonic, rd, rs, k, line)?)
        }
        _ if is_known_mnemonic(mnemonic) => Ok(1),
        _ => Err(err(line, &format!("unknown instruction '{mnemonic}'"))),
    }
}

fn is_known_mnemonic(m: &str) -> bool {
    matches!(
        m,
        "nop"
            | "halt"
            | "add"
            | "sub"
            | "mul"
            | "divu"
            | "div"
            | "and"
            | "or"
            | "xor"
            | "sll"
            | "srl"
            | "slt"
            | "addi"
            | "load64"
            | "load8"
            | "store64"
            | "store8"
            | "jmp"
            | "j"
            | "jz"
            | "beqz"
            | "jnz"
            | "bnez"
            | "jal"
            | "call"
            | "jmpreg"
            | "jr"
            | "ret"
            | "ecall"
            | "mv"
            | "neg"
            | "li"
            | "la"
            | "slli"
            | "srli"
    )
}

fn expect(operands: &[String], n: usize, mnemonic: &str, line: usize) -> Result<(), String> {
    if operands.len() == n {
        Ok(())
    } else {
        Err(err(
            line,
            &format!("'{mnemonic}' takes {n} operand(s), got {}", operands.len()),
        ))
    }
}

fn shift_amount(token: &str, constants: &HashMap<String, i64>, line: usize) -> Result<i64, String> {
    let k = parse_const(token, constants, line)?;
    if !(0..=63).contains(&k) {
        return Err(err(line, &format!("shift amount {k} out of range 0..=63")));
    }
    Ok(k)
}

fn shift_size(mnemonic: &str, rd: u8, rs: u8, k: i64, line: usize) -> Result<usize, String> {
    if k == 0 {
        Ok(1) // mv rd, rs
    } else if rd != rs {
        Ok(2) // addi rd,r0,k ; sll/srl rd,rs,rd
    } else if mnemonic == "slli" {
        Ok(k as usize) // k veces add rd,rd,rd
    } else {
        Err(err(
            line,
            "srli in place (rd == rs) is not supported: use a different rd \
             (Srl needs the shift count in a register)",
        ))
    }
}

// ---------------------------------------------------------------- codificación

fn enc(op: Opcode, rd: u8, rs1: u8, rs2: u8, imm: i16, line: usize) -> Result<Word, String> {
    encode(op, rd, rs1, rs2, imm)
        .ok_or_else(|| err(line, "internal error: encoding rejected by isa::encode"))
}

/// Inmediato imm9 con signo (-256..=255); admite etiqueta/constante.
fn imm9(
    token: &str,
    labels: &HashMap<String, usize>,
    constants: &HashMap<String, i64>,
    line: usize,
) -> Result<i16, String> {
    let v = resolve(&parse_value(token, constants, line)?, labels, line)?;
    if (-256..=255).contains(&v) {
        Ok(v as i16)
    } else {
        Err(err(
            line,
            &format!("immediate {v} out of imm9 range -256..=255 (use li to load it)"),
        ))
    }
}

/// Operando de memoria `imm(rbase)` o `(rbase)`; devuelve (imm9, rbase).
fn mem_operand(
    token: &str,
    labels: &HashMap<String, usize>,
    constants: &HashMap<String, i64>,
    line: usize,
) -> Result<(i16, u8), String> {
    let bad = || {
        err(
            line,
            &format!("bad memory operand '{token}' (expected imm(rbase), e.g. 8(r10))"),
        )
    };
    let open = token.find('(').ok_or_else(bad)?;
    if !token.ends_with(')') {
        return Err(bad());
    }
    let offset_src = token[..open].trim();
    let base_src = token[open + 1..token.len() - 1].trim();
    let offset = if offset_src.is_empty() {
        0
    } else {
        imm9(offset_src, labels, constants, line)?
    };
    Ok((offset, parse_register(base_src, line)?))
}

/// Destino de salto: etiqueta (índice de palabra) o índice absoluto.
fn branch_target(
    token: &str,
    labels: &HashMap<String, usize>,
    constants: &HashMap<String, i64>,
    line: usize,
) -> Result<i64, String> {
    match parse_value(token, constants, line)? {
        Value::Const(index) => {
            if index < 0 {
                Err(err(
                    line,
                    &format!("branch target index {index} is negative"),
                ))
            } else {
                Ok(index)
            }
        }
        Value::Label(name, offset) => {
            if offset != 0 {
                return Err(err(
                    line,
                    &format!(
                        "branch target '{token}': offsets on labels are not allowed \
                     (branch to the label itself)"
                    ),
                ));
            }
            labels
                .get(&name)
                .map(|&i| i as i64)
                .ok_or_else(|| err(line, &format!("undefined label '{name}'")))
        }
    }
}

fn branch_imm(
    token: &str,
    pc: usize,
    labels: &HashMap<String, usize>,
    constants: &HashMap<String, i64>,
    line: usize,
) -> Result<i16, String> {
    let target = branch_target(token, labels, constants, line)?;
    let offset = target - (pc as i64 + 1);
    if (-256..=255).contains(&offset) {
        Ok(offset as i16)
    } else {
        Err(err(
            line,
            &format!(
                "branch to '{token}' is {offset} words away, out of imm9 range \
             -256..=255 (insert a trampoline: jmp to a nearby label)"
            ),
        ))
    }
}

/// Expansión de `li rd, v` sin pisar registros ajenos (ver doc del módulo).
fn expand_li(rd: u8, v: i64, line: usize) -> Result<Vec<Word>, String> {
    if v < i32::MIN as i64 || v > u32::MAX as i64 {
        return Err(err(
            line,
            &format!(
                "li immediate {v} out of imm32 range {}..={}",
                i32::MIN,
                u32::MAX
            ),
        ));
    }
    if (-256..=255).contains(&v) {
        return Ok(vec![enc(Opcode::Addi, rd, 0, 0, v as i16, line)?]);
    }
    if (-512..=510).contains(&v) {
        // Dos addi: el primero satura el rango imm9, el segundo el resto.
        let first = v.clamp(-256, 255);
        return Ok(vec![
            enc(Opcode::Addi, rd, 0, 0, first as i16, line)?,
            enc(Opcode::Addi, rd, rd, 0, (v - first) as i16, line)?,
        ]);
    }
    let bytes = (v as i32 as u32).to_be_bytes(); // [b3, b2, b1, b0]
                                                 // Primer byte a emitir: en un positivo, el primer byte no nulo (entra
                                                 // como 1..=255, extensión con ceros); en un negativo, el byte más bajo
                                                 // con bit de signo cuyos bytes superiores son todos 0xFF (entra como
                                                 // byte con signo, extensión con signo al desplazar).
    let start = if v >= 0 {
        bytes.iter().position(|&b| b != 0).unwrap()
    } else {
        (0..4)
            .rev()
            .find(|&i| bytes[i] & 0x80 != 0 && bytes[..i].iter().all(|&b| b == 0xFF))
            .unwrap()
    };
    let first = if v >= 0 {
        bytes[start] as i16
    } else {
        bytes[start] as i8 as i16
    };
    let mut words = vec![enc(Opcode::Addi, rd, 0, 0, first, line)?];
    for &byte in &bytes[start + 1..] {
        for _ in 0..8 {
            words.push(enc(Opcode::Add, rd, rd, rd, 0, line)?); // rd <<= 1
        }
        if byte != 0 {
            words.push(enc(Opcode::Addi, rd, rd, 0, byte as i16, line)?);
        }
    }
    Ok(words)
}

fn encode_stmt(
    stmt: &Stmt,
    index: usize,
    labels: &HashMap<String, usize>,
    constants: &HashMap<String, i64>,
) -> Result<Vec<Word>, String> {
    let line = stmt.line;
    match &stmt.kind {
        Kind::Empty => Ok(Vec::new()),
        Kind::Bytes(bytes) => Ok(pack_bytes(bytes)),
        Kind::Zero(n) => Ok(vec![0; n.div_ceil(4)]),
        Kind::Align(align) => {
            let addr = index * 4;
            Ok(vec![0; (align - addr % align) % align / 4]) // nop de relleno
        }
        Kind::Words(values) => {
            let mut out = Vec::with_capacity(values.len());
            for value in values {
                let v = resolve(value, labels, line)?;
                if v < i32::MIN as i64 || v > u32::MAX as i64 {
                    return Err(err(
                        line,
                        &format!(".word value {v} out of range {}..={}", i32::MIN, u32::MAX),
                    ));
                }
                out.push(v as i32 as u32);
            }
            Ok(out)
        }
        Kind::Instr { mnemonic, operands } => {
            encode_instr(mnemonic, operands, index, labels, constants, line)
        }
    }
}

/// Empaqueta bytes little-endian en palabras, rellenando con ceros.
fn pack_bytes(bytes: &[u8]) -> Vec<Word> {
    bytes
        .chunks(4)
        .map(|chunk| {
            let mut word = 0u32;
            for (i, &b) in chunk.iter().enumerate() {
                word |= (b as u32) << (8 * i);
            }
            word
        })
        .collect()
}

fn encode_instr(
    mnemonic: &str,
    operands: &[String],
    pc: usize,
    labels: &HashMap<String, usize>,
    constants: &HashMap<String, i64>,
    line: usize,
) -> Result<Vec<Word>, String> {
    let reg = |i: usize| parse_register(&operands[i], line);
    let one = |w: Word| Ok(vec![w]);
    match mnemonic {
        "nop" => {
            expect(operands, 0, mnemonic, line)?;
            one(enc(Opcode::Nop, 0, 0, 0, 0, line)?)
        }
        "halt" => {
            expect(operands, 0, mnemonic, line)?;
            one(enc(Opcode::Halt, 0, 0, 0, 0, line)?)
        }
        "ret" => {
            expect(operands, 0, mnemonic, line)?;
            one(enc(Opcode::JmpReg, 0, 31, 0, 0, line)?)
        }
        "add" | "sub" | "mul" | "divu" | "div" | "and" | "or" | "xor" | "sll" | "srl" | "slt" => {
            expect(operands, 3, mnemonic, line)?;
            let op = match mnemonic {
                "add" => Opcode::Add,
                "sub" => Opcode::Sub,
                "mul" => Opcode::Mul,
                "divu" | "div" => Opcode::DivU,
                "and" => Opcode::And,
                "or" => Opcode::Or,
                "xor" => Opcode::Xor,
                "sll" => Opcode::Sll,
                "srl" => Opcode::Srl,
                _ => Opcode::Slt,
            };
            one(enc(op, reg(0)?, reg(1)?, reg(2)?, 0, line)?)
        }
        "addi" => {
            expect(operands, 3, mnemonic, line)?;
            one(enc(
                Opcode::Addi,
                reg(0)?,
                reg(1)?,
                0,
                imm9(&operands[2], labels, constants, line)?,
                line,
            )?)
        }
        "mv" => {
            expect(operands, 2, mnemonic, line)?;
            one(enc(Opcode::Addi, reg(0)?, reg(1)?, 0, 0, line)?)
        }
        "neg" => {
            expect(operands, 2, mnemonic, line)?;
            one(enc(Opcode::Sub, reg(0)?, 0, reg(1)?, 0, line)?)
        }
        "load64" | "load8" => {
            expect(operands, 2, mnemonic, line)?;
            let op = if mnemonic == "load64" {
                Opcode::Load64
            } else {
                Opcode::Load8
            };
            let (offset, base) = mem_operand(&operands[1], labels, constants, line)?;
            one(enc(op, reg(0)?, base, 0, offset, line)?)
        }
        "store64" | "store8" => {
            expect(operands, 2, mnemonic, line)?;
            let op = if mnemonic == "store64" {
                Opcode::Store64
            } else {
                Opcode::Store8
            };
            let (offset, base) = mem_operand(&operands[1], labels, constants, line)?;
            // SPEC: en Store el campo rd lleva el registro con el valor.
            one(enc(op, reg(0)?, base, 0, offset, line)?)
        }
        "jmp" | "j" => {
            expect(operands, 1, mnemonic, line)?;
            one(enc(
                Opcode::Jmp,
                0,
                0,
                0,
                branch_imm(&operands[0], pc, labels, constants, line)?,
                line,
            )?)
        }
        "jz" | "beqz" | "jnz" | "bnez" => {
            expect(operands, 2, mnemonic, line)?;
            let op = if mnemonic == "jz" || mnemonic == "beqz" {
                Opcode::Jz
            } else {
                Opcode::Jnz
            };
            one(enc(
                op,
                0,
                reg(0)?,
                0,
                branch_imm(&operands[1], pc, labels, constants, line)?,
                line,
            )?)
        }
        "jal" => {
            expect(operands, 2, mnemonic, line)?;
            one(enc(
                Opcode::Jal,
                reg(0)?,
                0,
                0,
                branch_imm(&operands[1], pc, labels, constants, line)?,
                line,
            )?)
        }
        "call" => {
            expect(operands, 1, mnemonic, line)?;
            one(enc(
                Opcode::Jal,
                31,
                0,
                0,
                branch_imm(&operands[0], pc, labels, constants, line)?,
                line,
            )?)
        }
        "jmpreg" | "jr" => {
            expect(operands, 1, mnemonic, line)?;
            one(enc(Opcode::JmpReg, 0, reg(0)?, 0, 0, line)?)
        }
        "ecall" => {
            expect(operands, 1, mnemonic, line)?;
            one(enc(
                Opcode::Ecall,
                0,
                0,
                0,
                imm9(&operands[0], labels, constants, line)?,
                line,
            )?)
        }
        "li" | "la" => {
            expect(operands, 2, mnemonic, line)?;
            let value = parse_value(&operands[1], constants, line)?;
            if mnemonic == "la" && matches!(value, Value::Const(_)) {
                return Err(err(line, "la needs a label (use li for a constant)"));
            }
            let v = resolve(&value, labels, line)?;
            expand_li(reg(0)?, v, line)
        }
        "slli" | "srli" => {
            expect(operands, 3, mnemonic, line)?;
            let (rd, rs) = (reg(0)?, reg(1)?);
            let k = shift_amount(&operands[2], constants, line)?;
            shift_size(mnemonic, rd, rs, k, line)?; // valida el caso srli in-place
            if k == 0 {
                one(enc(Opcode::Addi, rd, rs, 0, 0, line)?)
            } else if rd != rs {
                let op = if mnemonic == "slli" {
                    Opcode::Sll
                } else {
                    Opcode::Srl
                };
                Ok(vec![
                    enc(Opcode::Addi, rd, 0, 0, k as i16, line)?,
                    enc(op, rd, rs, rd, 0, line)?,
                ])
            } else {
                // slli rd, rd, k: k duplicaciones.
                (0..k)
                    .map(|_| enc(Opcode::Add, rd, rd, rd, 0, line))
                    .collect()
            }
        }
        _ => Err(err(line, &format!("unknown instruction '{mnemonic}'"))),
    }
}

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    /// Decodificación por bits, sin depender de derives de isa.rs.
    fn fields(w: Word) -> (u8, u8, u8, u8, i32) {
        let imm = (w & 0x1FF) as i32;
        (
            (w >> 24) as u8,
            (w >> 19) as u8 & 31,
            (w >> 14) as u8 & 31,
            (w >> 9) as u8 & 31,
            if imm & 0x100 != 0 { imm - 512 } else { imm },
        )
    }
    fn word(op: u32, rd: u32, rs1: u32, rs2: u32, imm: i32) -> Word {
        (op << 24) | (rd << 19) | (rs1 << 14) | (rs2 << 9) | (imm as u32 & 0x1FF)
    }

    /// Mini-intérprete de test: ALU básica, saltos, ecall registrado.
    fn run(words: &[Word]) -> ([u64; 32], Vec<(i32, u64, u64)>) {
        let mut regs = [0u64; 32];
        let mut ecalls = Vec::new();
        let mut pc = 0usize;
        for _ in 0..100_000 {
            let (op, rd, rs1, rs2, imm) = fields(words[pc]);
            let mut next = pc + 1;
            let write = |regs: &mut [u64; 32], v: u64| {
                if rd != 0 {
                    regs[rd as usize] = v;
                }
            };
            match op {
                0x00 => {}
                0x01 => {
                    let v = regs[rs1 as usize].wrapping_add(regs[rs2 as usize]);
                    write(&mut regs, v);
                }
                0x02 => {
                    let v = regs[rs1 as usize].wrapping_sub(regs[rs2 as usize]);
                    write(&mut regs, v);
                }
                0x05 => {
                    let v = regs[rs1 as usize].wrapping_add(imm as i64 as u64);
                    write(&mut regs, v);
                }
                0x09 => {
                    let v = regs[rs1 as usize] << (regs[rs2 as usize] & 63);
                    write(&mut regs, v);
                }
                0x0A => {
                    let v = regs[rs1 as usize] >> (regs[rs2 as usize] & 63);
                    write(&mut regs, v);
                }
                0x20 => next = (pc as i64 + 1 + imm as i64) as usize,
                0x21 => {
                    if regs[rs1 as usize] == 0 {
                        next = (pc as i64 + 1 + imm as i64) as usize;
                    }
                }
                0x22 => {
                    if regs[rs1 as usize] != 0 {
                        next = (pc as i64 + 1 + imm as i64) as usize;
                    }
                }
                0x23 => {
                    write(&mut regs, (pc + 1) as u64);
                    next = (pc as i64 + 1 + imm as i64) as usize;
                }
                0x24 => next = regs[rs1 as usize] as usize,
                0x30 => ecalls.push((imm, regs[11], regs[12])),
                0xFF => return (regs, ecalls),
                _ => panic!("mini-interp: opcode {op:#x} at pc {pc}"),
            }
            regs[0] = 0;
            pc = next;
        }
        panic!("mini-interp: step limit");
    }

    #[test]
    fn basic_encodings() {
        let w = assemble("add r1, r2, r3\naddi r4, r5, -7\nnop\nhalt\necall 1\n").unwrap();
        assert_eq!(
            w,
            vec![
                word(0x01, 1, 2, 3, 0),
                word(0x05, 4, 5, 0, -7),
                word(0x00, 0, 0, 0, 0),
                word(0xFF, 0, 0, 0, 0),
                word(0x30, 0, 0, 0, 1),
            ]
        );
        // Todos los mnemónicos de 3 registros y alias/caso.
        let w = assemble(
            "SUB r1,r2,r3\nmul r1,r2,r3\ndivu r1,r2,r3\nand r1,r2,r3\n\
                          or r1,r2,r3\nxor r1,r2,r3\nsll r1,r2,r3\nsrl r1,r2,r3\nslt r1,r2,r3\n",
        )
        .unwrap();
        let ops: Vec<u8> = w.iter().map(|&x| fields(x).0).collect();
        assert_eq!(
            ops,
            vec![0x02, 0x03, 0x04, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B]
        );
        let w = assemble("add a0, ra, zero\n").unwrap();
        assert_eq!(fields(w[0]), (0x01, 10, 31, 0, 0));
    }

    #[test]
    fn load_store_fields() {
        // SPEC: store64 rsrc, imm(rbase) -> rd=rsrc, rs1=rbase.
        let w = assemble(
            "load64 r10, 8(r11)\nstore64 r12, -8(r11)\n\
                          load8 r10, (r11)\nstore8 r12, 3(r11)\n",
        )
        .unwrap();
        assert_eq!(
            w,
            vec![
                word(0x10, 10, 11, 0, 8),
                word(0x11, 12, 11, 0, -8),
                word(0x12, 10, 11, 0, 0),
                word(0x13, 12, 11, 0, 3),
            ]
        );
    }

    #[test]
    fn sum_program() {
        let src = "\
            li r10, 0          # acumulador
            li r11, 5          ; contador
        loop:
            add r10, r10, r11
            addi r11, r11, -1
            jnz r11, loop
            halt
        ";
        let (regs, _) = run(&assemble(src).unwrap());
        assert_eq!(regs[10], 15); // 5+4+3+2+1
        assert_eq!(regs[11], 0);
    }

    #[test]
    fn string_program_puts() {
        let src = "\
            j start
        msg: .asciz \"Hola\\n\"
        start:
            li r11, msg
            li r12, 5
            ecall 5
            halt
        ";
        let w = assemble(src).unwrap();
        assert_eq!(w.len(), 7);
        assert_eq!(fields(w[0]), (0x20, 0, 0, 0, 2)); // j -> índice 3
        assert_eq!(w[1], 0x616C_6F48); // 'H','o','l','a' LE
        assert_eq!(w[2], 0x0000_000A); // '\n', NUL, relleno
                                       // msg está en el índice 1 => dirección byte 4.
        assert_eq!(w[3], word(0x05, 11, 0, 0, 4));
        let (_, ecalls) = run(&w);
        assert_eq!(ecalls, vec![(5, 4, 5)]); // puts(ptr=4, len=5)
    }

    #[test]
    fn li_values_and_sign() {
        let cases: &[(&str, u64)] = &[
            ("0", 0),
            ("1", 1),
            ("255", 255),
            ("256", 256),
            ("510", 510),
            ("511", 511),
            ("4096", 4096),
            ("65535", 65535),
            ("65536", 65536),
            ("0x12345678", 0x1234_5678),
            ("0x7FFFFFFF", 0x7FFF_FFFF),
            ("0x80000000", 0x8000_0000), // positivo: extensión con ceros
            ("0xFFFFFFFF", 0xFFFF_FFFF),
            ("0xDEADBEEF", 0xDEAD_BEEF),
            ("-1", u64::MAX), // negativo: extensión con signo
            ("-255", -255i64 as u64),
            ("-256", -256i64 as u64),
            ("-257", -257i64 as u64),
            ("-512", -512i64 as u64),
            ("-513", -513i64 as u64),
            ("-1000", -1000i64 as u64),
            ("-32768", -32768i64 as u64),
            ("-16777216", -16777216i64 as u64),
            ("-2147483648", i32::MIN as i64 as u64),
            ("-559038737", 0xFFFF_FFFF_DEAD_BEEF), // 0xDEADBEEF como i32
            ("'A'", 65),
            ("'\\n'", 10),
        ];
        for (src_imm, expected) in cases {
            let w = assemble(&format!("li r7, {src_imm}\nhalt\n")).unwrap();
            // li no pisa ningún registro ajeno: todo destino es r7.
            for &instr in &w[..w.len() - 1] {
                assert_eq!(fields(instr).1, 7, "li {src_imm} clobbers a register");
            }
            let (regs, _) = run(&w);
            assert_eq!(regs[7], *expected, "li r7, {src_imm}");
        }
        assert_eq!(assemble("li r7, 42\nhalt").unwrap().len(), 2);
        assert!(assemble("li r7, 4294967296")
            .unwrap_err()
            .contains("line 1"));
        assert!(assemble("li r7, -2147483649")
            .unwrap_err()
            .contains("line 1"));
    }

    #[test]
    fn li_label_far_converges() {
        // La dirección de msg (~944) obliga a un li de 10 palabras, lo que
        // desplaza msg: el layout iterativo debe llegar a un punto fijo.
        let src = "li r10, msg\nj end\n.zero 900\nmsg: .asciz \"x\"\nend: halt\n";
        let w = assemble(src).unwrap();
        let (regs, _) = run(&w);
        let msg_index = w.len() - 2;
        assert_eq!(regs[10], (msg_index * 4) as u64);
        assert_eq!(w[msg_index], b'x' as u32);
    }

    #[test]
    fn pseudo_instructions() {
        let w = assemble("mv r10, r11\nneg r10, r11\nret\ncall f\nf: halt\n").unwrap();
        assert_eq!(w[0], word(0x05, 10, 11, 0, 0));
        assert_eq!(w[1], word(0x02, 10, 0, 11, 0));
        assert_eq!(w[2], word(0x24, 0, 31, 0, 0));
        assert_eq!(w[3], word(0x23, 31, 0, 0, 0)); // call a la siguiente
                                                   // call/ret de verdad:
        let (regs, _) = run(&assemble("call f\nhalt\nf: li r10, 42\nret\n").unwrap());
        assert_eq!(regs[10], 42);
        // slli/srli vía addi + sll/srl, y slli in-place por duplicación.
        let (regs, _) = run(&assemble(
            "li r10, 3\nslli r11, r10, 4\nsrli r12, r11, 2\nslli r10, r10, 3\nhalt\n",
        )
        .unwrap());
        assert_eq!((regs[10], regs[11], regs[12]), (24, 48, 12));
        assert!(assemble("srli r10, r10, 1").unwrap_err().contains("line 1"));
        assert!(assemble("slli r10, r11, 64")
            .unwrap_err()
            .contains("line 1"));
    }

    #[test]
    fn branches_and_labels() {
        // Etiqueta en la misma línea, varias etiquetas, salto hacia atrás.
        let src = "a: b: nop\njz r10, a\njal r31, b\njmpreg r31\n";
        let w = assemble(src).unwrap();
        assert_eq!(fields(w[1]), (0x21, 0, 10, 0, -2));
        assert_eq!(fields(w[2]), (0x23, 31, 0, 0, -3));
        assert_eq!(fields(w[3]), (0x24, 0, 31, 0, 0));
        // Destino numérico = índice absoluto.
        assert_eq!(fields(assemble("nop\njmp 0\n").unwrap()[1]).4, -2);
        // Fuera de rango imm9.
        let far = format!("jmp far\n{}far: halt\n", "nop\n".repeat(300));
        let e = assemble(&far).unwrap_err();
        assert!(e.contains("line 1") && e.contains("imm9"), "{e}");
    }

    #[test]
    fn data_directives() {
        let w = assemble(".ascii \"a#b;c\\n\\x41\"\n").unwrap(); // 7 bytes
        assert_eq!(w.len(), 2);
        let bytes: Vec<u8> = w.iter().flat_map(|x| x.to_le_bytes()).collect();
        assert_eq!(&bytes[..7], b"a#b;c\nA");
        assert_eq!(assemble(".asciz \"\"\n").unwrap(), vec![0]);
        assert_eq!(assemble(".ascii \"\"\n").unwrap(), Vec::<Word>::new());
        assert_eq!(assemble(".byte 1, 2, -1\n").unwrap(), vec![0x00FF_0201]);
        assert_eq!(
            assemble(".word 0xDEADBEEF, -1\n").unwrap(),
            vec![0xDEAD_BEEF, 0xFFFF_FFFF]
        );
        assert_eq!(assemble(".zero 5\n").unwrap(), vec![0, 0]);
        // .word con etiqueta = dirección en bytes; .equ y asignación.
        let w = assemble(
            ".equ N, 40\nM = 2\nli r10, N\naddi r10, r10, M\n\
                          .word msg\nmsg: halt\n",
        )
        .unwrap();
        let (regs, _) = run(&w[..3]
            .iter()
            .chain(&[word(0xFF, 0, 0, 0, 0)])
            .copied()
            .collect::<Vec<_>>());
        assert_eq!(regs[10], 42);
        assert_eq!(w[2], 12); // msg en índice 3 => byte 12
    }

    #[test]
    fn align_directive() {
        // .align n alinea la dirección en BYTES a múltiplo de n.
        // li(índice 0) nop(1) nop(2): .align 8 en el índice 3 (byte 12)
        // rellena una palabra y target queda en el índice 4 (byte 16).
        let w = assemble("li r10, target\nnop\nnop\n.align 8\ntarget: halt\n").unwrap();
        assert_eq!(w.len(), 5);
        assert_eq!(w[3], 0); // nop de relleno
        assert_eq!(w[0], word(0x05, 10, 0, 0, 16));
        let w = assemble("nop\n.align 4\nhalt\n").unwrap();
        assert_eq!(w.len(), 2); // ya alineado a 4: sin relleno
        let w = assemble("nop\n.p2align 3\nhalt\n").unwrap();
        assert_eq!(w.len(), 3); // 2^3 = 8 bytes: un nop de relleno
        assert!(assemble(".align 3").unwrap_err().contains("power of two"));
    }

    #[test]
    fn errors_have_line_numbers() {
        let cases: &[(&str, &str)] = &[
            ("nop\nbogus r1\n", "line 2"),         // mnemónico
            ("nop\nadd r32, r1, r2\n", "line 2"),  // registro
            ("addi r1, r2, 256\n", "line 1"),      // imm9
            ("jmp nowhere\n", "line 1"),           // etiqueta indefinida
            ("x: nop\nx: halt\n", "line 2"),       // duplicada
            (".asciz \"unterminated\n", "line 1"), // cadena
            (".asciz \"bad \\q\"\n", "line 1"),    // escape
            ("store64 r1, r2\n", "line 1"),        // falta imm(rbase)
            ("add r1, r2\n", "line 1"),            // operandos
            (".bogus 1\n", "line 1"),              // directiva
            ("la r10, 123\n", "line 1"),           // la sin etiqueta
            ("li r10, missing\n", "line 1"),       // li etiqueta indefinida
        ];
        for (src, needle) in cases {
            let e = assemble(src).unwrap_err();
            assert!(e.contains(needle), "{src:?} -> {e:?}, expected {needle:?}");
        }
        assert_eq!(assemble("").unwrap(), Vec::<Word>::new());
        assert_eq!(
            assemble("# solo comentarios\n; otro\n").unwrap(),
            Vec::<Word>::new()
        );
    }
}
