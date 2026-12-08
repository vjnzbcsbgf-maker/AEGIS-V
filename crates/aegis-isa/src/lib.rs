//! AEGIS-V64 instruction format and decoder.
//!
//! The current encoding is a prototype contract, not a stable ABI.

/// One fixed-width AEGIS-V64 instruction word.
pub type InstructionWord = u32;

/// Number of general-purpose virtual registers.
pub const GENERAL_REGISTER_COUNT: u8 = 32;

/// Prototype opcode assignments. Values are reserved once published in a stable ISA.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Opcode {
    Nop = 0x00,
    Add = 0x01,
    Sub = 0x02,
    Mul = 0x03,
    DivU = 0x04,
    Addi = 0x05,
    And = 0x06,
    Or = 0x07,
    Xor = 0x08,
    Load64 = 0x10,
    Store64 = 0x11,
    Jmp = 0x20,
    Jz = 0x21,
    Jnz = 0x22,
    Halt = 0xFF,
}

impl TryFrom<u8> for Opcode {
    type Error = DecodeError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0x00 => Ok(Self::Nop),
            0x01 => Ok(Self::Add),
            0x02 => Ok(Self::Sub),
            0x03 => Ok(Self::Mul),
            0x04 => Ok(Self::DivU),
            0x05 => Ok(Self::Addi),
            0x06 => Ok(Self::And),
            0x07 => Ok(Self::Or),
            0x08 => Ok(Self::Xor),
            0x10 => Ok(Self::Load64),
            0x11 => Ok(Self::Store64),
            0x20 => Ok(Self::Jmp),
            0x21 => Ok(Self::Jz),
            0x22 => Ok(Self::Jnz),
            0xFF => Ok(Self::Halt),
            other => Err(DecodeError::UnknownOpcode(other)),
        }
    }
}

/// Decoded fields of a 32-bit instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodedInstruction {
    pub opcode: Opcode,
    pub rd: u8,
    pub rs1: u8,
    pub rs2: u8,
    /// Signed 9-bit immediate, sign-extended to i16.
    pub immediate: i16,
}

/// Errors returned when decoding an instruction word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeError {
    UnknownOpcode(u8),
    RegisterOutOfRange,
}

/// Decode the prototype 32-bit instruction format.
///
/// Layout: opcode[31:24], rd[23:19], rs1[18:14], rs2[13:9], imm[8:0].
#[inline]
pub fn decode(word: InstructionWord) -> Result<DecodedInstruction, DecodeError> {
    let opcode = Opcode::try_from((word >> 24) as u8)?;
    let rd = ((word >> 19) & 0x1f) as u8;
    let rs1 = ((word >> 14) & 0x1f) as u8;
    let rs2 = ((word >> 9) & 0x1f) as u8;
    let raw_imm = (word & 0x1ff) as u16;
    let immediate = if raw_imm & 0x100 != 0 {
        (raw_imm | 0xfe00) as i16
    } else {
        raw_imm as i16
    };

    if rd >= GENERAL_REGISTER_COUNT
        || rs1 >= GENERAL_REGISTER_COUNT
        || rs2 >= GENERAL_REGISTER_COUNT
    {
        return Err(DecodeError::RegisterOutOfRange);
    }

    Ok(DecodedInstruction {
        opcode,
        rd,
        rs1,
        rs2,
        immediate,
    })
}

/// Encode fields into the prototype instruction word.
pub fn encode(opcode: Opcode, rd: u8, rs1: u8, rs2: u8, immediate: i16) -> Option<InstructionWord> {
    if rd >= 32 || rs1 >= 32 || rs2 >= 32 || !(-256..=255).contains(&immediate) {
        return None;
    }
    let imm = (immediate as u16) & 0x01ff;
    Some(
        ((opcode as u32) << 24)
            | ((rd as u32) << 19)
            | ((rs1 as u32) << 14)
            | ((rs2 as u32) << 9)
            | imm as u32,
    )
}

/// Errors returned when verifying a program before execution or translation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifyError {
    /// The program contains no instructions.
    EmptyProgram,
    /// An instruction word could not be decoded.
    Decode {
        /// Index of the offending instruction.
        index: usize,
        /// The underlying decode error.
        error: DecodeError,
    },
    /// An instruction has a non-zero value in a field its opcode does not use.
    UnusedFieldsNonZero {
        /// Index of the offending instruction.
        index: usize,
    },
    /// A branch targets an instruction index outside the program.
    BranchTargetOutOfBounds {
        /// Index of the branch instruction.
        index: usize,
        /// The computed target instruction index.
        target: i64,
    },
}

/// Verify a program and return its decoded instructions.
///
/// A program is valid when it is non-empty, every word decodes, fields an
/// opcode does not use are zero, and every branch target lands inside the
/// program. For `Jmp`, `Jz`, and `Jnz`, the immediate is an instruction
/// offset from the following instruction: the target index is
/// `index + 1 + immediate`.
pub fn verify(words: &[InstructionWord]) -> Result<Vec<DecodedInstruction>, VerifyError> {
    if words.is_empty() {
        return Err(VerifyError::EmptyProgram);
    }

    let mut decoded = Vec::with_capacity(words.len());
    for (index, &word) in words.iter().enumerate() {
        decoded.push(check_instruction(index, word, words.len())?);
    }

    Ok(decoded)
}

/// Verify a program without materialising its decoded instructions.
///
/// Runs exactly the same checks, in the same order and with the same
/// errors, as [`verify`], but allocates nothing. Use this on the launch
/// path when the caller only needs acceptance/rejection and the
/// interpreter re-decodes from guest memory; use [`verify`] when the
/// decoded snapshot itself is needed (for example by the JIT boundary).
pub fn verify_only(words: &[InstructionWord]) -> Result<(), VerifyError> {
    if words.is_empty() {
        return Err(VerifyError::EmptyProgram);
    }
    for (index, &word) in words.iter().enumerate() {
        check_instruction(index, word, words.len())?;
    }
    Ok(())
}

/// Check one instruction word. Shared by [`verify`] and [`verify_only`]
/// so the two paths can never diverge.
fn check_instruction(
    index: usize,
    word: InstructionWord,
    program_len: usize,
) -> Result<DecodedInstruction, VerifyError> {
    {
        let instruction = decode(word).map_err(|error| VerifyError::Decode { index, error })?;

        let unused_fields_zero = match instruction.opcode {
            Opcode::Nop | Opcode::Halt => {
                instruction.rd == 0
                    && instruction.rs1 == 0
                    && instruction.rs2 == 0
                    && instruction.immediate == 0
            }
            Opcode::Add
            | Opcode::Sub
            | Opcode::Mul
            | Opcode::DivU
            | Opcode::And
            | Opcode::Or
            | Opcode::Xor => instruction.immediate == 0,
            Opcode::Addi | Opcode::Load64 | Opcode::Store64 => instruction.rs2 == 0,
            Opcode::Jmp => instruction.rd == 0 && instruction.rs1 == 0 && instruction.rs2 == 0,
            Opcode::Jz | Opcode::Jnz => instruction.rd == 0 && instruction.rs2 == 0,
        };
        if !unused_fields_zero {
            return Err(VerifyError::UnusedFieldsNonZero { index });
        }

        if matches!(instruction.opcode, Opcode::Jmp | Opcode::Jz | Opcode::Jnz) {
            let target = index as i64 + 1 + i64::from(instruction.immediate);
            if target < 0 || target >= program_len as i64 {
                return Err(VerifyError::BranchTargetOutOfBounds { index, target });
            }
        }

        Ok(instruction)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_instruction() {
        let word = encode(Opcode::Add, 3, 4, 5, -7).expect("valid fields");
        let decoded = decode(word).expect("valid instruction");
        assert_eq!(decoded.opcode, Opcode::Add);
        assert_eq!((decoded.rd, decoded.rs1, decoded.rs2), (3, 4, 5));
        assert_eq!(decoded.immediate, -7);
    }

    #[test]
    fn rejects_unknown_opcode() {
        assert_eq!(decode(0x7f00_0000), Err(DecodeError::UnknownOpcode(0x7f)));
    }

    #[test]
    fn rejects_out_of_range_register_on_encode() {
        assert!(encode(Opcode::Add, 32, 0, 0, 0).is_none());
    }

    #[test]
    fn round_trips_new_opcodes() {
        let cases = [
            (Opcode::Addi, 1, 2, 0, -5),
            (Opcode::And, 3, 4, 5, 0),
            (Opcode::Or, 3, 4, 5, 0),
            (Opcode::Xor, 3, 4, 5, 0),
            (Opcode::Jmp, 0, 0, 0, -2),
            (Opcode::Jz, 0, 1, 0, 3),
            (Opcode::Jnz, 0, 1, 0, -3),
        ];
        for (opcode, rd, rs1, rs2, immediate) in cases {
            let word = encode(opcode, rd, rs1, rs2, immediate).expect("valid fields");
            let decoded = decode(word).expect("valid instruction");
            assert_eq!(decoded.opcode, opcode);
            assert_eq!((decoded.rd, decoded.rs1, decoded.rs2), (rd, rs1, rs2));
            assert_eq!(decoded.immediate, immediate);
        }
    }

    #[test]
    fn verify_accepts_program_with_loop() {
        // r1 = 3; loop: r1 -= 1; if r1 != 0 goto loop; halt.
        let words = [
            encode(Opcode::Addi, 1, 0, 0, 3).expect("valid fields"),
            encode(Opcode::Addi, 1, 1, 0, -1).expect("valid fields"),
            encode(Opcode::Jnz, 0, 1, 0, -2).expect("valid fields"),
            encode(Opcode::Halt, 0, 0, 0, 0).expect("valid fields"),
        ];
        let decoded = verify(&words).expect("valid program");
        assert_eq!(decoded.len(), 4);
        assert_eq!(decoded[0].opcode, Opcode::Addi);
        assert_eq!(decoded[2].opcode, Opcode::Jnz);
        assert_eq!(decoded[2].immediate, -2);
        assert_eq!(decoded[3].opcode, Opcode::Halt);
    }

    #[test]
    fn verify_rejects_empty_program() {
        assert_eq!(verify(&[]), Err(VerifyError::EmptyProgram));
    }

    #[test]
    fn verify_rejects_unknown_opcode() {
        let words = [
            encode(Opcode::Nop, 0, 0, 0, 0).expect("valid fields"),
            0x7f00_0000,
        ];
        assert_eq!(
            verify(&words),
            Err(VerifyError::Decode {
                index: 1,
                error: DecodeError::UnknownOpcode(0x7f),
            })
        );
    }

    #[test]
    fn verify_rejects_nonzero_unused_fields() {
        let cases = [
            // Nop/Halt: every field must be zero.
            encode(Opcode::Nop, 1, 0, 0, 0).expect("valid fields"),
            encode(Opcode::Halt, 0, 0, 0, 1).expect("valid fields"),
            // Register-register arithmetic: immediate must be zero.
            encode(Opcode::Add, 1, 2, 3, 1).expect("valid fields"),
            encode(Opcode::Xor, 1, 2, 3, -1).expect("valid fields"),
            // Addi/Load64/Store64: rs2 must be zero.
            encode(Opcode::Addi, 1, 2, 3, 4).expect("valid fields"),
            encode(Opcode::Load64, 1, 2, 3, 0).expect("valid fields"),
            encode(Opcode::Store64, 1, 2, 3, 0).expect("valid fields"),
            // Jmp: rd/rs1/rs2 must be zero.
            encode(Opcode::Jmp, 0, 1, 0, 0).expect("valid fields"),
            // Jz/Jnz: rd/rs2 must be zero.
            encode(Opcode::Jz, 1, 2, 0, 0).expect("valid fields"),
            encode(Opcode::Jnz, 0, 2, 3, 0).expect("valid fields"),
        ];
        for word in cases {
            assert_eq!(
                verify(&[word]),
                Err(VerifyError::UnusedFieldsNonZero { index: 0 }),
                "word {word:#010x} should be rejected"
            );
        }
    }

    #[test]
    fn verify_rejects_branch_target_out_of_bounds() {
        let halt = encode(Opcode::Halt, 0, 0, 0, 0).expect("valid fields");

        // Forward past the end: target = 0 + 1 + 5 = 6 in a 2-word program.
        let forward = [encode(Opcode::Jmp, 0, 0, 0, 5).expect("valid fields"), halt];
        assert_eq!(
            verify(&forward),
            Err(VerifyError::BranchTargetOutOfBounds {
                index: 0,
                target: 6,
            })
        );

        // Backward before the start: target = 0 + 1 - 2 = -1.
        let backward = [encode(Opcode::Jz, 0, 1, 0, -2).expect("valid fields"), halt];
        assert_eq!(
            verify(&backward),
            Err(VerifyError::BranchTargetOutOfBounds {
                index: 0,
                target: -1,
            })
        );

        // Targeting one past the last instruction is also out of bounds.
        let past_end = [encode(Opcode::Jnz, 0, 1, 0, 1).expect("valid fields"), halt];
        assert_eq!(
            verify(&past_end),
            Err(VerifyError::BranchTargetOutOfBounds {
                index: 0,
                target: 2,
            })
        );
    }

    #[test]
    fn verify_only_matches_verify() {
        let halt = encode(Opcode::Halt, 0, 0, 0, 0).expect("valid fields");
        let valid = [
            encode(Opcode::Addi, 1, 0, 0, 5).expect("valid fields"),
            encode(Opcode::Jnz, 0, 1, 0, -2).expect("valid fields"),
            halt,
        ];
        assert_eq!(verify_only(&valid), Ok(()));
        assert!(verify(&valid).is_ok());

        // Same rejection, same error, as the materialising path.
        assert_eq!(verify_only(&[]), Err(VerifyError::EmptyProgram));
        assert_eq!(
            verify_only(&[0x7f00_0000]),
            Err(VerifyError::Decode {
                index: 0,
                error: DecodeError::UnknownOpcode(0x7f),
            })
        );
        let bad_branch = [encode(Opcode::Jmp, 0, 0, 0, 5).expect("valid fields"), halt];
        assert_eq!(
            verify_only(&bad_branch),
            Err(VerifyError::BranchTargetOutOfBounds {
                index: 0,
                target: 6,
            })
        );
        let bad_fields = [encode(Opcode::Halt, 0, 0, 0, 1).expect("valid fields")];
        assert_eq!(
            verify_only(&bad_fields),
            Err(VerifyError::UnusedFieldsNonZero { index: 0 })
        );
    }
}
