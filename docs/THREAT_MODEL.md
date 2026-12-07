# AEGIS-V threat model — draft 0.1

## Assets

- Integrity and confidentiality of each guest's memory and execution state.
- Integrity of capability metadata and VM lifecycle state.
- Correctness of guest-to-host and guest-to-guest interfaces.
- Integrity of translated code and translation metadata.

## Trust boundaries

1. Guest instruction stream to decoder/verifier.
2. JIT-generated code to host execution environment.
3. One guest VM to another guest VM.
4. Guest VM to supervisor/runtime.
5. Runtime to host operating system and hardware.

Boundary 2 is currently inert: the AMD64 JIT backend is not implemented, and the JIT boundary crate refuses to compile blocks that have not passed the verifier. It becomes a live boundary the moment native code generation exists, and this model must be revisited before then.

## Adversary assumptions

A guest may provide malformed or adversarial instruction streams, invalid addresses, excessive resource requests, and unexpected operation sequences. A guest may attempt to access another guest's resources through any exposed interface.

## Current mitigations (prototype)

These mechanisms are implemented and unit-tested in the current prototype. They reduce specific guest-to-host and guest-to-guest risks inside one host process; they are not evidence of hardened isolation.

- The verifier rejects empty programs, undecodable words, non-zero unused fields and out-of-bounds branch targets before execution, so malformed instruction streams and statically invalid control flow never reach the interpreter.
- The reference interpreter traps on division by zero, out-of-bounds program counter and exhausted step budget, instead of executing undefined behavior or running unbounded.
- LOAD64/STORE64 check the executing VM's memory capability (rights and bounds over the full access range) before touching memory, and each VM's memory, registers and capability table are separately owned, so one guest has no addressing path into another guest's state.
- Capability derivation is monotonic (rights and bounds only shrink), and revocation cascades to all derived handles, so withdrawing authority also withdraws authority delegated from it.
- Guest values are never treated as host pointers, and `unsafe` Rust is forbidden in the workspace.

## Out of scope for the initial prototype

- A malicious or compromised host OS, hypervisor, firmware, or physical hardware.
- Physical attacks and invasive hardware analysis.
- Side-channel resistance.
- Availability against a privileged host administrator.
- Production-grade secure boot, attestation, or encrypted RAM.

## Evidence status

Present today: unit tests covering the verifier's rejections, interpreter execution and traps, capability monotonicity, cascading revocation and stale handles, and per-VM memory separation.

Still required before any stronger claim:

- Decoder and verifier fuzzing.
- Property tests for capability monotonicity and revocation.
- Cross-VM non-interference tests beyond basic memory-separation checks.
- JIT differential tests against the reference interpreter (once a backend exists).
- Memory-safety and concurrency review.
- Independent security assessment before any hardened-security claim.
