//! AEGIS-QEMU: emulador 100% nuestro para la ISA AEGIS-V. Sin KVM,
//! sin código ajeno, sin dependencias externas.
pub mod asm_aarch64;
pub mod asm_x86;
pub mod assembler;
pub mod bench;
pub mod caps;
pub mod devices;
pub mod guest;
pub mod interp;
pub mod isa;
pub mod jit_aarch64;
pub mod jit_x86;
pub mod lang;
pub mod loader;
pub mod memory;
pub mod optimizer;
pub mod snapshot;
pub mod threaded;
pub mod timer;
pub mod uart;
pub mod verifier;
