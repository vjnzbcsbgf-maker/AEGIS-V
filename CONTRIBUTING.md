# Contributing to AEGIS-V

Thanks for your interest in AEGIS-V64, an experimental 64-bit virtual
instruction-set architecture and MultiVM runtime written in Rust.

Please read this first: **AEGIS-V is a research prototype.** It is not a
hardened hypervisor, does not provide a hardware security boundary, and must
not be used to protect sensitive workloads. Contributions that move it toward
that goal are welcome; claims that it is already there are not. See
[docs/SECURITY.md](docs/SECURITY.md) and
[docs/THREAT_MODEL.md](docs/THREAT_MODEL.md) before proposing security-related
changes.

## Build and test

You need a stable Rust toolchain (edition 2021, `rust-version = 1.75` or
newer). The workspace has **zero external dependencies**, so everything builds
offline.

```sh
cargo test --workspace
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
```

All three must pass before a change is merged; CI runs the test suite on every
push and pull request. New behavior needs new tests — especially anything
touching the verifier, capability derivation/revocation, or interpreter traps.

## Project rules

These are non-negotiable; they come from [docs/SECURITY.md](docs/SECURITY.md):

1. **No `unsafe` Rust.** The workspace sets `unsafe_code = "forbid"`. An
   exception needs a narrowly scoped, written, reviewed justification first —
   open an issue before writing the code.
2. **No new dependencies without discussion.** The workspace currently depends
   on nothing outside itself. Propose any dependency in an issue first,
   including why it is needed and what its maintenance/audit status is. Never
   invent cryptographic primitives; if crypto is ever needed, it will use an
   established, audited library.
3. **Capability derivation only reduces authority.** A derived capability may
   never gain rights or widen bounds relative to its parent, and revocation
   must invalidate every handle derived from the revoked one, transitively.
   Stale handles must keep failing their checks.
4. **Guest values are never host pointers.** Guest instructions must not name
   host memory; all guest memory access goes through VM-owned abstractions
   and capability checks.
5. **Validate before execution or translation.** Instruction streams pass the
   bytecode verifier before the interpreter runs them or any future JIT sees
   them. No native code generation until the verifier/JIT contract and
   memory-protection design have been reviewed.
6. **Security claims require evidence.** No change may describe AEGIS-V as
   secure, hardened, production-ready, or superior to existing systems
   without a written threat model and reproducible evidence (tests, fuzzing,
   or analysis) to back it up. Document every security invariant and the
   tests that cover it.

## How to propose a change

1. **Open an issue first** for anything beyond a small fix: new opcodes or
   encoding changes (the ISA is draft 0.1 and may still change), new
   dependencies, `unsafe` exceptions, or anything touching the security
   model. Describe the problem, the proposed design, and how it interacts
   with the threat model.
2. **Keep changes small and focused.** One concern per pull request. Match
   the existing code style (`cargo fmt` decides formatting disputes).
3. **Add tests** for new behavior and for every rejection/trap path you add
   or change. If you fix a bug, add the test that would have caught it.
4. **Update the docs** in the same pull request when behavior changes:
   `docs/ISA.md` for encoding/semantics, `docs/SECURITY.md` and
   `docs/THREAT_MODEL.md` for anything security-relevant, and the README
   status table when a component's status changes.
5. In the pull request description, state what changed, why, and how you
   verified it (test output is enough for most changes).

## Licensing of contributions

AEGIS-V is dual licensed under the MIT license ([LICENSE-MIT](LICENSE-MIT))
and the Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE)), at
the user's option. Unless you explicitly state otherwise, any contribution
intentionally submitted for inclusion in the work by you, as defined in the
Apache-2.0 license, shall be dual licensed as above, without any additional
terms or conditions.
