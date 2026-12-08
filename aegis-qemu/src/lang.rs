//! AegisLang: lenguaje propio mínimo compilado a bytecode AEGIS-V.
//! Gramática en docs/language.md. Variables en r16..r27, r28=1, r30=8.

use crate::isa::{encode, Opcode, Word};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Ident(String),
    Int(i64),
    Sym(&'static str),
    Eof,
}

fn lex(src: &str) -> Result<Vec<Tok>, String> {
    let b = src.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    while i < b.len() {
        let c = b[i] as char;
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if src[i..].starts_with("//") {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if c.is_ascii_alphabetic() || c == '_' {
            let s = i;
            while i < b.len() && ((b[i] as char).is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            out.push(Tok::Ident(src[s..i].to_string()));
            continue;
        }
        if c.is_ascii_digit() {
            let s = i;
            while i < b.len() && (b[i] as char).is_ascii_digit() {
                i += 1;
            }
            out.push(Tok::Int(
                src[s..i]
                    .parse()
                    .map_err(|_| "entero inválido".to_string())?,
            ));
            continue;
        }
        let two = &src[i..(i + 2).min(src.len())];
        if ["==", "!="].contains(&two) {
            out.push(Tok::Sym(if two == "==" { "==" } else { "!=" }));
            i += 2;
            continue;
        }
        let sym = match c {
            '=' => "=",
            ';' => ";",
            '{' => "{",
            '}' => "}",
            '(' => "(",
            ')' => ")",
            '+' => "+",
            '-' => "-",
            '*' => "*",
            '/' => "/",
            '<' => "<",
            _ => return Err(format!("carácter inesperado '{c}'")),
        };
        out.push(Tok::Sym(sym));
        i += 1;
    }
    out.push(Tok::Eof);
    Ok(out)
}

#[derive(Debug)]
enum Expr {
    Int(i64),
    Var(String),
    Neg(Box<Expr>),
    Bin(&'static str, Box<Expr>, Box<Expr>),
}
#[derive(Debug)]
enum Stmt {
    Let(String, Expr),
    Assign(String, Expr),
    While(Expr, Vec<Stmt>),
    If(Expr, Vec<Stmt>, Vec<Stmt>),
    Print(Expr),
    Putc(Expr),
    Return(Expr),
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
}
impl Parser {
    fn peek(&self) -> &Tok {
        &self.toks[self.pos]
    }
    fn next(&mut self) -> Tok {
        let t = self.toks[self.pos].clone();
        self.pos += 1;
        t
    }
    fn expect_sym(&mut self, s: &str) -> Result<(), String> {
        if self.next()
            == Tok::Sym(match s {
                "=" => "=",
                ";" => ";",
                "{" => "{",
                "}" => "}",
                "(" => "(",
                ")" => ")",
                _ => unreachable!(),
            })
        {
            Ok(())
        } else {
            Err(format!("se esperaba '{s}'"))
        }
    }
    fn ident(&mut self) -> Result<String, String> {
        match self.next() {
            Tok::Ident(n) => Ok(n),
            t => Err(format!("se esperaba identificador, llegó {t:?}")),
        }
    }
    fn block(&mut self) -> Result<Vec<Stmt>, String> {
        self.expect_sym("{")?;
        let mut v = Vec::new();
        while *self.peek() != Tok::Sym("}") {
            if *self.peek() == Tok::Eof {
                return Err("bloque sin cerrar".into());
            }
            v.push(self.stmt()?);
        }
        self.next();
        Ok(v)
    }
    fn stmt(&mut self) -> Result<Stmt, String> {
        match self.peek().clone() {
            Tok::Ident(k) if k == "let" => {
                self.next();
                let n = self.ident()?;
                self.expect_sym("=")?;
                let e = self.expr()?;
                self.expect_sym(";")?;
                Ok(Stmt::Let(n, e))
            }
            Tok::Ident(k) if k == "while" => {
                self.next();
                let e = self.expr()?;
                Ok(Stmt::While(e, self.block()?))
            }
            Tok::Ident(k) if k == "if" => {
                self.next();
                let e = self.expr()?;
                let t = self.block()?;
                let f = if matches!(self.peek(), Tok::Ident(k) if k == "else") {
                    self.next();
                    self.block()?
                } else {
                    Vec::new()
                };
                Ok(Stmt::If(e, t, f))
            }
            Tok::Ident(k) if k == "print" || k == "putc" || k == "return" => {
                self.next();
                let e = if k == "return" {
                    self.expr()?
                } else {
                    self.expect_sym("(")?;
                    let e = self.expr()?;
                    self.expect_sym(")")?;
                    e
                };
                self.expect_sym(";")?;
                Ok(match k.as_str() {
                    "print" => Stmt::Print(e),
                    "putc" => Stmt::Putc(e),
                    _ => Stmt::Return(e),
                })
            }
            Tok::Ident(_) => {
                let n = self.ident()?;
                self.expect_sym("=")?;
                let e = self.expr()?;
                self.expect_sym(";")?;
                Ok(Stmt::Assign(n, e))
            }
            t => Err(format!("sentencia inesperada {t:?}")),
        }
    }
    fn expr(&mut self) -> Result<Expr, String> {
        let l = self.additive()?;
        let op = match self.peek() {
            Tok::Sym("<") => "<",
            Tok::Sym("==") => "==",
            Tok::Sym("!=") => "!=",
            _ => return Ok(l),
        };
        self.next();
        let r = self.additive()?;
        Ok(Expr::Bin(op, Box::new(l), Box::new(r)))
    }
    fn additive(&mut self) -> Result<Expr, String> {
        let mut l = self.mult()?;
        loop {
            let op = match self.peek() {
                Tok::Sym("+") => "+",
                Tok::Sym("-") => "-",
                _ => break,
            };
            self.next();
            let r = self.mult()?;
            l = Expr::Bin(op, Box::new(l), Box::new(r));
        }
        Ok(l)
    }
    fn mult(&mut self) -> Result<Expr, String> {
        let mut l = self.unary()?;
        loop {
            let op = match self.peek() {
                Tok::Sym("*") => "*",
                Tok::Sym("/") => "/",
                _ => break,
            };
            self.next();
            let r = self.unary()?;
            l = Expr::Bin(op, Box::new(l), Box::new(r));
        }
        Ok(l)
    }
    fn unary(&mut self) -> Result<Expr, String> {
        if *self.peek() == Tok::Sym("-") {
            self.next();
            Ok(Expr::Neg(Box::new(self.unary()?)))
        } else {
            self.primary()
        }
    }
    fn primary(&mut self) -> Result<Expr, String> {
        match self.next() {
            Tok::Int(n) => Ok(Expr::Int(n)),
            Tok::Ident(n) => Ok(Expr::Var(n)),
            Tok::Sym("(") => {
                let e = self.expr()?;
                self.expect_sym(")")?;
                Ok(e)
            }
            t => Err(format!("expresión inesperada {t:?}")),
        }
    }
}

struct Gen {
    code: Vec<Word>,
    vars: HashMap<String, u8>,
}
impl Gen {
    fn emit(&mut self, op: Opcode, rd: u8, rs1: u8, rs2: u8, imm: i16) {
        self.code
            .push(encode(op, rd, rs1, rs2, imm).expect("encode"));
    }
    fn patch(&mut self, at: usize, target: usize) -> Result<(), String> {
        let imm = target as i64 - (at as i64 + 1);
        if !(-256..=255).contains(&imm) {
            return Err("salto fuera de rango imm9 (programa demasiado grande)".into());
        }
        let w = self.code[at];
        self.code[at] = (w & !0x1ff) | ((imm as u16) & 0x1ff) as u32;
        Ok(())
    }
    fn li(&mut self, rd: u8, v: i64) {
        if (-256..=255).contains(&v) {
            self.emit(Opcode::Addi, rd, 0, 0, v as i16);
            return;
        }
        let neg = v < 0;
        let mag = v.unsigned_abs();
        let bytes: Vec<u8> = mag.to_le_bytes().into_iter().collect();
        let hi = bytes.iter().rposition(|&b| b != 0).unwrap_or(0);
        self.emit(Opcode::Addi, rd, 0, 0, bytes[hi] as i16);
        for i in (0..hi).rev() {
            self.emit(Opcode::Sll, rd, rd, 30, 0); // r30=8
            if bytes[i] != 0 {
                // addi con byte 128..255 cabe en imm9 positivo
                self.emit(Opcode::Addi, rd, rd, 0, bytes[i] as i16);
            }
        }
        if neg {
            self.emit(Opcode::Sub, rd, 0, rd, 0);
        }
    }
    fn expr(&mut self, e: &Expr, dst: u8, tmp: u8) -> Result<(), String> {
        match e {
            Expr::Int(n) => self.li(dst, *n),
            Expr::Var(n) => {
                let r = *self
                    .vars
                    .get(n)
                    .ok_or(format!("variable no declarada {n}"))?;
                if r != dst {
                    self.emit(Opcode::Addi, dst, r, 0, 0);
                }
            }
            Expr::Neg(x) => {
                self.expr(x, dst, tmp)?;
                self.emit(Opcode::Sub, dst, 0, dst, 0);
            }
            Expr::Bin(op, l, r) => {
                self.expr(l, dst, tmp)?;
                self.expr(r, tmp, tmp + 1)?;
                match *op {
                    "+" => self.emit(Opcode::Add, dst, dst, tmp, 0),
                    "-" => self.emit(Opcode::Sub, dst, dst, tmp, 0),
                    "*" => self.emit(Opcode::Mul, dst, dst, tmp, 0),
                    "/" => self.emit(Opcode::DivU, dst, dst, tmp, 0),
                    "<" => self.emit(Opcode::Slt, dst, dst, tmp, 0),
                    "!=" => {
                        self.emit(Opcode::Sub, dst, dst, tmp, 0);
                        self.emit(Opcode::Slt, dst, 0, dst, 0);
                    }
                    "==" => {
                        self.emit(Opcode::Sub, dst, dst, tmp, 0);
                        self.emit(Opcode::Slt, dst, 0, dst, 0);
                        self.emit(Opcode::Xor, dst, dst, 28, 0); // r28=1
                    }
                    _ => unreachable!(),
                }
            }
        }
        Ok(())
    }
    fn stmt(&mut self, s: &Stmt) -> Result<(), String> {
        match s {
            Stmt::Let(n, e) => {
                if self.vars.contains_key(n) {
                    return Err(format!("redeclaración de {n}"));
                }
                if self.vars.len() >= 12 {
                    return Err("demasiadas variables (máx 12)".into());
                }
                let r = 16 + self.vars.len() as u8;
                self.vars.insert(n.clone(), r);
                self.expr(e, r, 8)
            }
            Stmt::Assign(n, e) => {
                let r = *self
                    .vars
                    .get(n)
                    .ok_or(format!("variable no declarada {n}"))?;
                self.expr(e, r, 8)
            }
            Stmt::While(e, body) => {
                let start = self.code.len();
                self.expr(e, 8, 9)?;
                let jz = self.code.len();
                self.emit(Opcode::Jz, 0, 8, 0, 0);
                for st in body {
                    self.stmt(st)?;
                }
                let jmp = self.code.len();
                self.emit(Opcode::Jmp, 0, 0, 0, 0);
                self.patch(jmp, start)?;
                let end = self.code.len();
                self.patch(jz, end)
            }
            Stmt::If(e, t, f) => {
                self.expr(e, 8, 9)?;
                let jz = self.code.len();
                self.emit(Opcode::Jz, 0, 8, 0, 0);
                for st in t {
                    self.stmt(st)?;
                }
                if f.is_empty() {
                    let end = self.code.len();
                    self.patch(jz, end)
                } else {
                    let jmp = self.code.len();
                    self.emit(Opcode::Jmp, 0, 0, 0, 0);
                    let else_at = self.code.len();
                    self.patch(jz, else_at)?;
                    for st in f {
                        self.stmt(st)?;
                    }
                    let end = self.code.len();
                    self.patch(jmp, end)
                }
            }
            Stmt::Putc(e) => {
                self.expr(e, 11, 8)?;
                self.emit(Opcode::Ecall, 0, 0, 0, 1);
                Ok(())
            }
            Stmt::Return(e) => {
                self.expr(e, 11, 8)?;
                self.emit(Opcode::Ecall, 0, 0, 0, 3);
                self.emit(Opcode::Halt, 0, 0, 0, 0);
                Ok(())
            }
            Stmt::Print(e) => {
                self.expr(e, 10, 8)?;
                self.print_r10();
                Ok(())
            }
        }
    }
    /// Imprime r10 como decimal con signo + '\n'. Usa r10-r15, buffer 0x4000.
    fn print_r10(&mut self) {
        // si r10 >= 0 (slt r11, r10, r0 = 0 siempre unsigned... usar signo:
        // negativo si bit63: srl r11, r10, 63 vía r30=8 no; cargar 63 en r15)
        self.emit(Opcode::Addi, 15, 0, 0, 63);
        self.emit(Opcode::Srl, 11, 10, 15, 0);
        let jz = self.code.len();
        self.emit(Opcode::Jz, 0, 11, 0, 0);
        self.emit(Opcode::Addi, 11, 0, 0, 45); // '-'
        self.emit(Opcode::Ecall, 0, 0, 0, 1);
        self.emit(Opcode::Sub, 10, 0, 10, 0);
        let pos = self.code.len();
        let _ = self.patch(jz, pos);
        // r12 = 0x4000 (fin de buffer), r13 = 10, r14 = puntero
        self.li(12, 0x4000);
        self.emit(Opcode::Addi, 13, 0, 0, 10);
        self.emit(Opcode::Addi, 14, 12, 0, 0);
        // do { *--r14 = '0' + r10%10; r10/=10 } while r10
        let loop_at = self.code.len();
        self.emit(Opcode::DivU, 15, 10, 13, 0);
        self.emit(Opcode::Mul, 11, 15, 13, 0);
        self.emit(Opcode::Sub, 11, 10, 11, 0);
        self.emit(Opcode::Addi, 11, 11, 0, 48);
        self.emit(Opcode::Addi, 14, 14, 0, -1);
        self.emit(Opcode::Store8, 11, 14, 0, 0);
        self.emit(Opcode::Addi, 10, 15, 0, 0);
        let jnz = self.code.len();
        self.emit(Opcode::Jnz, 0, 10, 0, 0);
        let _ = self.patch(jnz, loop_at);
        // puts(r14, r12-r14); putc('\n')
        self.emit(Opcode::Sub, 12, 12, 14, 0);
        self.emit(Opcode::Addi, 11, 14, 0, 0);
        self.emit(Opcode::Ecall, 0, 0, 0, 5);
        self.emit(Opcode::Addi, 11, 0, 0, 10);
        self.emit(Opcode::Ecall, 0, 0, 0, 1);
    }
}

/// Compila AegisLang a bytecode AEGIS-V verificado, terminado en halt.
pub fn compile(src: &str) -> Result<Vec<Word>, String> {
    let mut p = Parser {
        toks: lex(src)?,
        pos: 0,
    };
    let mut stmts = Vec::new();
    while *p.peek() != Tok::Eof {
        stmts.push(p.stmt()?);
    }
    let mut g = Gen {
        code: Vec::new(),
        vars: HashMap::new(),
    };
    g.emit(Opcode::Addi, 28, 0, 0, 1);
    g.emit(Opcode::Addi, 30, 0, 0, 8);
    for s in &stmts {
        g.stmt(s)?;
    }
    g.emit(Opcode::Addi, 11, 0, 0, 0);
    g.emit(Opcode::Ecall, 0, 0, 0, 3);
    g.emit(Opcode::Halt, 0, 0, 0, 0);
    crate::verifier::verify_only(&g.code).map_err(|e| format!("bytecode inválido: {e:?}"))?;
    Ok(g.code)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compiles_and_verifies() {
        let code = compile(
            "let x = 0; let i = 1; while i < 11 { x = x + i; i = i + 1; } print(x); return x;",
        )
        .unwrap();
        assert!(!code.is_empty());
    }
    #[test]
    fn rejects_unknown_var() {
        assert!(compile("print(y);").is_err());
    }
}
