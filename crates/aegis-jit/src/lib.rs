//! JIT pipeline boundary.
//!
//! Native code generation is deliberately not implemented. The reference
//! interpreter in `aegis-runtime` defines execution semantics, and the
//! verifier in `aegis-isa` validates instruction streams; both must be in
//! place — and the verifier/JIT contract and memory-protection design
//! reviewed — before executable AMD64 code is emitted (see
//! `docs/SECURITY.md`).
//!
//! This crate enforces that ordering at the API level: [`compile_amd64`]
//! refuses any block that has not passed through [`verify_block`].

use aegis_isa::{decode, verify, DecodeError, DecodedInstruction, InstructionWord, VerifyError};

/// Errors produced by the current translation front-end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JitError {
    /// A word failed to decode in [`decode_block`].
    Decode(DecodeError),
    /// The block failed verification in [`verify_block`].
    Verify(VerifyError),
    /// [`compile_amd64`] was given a block that was only decoded, never
    /// verified. Unverified guest code must not reach a code generator.
    NotVerified,
    /// The block is verified, but the AMD64 backend does not exist yet.
    BackendNotImplemented,
}

/// A decoded block of instructions, ready for later translation.
///
/// `verified` records whether the block passed `aegis_isa::verify` (via
/// [`verify_block`]) rather than mere decoding (via [`decode_block`]).
/// The field is public for inspection; setting it by hand bypasses the
/// verifier and must not be done outside tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedBlock {
    pub instructions: Vec<DecodedInstruction>,
    pub verified: bool,
}

/// Decode a sequence of instruction words without verifying it.
///
/// The resulting block has `verified == false` and will be rejected by
/// [`compile_amd64`]. No native code is emitted.
pub fn decode_block(words: &[InstructionWord]) -> Result<DecodedBlock, JitError> {
    let instructions = words
        .iter()
        .copied()
        .map(|word| decode(word).map_err(JitError::Decode))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(DecodedBlock {
        instructions,
        verified: false,
    })
}

/// Decode and verify a sequence of instruction words.
///
/// Verification (see `aegis_isa::verify`) rejects empty programs, unknown
/// opcodes, non-zero unused fields, and branch targets outside the block.
/// The resulting block has `verified == true`. No native code is emitted.
pub fn verify_block(words: &[InstructionWord]) -> Result<DecodedBlock, JitError> {
    let instructions = verify(words).map_err(JitError::Verify)?;
    Ok(DecodedBlock {
        instructions,
        verified: true,
    })
}

/// Placeholder for the future AMD64 code-generation backend.
///
/// Returns [`JitError::NotVerified`] for blocks that have not passed
/// verification, and [`JitError::BackendNotImplemented`] for verified
/// blocks: native code generation remains deliberately unimplemented
/// until the verifier/JIT contract and memory-protection design have
/// been reviewed.
pub fn compile_amd64(block: &DecodedBlock) -> Result<Vec<u8>, JitError> {
    if !block.verified {
        return Err(JitError::NotVerified);
    }
    Err(JitError::BackendNotImplemented)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aegis_isa::{encode, Opcode};

    #[test]
    fn front_end_decodes_block() {
        let word = encode(Opcode::Nop, 0, 0, 0, 0).unwrap();
        let block = decode_block(&[word]).unwrap();
        assert_eq!(block.instructions.len(), 1);
        assert!(!block.verified);
    }

    #[test]
    fn verify_block_accepts_valid_program() {
        // r1 = r0 + 5; halt
        let words = [
            encode(Opcode::Addi, 1, 0, 0, 5).unwrap(),
            encode(Opcode::Halt, 0, 0, 0, 0).unwrap(),
        ];
        let block = verify_block(&words).unwrap();
        assert_eq!(block.instructions.len(), 2);
        assert!(block.verified);
    }

    #[test]
    fn verify_block_rejects_out_of_range_branch() {
        // Jump from index 0 to index 0 + 1 + 10, far past the 1-word block.
        let words = [encode(Opcode::Jmp, 0, 0, 0, 10).unwrap()];
        assert!(matches!(
            verify_block(&words),
            Err(JitError::Verify(VerifyError::BranchTargetOutOfBounds {
                index: 0,
                ..
            }))
        ));
    }

    #[test]
    fn compile_amd64_rejects_unverified_block() {
        let word = encode(Opcode::Nop, 0, 0, 0, 0).unwrap();
        let block = decode_block(&[word]).unwrap();
        assert_eq!(compile_amd64(&block), Err(JitError::NotVerified));
    }

    #[test]
    fn backend_is_explicitly_unimplemented() {
        let block = DecodedBlock {
            instructions: vec![],
            verified: true,
        };
        assert_eq!(compile_amd64(&block), Err(JitError::BackendNotImplemented));
    }
}
