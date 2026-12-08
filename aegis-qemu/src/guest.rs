//! Guest shell program: AEGIS-V assembly assembled at runtime.
//!
//! The shell itself lives in `guest/shell.aegis` and runs entirely inside
//! the VM: banner, `aegis# ` prompt, line editing with echo (backspace,
//! Ctrl-C, Ctrl-D, CR/LF), and the `help`, `echo <text>`, `uname`,
//! `uptime` and `exit` commands. Command comparison happens in bytecode
//! against `.asciz` strings in guest memory.
//!
//! It expects guest memory of at least 0x20a0 bytes (line buffer at
//! 0x2000) and an assembler where `li rd, label` loads the label's byte
//! address in guest memory.

use crate::assembler::{assemble, assemble_image};
use crate::isa::Word;

/// Source of the guest shell, embedded at compile time.
pub const SHELL_ASM: &str = include_str!("../guest/shell.aegis");

/// Assemble the guest shell into AEGIS-V words ready for `Vm::new`.
pub fn shell_program() -> Vec<Word> {
    assemble(SHELL_ASM).expect("guest/shell.aegis must assemble")
}

/// Imagen de la shell: (palabras, palabras de código). Usar con Vm::new_image.
pub fn shell_image() -> (Vec<Word>, usize) {
    assemble_image(SHELL_ASM).expect("guest/shell.aegis must assemble")
}

pub const OS_ASM: &str = include_str!("../guest/os.aegis");
pub fn os_program() -> Vec<Word> {
    assemble(OS_ASM).expect("guest/os.aegis must assemble")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_source_has_prompt_and_commands() {
        assert!(SHELL_ASM.contains("aegis# "));
        for cmd in ["help", "echo", "uname", "uptime", "exit"] {
            assert!(SHELL_ASM.contains(cmd), "missing command {cmd}");
        }
    }

    #[test]
    fn shell_program_assembles() {
        assert!(!shell_program().is_empty());
    }
}
