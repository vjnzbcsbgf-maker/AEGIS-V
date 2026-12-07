# Security engineering policy

AEGIS-V is an experimental research project. No release should be described as secure, hardened, production-ready, or superior to seL4 without evidence.

## Non-negotiable engineering rules

1. Keep `unsafe` Rust forbidden in workspace crates unless a narrowly scoped, reviewed exception is proposed and documented.
2. Never treat guest-provided integers as host pointers.
3. Validate instruction streams before execution or translation.
4. Capability derivation must never increase rights or widen bounds.
5. Revocation and generation handling must be tested for stale-handle behavior.
6. Do not emit executable code until the verifier/JIT contract and memory-protection design are reviewed.
7. Separate guest data from host control structures.
8. Use established, audited cryptographic libraries; do not invent primitives.
9. Treat host compromise as outside the protection offered by an in-process VM model.
10. Document every security invariant and its tests.

## Implemented controls (prototype)

The following mechanisms exist in the current prototype and are covered by unit tests. Their presence is not a security claim: they have not been audited, fuzzed at scale, or formally verified.

- **Bytecode verifier** (`aegis-isa`): rejects empty programs, undecodable words, non-zero unused instruction fields, and branch targets outside the program, before execution or translation.
- **Reference interpreter** (`aegis-runtime`): executes the ISA with explicit traps for division by zero, out-of-bounds program counter, and exhausted step budget. It is the semantic reference any future JIT must match.
- **Capability-checked memory access**: LOAD64/STORE64 are checked against the executing VM's memory capability (rights and bounds over the full 8-byte range) before any byte is read or written.
- **Monotonic derivation and cascading revocation** (`aegis-cap`): derived capabilities can only lose rights and bounds, and revoking a capability invalidates all handles derived from it, transitively. Stale handles fail their checks.
- **Per-VM separation**: each MicroVM owns a separate guest-memory buffer, register set and capability table inside the host process.
- **JIT boundary** (`aegis-jit`): `compile_amd64` refuses blocks that have not passed the verifier. The AMD64 backend itself remains unimplemented on purpose, per rule 6.

## JIT-specific requirements (future)

- W^X policy for generated code.
- No writable alias to executable pages unless the design and threat model explicitly justify it.
- Validate control-flow targets and instruction boundaries. (Static branch-target validation exists in the verifier today; a code generator must additionally preserve it through translation.)
- Preserve capability checks through optimization.
- Avoid guest-controlled absolute host addresses.
- Define cache invalidation and code lifetime rules.
- Fuzz decoder, verifier, optimizer, and code emitter independently.

## Current limitations

The capability table, verifier, interpreter and per-VM memory are prototypes inside one Rust process. They do not establish isolation against memory corruption in the host, malicious kernel modules, DMA, side channels, or a compromised host OS. The verifier checks the instruction stream statically; it does not prove termination or the absence of runtime traps. There is no IPC broker, no cryptographic key management, no cryptographic memory protection, no formal proof, and no independent security audit. The AMD64 JIT backend is not implemented, so no guest code is ever translated to native code in the current prototype.
