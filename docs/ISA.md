# AEGIS-V64 ISA — draft 0.1

Status: provisional design. Encoding and opcode assignments may change before a stable specification. The encoding, decoder, bytecode verifier and reference interpreter in this repository implement this draft; the AMD64 JIT backend does not exist yet.

## Machine model

- 64-bit virtual machine word and address model.
- Little-endian guest memory.
- 32 general-purpose registers, each 64 bits wide. Register zero is an ordinary writable register; it is not hardwired to zero.
- Fixed-width 32-bit instruction words in the first encoding revision.
- The program counter (`pc`) is an instruction index into the loaded program, not a byte address.
- Host pointers are never part of the guest-visible ISA.
- Capability handles are typed runtime objects, not integer addresses, and cannot be forged or named by guest instructions.

## Instruction encoding

| Bits | Width | Field |
|---|---:|---|
| 31..24 | 8 | opcode |
| 23..19 | 5 | rd |
| 18..14 | 5 | rs1 |
| 13..9 | 5 | rs2 |
| 8..0 | 9 | signed immediate |

The immediate is sign-extended from 9 bits (range -256 through 255).

Fields an opcode does not use **must be zero**. The verifier rejects any instruction with a non-zero unused field, so encodings stay canonical and reserved fields cannot smuggle extra meaning into a program that a future revision might interpret differently.

## Opcode assignments and semantics

All arithmetic is unsigned 64-bit wrapping arithmetic unless stated otherwise. Unless an instruction branches or halts, execution continues at `pc + 1`.

| Opcode | Mnemonic | Semantics | Unused fields (must be zero) |
|---:|---|---|---|
| 0x00 | NOP | No operation. | rd, rs1, rs2, immediate |
| 0x01 | ADD | `rd = rs1 + rs2` (wrapping). | immediate |
| 0x02 | SUB | `rd = rs1 - rs2` (wrapping). | immediate |
| 0x03 | MUL | `rd = rs1 * rs2`, low 64 bits. | immediate |
| 0x04 | DIVU | `rd = rs1 / rs2`, unsigned division. A zero divisor traps. | immediate |
| 0x05 | ADDI | `rd = rs1 + immediate` (immediate sign-extended, wrapping). | rs2 |
| 0x06 | AND | `rd = rs1 & rs2`. | immediate |
| 0x07 | OR | `rd = rs1 \| rs2`. | immediate |
| 0x08 | XOR | `rd = rs1 ^ rs2`. | immediate |
| 0x10 | LOAD64 | Load 8 little-endian bytes from guest address `rs1 + immediate` into `rd`, subject to the capability check below. | rs2 |
| 0x11 | STORE64 | Store the 64-bit value of `rd` as 8 little-endian bytes at guest address `rs1 + immediate`, subject to the capability check below. | rs2 |
| 0x20 | JMP | `pc = pc + 1 + immediate`. | rd, rs1, rs2 |
| 0x21 | JZ | If `rs1 == 0`, `pc = pc + 1 + immediate`; otherwise fall through. | rd, rs2 |
| 0x22 | JNZ | If `rs1 != 0`, `pc = pc + 1 + immediate`; otherwise fall through. | rd, rs2 |
| 0xFF | HALT | Stop the current VM normally. | rd, rs1, rs2, immediate |

In the table, `rd`, `rs1` and `rs2` in the semantics column mean the contents of the named registers.

### Branches

Branch targets are relative to the next instruction: the target index is `index + 1 + immediate`, where `index` is the branch instruction's own position in the program. The verifier rejects any branch — taken or not — whose target does not name an instruction inside the program. There are no indirect branches in draft 0.1, so all control-flow targets are known statically.

### Loads and stores

LOAD64 and STORE64 are the only memory-access instructions. The effective address is the contents of `rs1` plus the sign-extended immediate. The access is 8 bytes, little-endian, byte-addressed; draft 0.1 defines no alignment requirement.

Every access is checked against the executing VM's own memory capability before any byte is read or written:

- LOAD64 requires read authority over the full 8-byte range.
- STORE64 requires write authority over the full 8-byte range.
- The whole range must lie within the capability's bounds (and therefore within that VM's guest memory). Partially out-of-bounds accesses trap; they never read or write a prefix.
- An effective-address computation that overflows 64 bits traps instead of wrapping into range.

A guest can therefore only ever reach its own VM's memory through these instructions, and only within the authority the host issued to that VM. Guest integers are never treated as host pointers.

## Verifier

Before execution or translation, an instruction stream is verified (`aegis_isa::verify`). Verification rejects:

- an empty program;
- any word that does not decode (for example an unknown opcode);
- any instruction with a non-zero unused field;
- any branch whose target lies outside the program.

Verification is a static check on the instruction stream only. It does not prove that a program halts, that its memory accesses will be in bounds, or that it is free of traps; those remain runtime checks.

## Capability model

Capabilities are opaque references to objects with bounded authority. Derivation must be monotonic: child rights and bounds are subsets of the parent authority, never a superset. Revocation invalidates the revoked handle **and every handle derived from it, transitively**; stale handles fail their checks afterwards. The draft does not yet specify cross-process representation, persistence, or delegation over IPC.

## Traps and exceptions

Execution stops and a trap is reported to the host when:

- DIVU executes with a zero divisor;
- a LOAD64/STORE64 fails its capability or bounds check, or its effective address overflows;
- the program counter moves outside the loaded program (for example by falling off the end without HALT).

Exhausting the host-imposed step budget for a run is not a trap: the run simply returns control to the host with the VM still runnable.

HALT is not a trap: it stops the VM normally. A trapping instruction does not complete its register write or memory access. Draft 0.1 has no guest-visible trap handlers, exception vectors or resumable traps; after a trap the host decides whether to inspect, restart or destroy the VM. Precise trap codes are a runtime API detail, not yet a stable guest-visible ABI.
