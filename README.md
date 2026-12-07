# AEGIS-V

**AEGIS-V64** is an experimental 64-bit virtual instruction-set architecture and MultiVM runtime written in Rust. Its design centers on capability-mediated resource access, isolated VM address spaces, and a future AMD64 JIT backend.

> **Security status:** research prototype. This repository is not a hardened hypervisor, does not provide a hardware security boundary, and must not be used to protect sensitive workloads. Capability checks in this prototype are software mechanisms within one host process. The reference interpreter and bytecode verifier are implemented; the JIT backend is not.

## Project goals

- Define a compact, documented 32-bit instruction encoding for a 64-bit virtual machine.
- Keep the ISA independent of the physical host architecture.
- Make resource authority explicit through unforgeable API-level capability handles.
- Give each MicroVM a separately owned guest-memory buffer and execution context.
- Add a verified translation pipeline before introducing native-code generation.
- Test isolation and capability invariants continuously.

## Current status

| Component | Status |
|---|---|
| ISA word, encoder and decoder | Implemented (draft 0.1 encoding) |
| Bytecode verifier | Implemented: rejects empty programs, unknown opcodes, non-zero unused fields and out-of-bounds branch targets |
| Reference interpreter | Implemented in `aegis-runtime`: step/run execution with traps |
| Capability table | Implemented safe-Rust prototype, including cascading revocation of derived handles |
| Per-VM memory/context | Implemented: separate guest-memory buffer and registers per MicroVM; LOAD64/STORE64 are checked against the VM's memory capability |
| JIT pipeline boundary | Implemented in `aegis-jit`: compilation requires a verified block |
| JIT AMD64 backend | Not implemented (deliberately; see `docs/SECURITY.md`) |
| IPC broker | Not implemented |
| Cryptographic key management | Not implemented |
| Formal verification / security audit | Not started |

"Implemented" above means present in this prototype and covered by unit tests. It does not mean hardened, audited, or suitable for protecting sensitive workloads.

## Repository layout

```text
crates/
  aegis-isa/       ISA word format, decoder and bytecode verifier
  aegis-cap/       Capability table with monotonic derivation and cascading revocation
  aegis-runtime/   MultiVM lifecycle, guest memory and reference interpreter
  aegis-jit/       JIT pipeline boundary (verification required; backend pending)
docs/
  ISA.md
  SECURITY.md
  THREAT_MODEL.md
```

## Build and test

Requires a stable Rust toolchain (edition 2021).

```sh
cargo test --workspace
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
```

Run the demo — a verified loop summing 5+4+3+2+1, a STORE64/LOAD64
round-trip, and a second VM trapping after its memory capability is revoked:

```sh
cargo run -p aegis-runtime --example demo
```

## Design constraints

1. Guest instructions never directly name host pointers.
2. Guest memory is accessed through VM-owned memory abstractions.
3. Capability derivation may only reduce authority.
4. Revocation invalidates the revoked handle and every handle derived from it.
5. JIT output must preserve the semantics of the reference ISA implementation, and only verified blocks may reach a code generator.
6. No security claim is accepted without a written threat model and reproducible evidence.

See [docs/ISA.md](docs/ISA.md), [docs/SECURITY.md](docs/SECURITY.md), and [docs/THREAT_MODEL.md](docs/THREAT_MODEL.md).

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or
  <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or
  <http://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in the work by you, as defined in the Apache-2.0 license, shall be
dual licensed as above, without any additional terms or conditions.
