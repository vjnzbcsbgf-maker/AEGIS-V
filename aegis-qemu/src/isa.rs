//! AEGIS-V instruction set architecture: encoding and decoding.
//!
//! This module is the single source of truth for the 32-bit instruction
//! format shared by the verifier, interpreter, assembler, JIT backends and
//! every other AEGIS-QEMU component. It contains no execution logic: it
//! only packs and unpacks instruction words.
//!
//! # Encoding
//!
//! ```text
//!  31        24 23    19 18    14 13     9 8             0
//! +------------+--------+--------+--------+---------------+
//! |   opcode   |   rd   |  rs1   |  rs2   |     imm9      |
//! |   (8 bits) | (5 bit)| (5 bit)| (5 bit)|   (9 bits)    |
//! +------------+--------+--------+--------+---------------+
//! ```
//!
//! * `opcode` — see [`Opcode`].
//! * `rd`, `rs1`, `rs2` — register numbers `0..=31`. Register `r0` always
//!   reads as zero and writes to it are ignored (enforced by the
//!   interpreter, not here).
//! * `imm9` — a signed 9-bit two's-complement immediate, sign-extended to
//!   [`i16`] on decode. Its range is `-256..=255`.
//!
//! # Semantics (implemented by the interpreter, documented here)
//!
//! | Opcode   | Meaning                                                  |
//! |----------|----------------------------------------------------------|
//! | `Nop`    | do nothing                                               |
//! | `Add`    | `rd = rs1 + rs2` (wrapping)                              |
//! | `Sub`    | `rd = rs1 - rs2` (wrapping)                              |
//! | `Mul`    | `rd = rs1 * rs2` (wrapping)                              |
//! | `DivU`   | `rd = rs1 / rs2` unsigned; division by zero is a fault   |
//! | `Addi`   | `rd = rs1 + imm` (wrapping, `imm` sign-extended)         |
//! | `And`    | `rd = rs1 & rs2`                                         |
//! | `Or`     | `rd = rs1 \| rs2`                                        |
//! | `Xor`    | `rd = rs1 ^ rs2`                                         |
//! | `Sll`    | `rd = rs1 << (rs2 & 63)`                                 |
//! | `Srl`    | `rd = rs1 >> (rs2 & 63)` (logical)                       |
//! | `Slt`    | `rd = (rs1 < rs2) as u64`, unsigned comparison           |
//! | `Load64` | `rd = mem64[rs1 + imm]`, 8 bytes little-endian           |
//! | `Store64`| `mem64[rs1 + imm] = rd` (the `rd` field holds the value  |
//! |          | register), 8 bytes little-endian                         |
//! | `Load8`  | `rd = mem8[rs1 + imm]`, zero-extended                    |
//! | `Store8` | `mem8[rs1 + imm] = rd as u8` (value register in `rd`)    |
//! | `Jmp`    | `pc = pc + 1 + imm`                                      |
//! | `Jz`     | if `rs1 == 0` then `pc = pc + 1 + imm`                   |
//! | `Jnz`    | if `rs1 != 0` then `pc = pc + 1 + imm`                   |
//! | `Jal`    | `rd = pc + 1; pc = pc + 1 + imm`                         |
//! | `JmpReg` | `pc = rs1`                                               |
//! | `Ecall`  | system call number `imm` (see below)                     |
//! | `Halt`   | stop execution                                           |
//!
//! Loads and stores need no particular alignment; an out-of-range address
//! is a fault.
//!
//! `Ecall` numbers (`imm`): `1` = putc (byte in `r11`), `2` = getc
//! (result in `r10`, `u64::MAX` when no input is available), `3` = exit
//! (code in `r11`), `4` = ticks (result in `r10`), `5` = puts (pointer in
//! `r11`, length in `r12`). Any other number is a fault.
//!
//! # Layering
//!
//! [`decode`] rejects only words whose opcode byte is not a known
//! [`Opcode`]; it does not check that unused fields are zero. That stricter
//! validation belongs to the verifier. Likewise [`encode`] packs any
//! in-range register/immediate combination for any opcode and returns
//! [`None`] only when a field does not fit.

use core::fmt;

/// One encoded instruction word.
pub type Word = u32;

/// Smallest value representable in the signed 9-bit immediate field.
pub const IMM_MIN: i16 = -256;
/// Largest value representable in the signed 9-bit immediate field.
pub const IMM_MAX: i16 = 255;
/// Number of architectural registers (`r0..=r31`).
pub const NUM_REGS: u8 = 32;

/// An AEGIS-V opcode. The discriminant is the exact byte stored in bits
/// `[31:24]` of an instruction word.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Opcode {
    /// No operation.
    Nop = 0x00,
    /// `rd = rs1 + rs2` (wrapping).
    Add = 0x01,
    /// `rd = rs1 - rs2` (wrapping).
    Sub = 0x02,
    /// `rd = rs1 * rs2` (wrapping).
    Mul = 0x03,
    /// `rd = rs1 / rs2`, unsigned; division by zero faults.
    DivU = 0x04,
    /// `rd = rs1 + imm` (wrapping).
    Addi = 0x05,
    /// `rd = rs1 & rs2`.
    And = 0x06,
    /// `rd = rs1 | rs2`.
    Or = 0x07,
    /// `rd = rs1 ^ rs2`.
    Xor = 0x08,
    /// `rd = rs1 << (rs2 & 63)`.
    Sll = 0x09,
    /// `rd = rs1 >> (rs2 & 63)`, logical shift.
    Srl = 0x0A,
    /// `rd = (rs1 < rs2) as u64`, unsigned comparison.
    Slt = 0x0B,
    /// `rd = mem64[rs1 + imm]`, 8 bytes little-endian.
    Load64 = 0x10,
    /// `mem64[rs1 + imm] = rd`, 8 bytes little-endian. The `rd` field
    /// names the register holding the value to store.
    Store64 = 0x11,
    /// `rd = mem8[rs1 + imm]`, zero-extended.
    Load8 = 0x12,
    /// `mem8[rs1 + imm] = rd as u8`. The `rd` field names the register
    /// holding the value to store.
    Store8 = 0x13,
    /// `pc = pc + 1 + imm`.
    Jmp = 0x20,
    /// If `rs1 == 0`, `pc = pc + 1 + imm`.
    Jz = 0x21,
    /// If `rs1 != 0`, `pc = pc + 1 + imm`.
    Jnz = 0x22,
    /// `rd = pc + 1; pc = pc + 1 + imm`.
    Jal = 0x23,
    /// `pc = rs1`.
    JmpReg = 0x24,
    /// System call whose number is `imm`.
    Ecall = 0x30,
    /// Stop execution.
    Halt = 0xFF,
}

impl Opcode {
    /// Every valid opcode, in ascending numeric order.
    pub const ALL: [Opcode; 23] = [
        Opcode::Nop,
        Opcode::Add,
        Opcode::Sub,
        Opcode::Mul,
        Opcode::DivU,
        Opcode::Addi,
        Opcode::And,
        Opcode::Or,
        Opcode::Xor,
        Opcode::Sll,
        Opcode::Srl,
        Opcode::Slt,
        Opcode::Load64,
        Opcode::Store64,
        Opcode::Load8,
        Opcode::Store8,
        Opcode::Jmp,
        Opcode::Jz,
        Opcode::Jnz,
        Opcode::Jal,
        Opcode::JmpReg,
        Opcode::Ecall,
        Opcode::Halt,
    ];

    /// The byte stored in bits `[31:24]` for this opcode.
    #[inline]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

impl From<Opcode> for u8 {
    #[inline]
    fn from(opcode: Opcode) -> u8 {
        opcode as u8
    }
}

impl TryFrom<u8> for Opcode {
    type Error = DecodeError;

    fn try_from(byte: u8) -> Result<Opcode, DecodeError> {
        Ok(match byte {
            0x00 => Opcode::Nop,
            0x01 => Opcode::Add,
            0x02 => Opcode::Sub,
            0x03 => Opcode::Mul,
            0x04 => Opcode::DivU,
            0x05 => Opcode::Addi,
            0x06 => Opcode::And,
            0x07 => Opcode::Or,
            0x08 => Opcode::Xor,
            0x09 => Opcode::Sll,
            0x0A => Opcode::Srl,
            0x0B => Opcode::Slt,
            0x10 => Opcode::Load64,
            0x11 => Opcode::Store64,
            0x12 => Opcode::Load8,
            0x13 => Opcode::Store8,
            0x20 => Opcode::Jmp,
            0x21 => Opcode::Jz,
            0x22 => Opcode::Jnz,
            0x23 => Opcode::Jal,
            0x24 => Opcode::JmpReg,
            0x30 => Opcode::Ecall,
            0xFF => Opcode::Halt,
            other => return Err(DecodeError::InvalidOpcode(other)),
        })
    }
}

/// Why a word could not be decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DecodeError {
    /// Bits `[31:24]` do not name a known [`Opcode`]. Carries the raw
    /// opcode byte found in the word.
    InvalidOpcode(u8),
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecodeError::InvalidOpcode(byte) => {
                write!(f, "invalid opcode 0x{byte:02X}")
            }
        }
    }
}

impl std::error::Error for DecodeError {}

/// A decoded instruction: every field of a [`Word`], unpacked.
///
/// `rd`, `rs1` and `rs2` are register numbers in `0..=31` and `imm` is
/// the sign-extended 9-bit immediate, in `-256..=255`. Fields an opcode
/// does not use are preserved as encoded; rejecting non-zero unused
/// fields is the verifier's job, not the decoder's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Decoded {
    /// The instruction's opcode.
    pub opcode: Opcode,
    /// Bits `[23:19]`: destination register — or, for `Store64`/`Store8`,
    /// the register holding the value to store.
    pub rd: u8,
    /// Bits `[18:14]`: first source register (base register for
    /// loads/stores, tested register for `Jz`/`Jnz`, target register for
    /// `JmpReg`).
    pub rs1: u8,
    /// Bits `[13:9]`: second source register.
    pub rs2: u8,
    /// Bits `[8:0]`, sign-extended from 9 bits.
    pub imm: i16,
}

impl Decoded {
    /// Re-encode this instruction. Always succeeds for a value produced
    /// by [`decode`]; returns [`None`] only if a hand-built `Decoded`
    /// holds an out-of-range register or immediate.
    #[inline]
    pub fn encode(&self) -> Option<Word> {
        encode(self.opcode, self.rd, self.rs1, self.rs2, self.imm)
    }
}

/// Decode one instruction word.
///
/// Fails only when the opcode byte is not a known [`Opcode`]. Register
/// fields are 5 bits wide and therefore always in range, and `imm` is
/// sign-extended from its 9-bit field.
pub fn decode(word: Word) -> Result<Decoded, DecodeError> {
    let opcode = Opcode::try_from((word >> 24) as u8)?;
    // Sign-extend the 9-bit immediate: shifting it to the top of an i16
    // and arithmetic-shifting back replicates bit 8 across the high bits.
    let imm = (((word & 0x1FF) as i16) << 7) >> 7;
    Ok(Decoded {
        opcode,
        rd: ((word >> 19) & 0x1F) as u8,
        rs1: ((word >> 14) & 0x1F) as u8,
        rs2: ((word >> 9) & 0x1F) as u8,
        imm,
    })
}

/// Encode one instruction word from its fields.
///
/// Returns [`None`] if any register number is `>= 32` or `imm` is outside
/// the signed 9-bit range `-256..=255`. No per-opcode field validation is
/// done here; that is the verifier's job.
pub fn encode(opcode: Opcode, rd: u8, rs1: u8, rs2: u8, imm: i16) -> Option<Word> {
    if rd >= NUM_REGS || rs1 >= NUM_REGS || rs2 >= NUM_REGS {
        return None;
    }
    if !(IMM_MIN..=IMM_MAX).contains(&imm) {
        return None;
    }
    Some(
        ((opcode as u32) << 24)
            | ((rd as u32) << 19)
            | ((rs1 as u32) << 14)
            | ((rs2 as u32) << 9)
            | ((imm as u32) & 0x1FF),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The full opcode table from SPEC.md, as (variant, byte) pairs.
    const TABLE: [(Opcode, u8); 23] = [
        (Opcode::Nop, 0x00),
        (Opcode::Add, 0x01),
        (Opcode::Sub, 0x02),
        (Opcode::Mul, 0x03),
        (Opcode::DivU, 0x04),
        (Opcode::Addi, 0x05),
        (Opcode::And, 0x06),
        (Opcode::Or, 0x07),
        (Opcode::Xor, 0x08),
        (Opcode::Sll, 0x09),
        (Opcode::Srl, 0x0A),
        (Opcode::Slt, 0x0B),
        (Opcode::Load64, 0x10),
        (Opcode::Store64, 0x11),
        (Opcode::Load8, 0x12),
        (Opcode::Store8, 0x13),
        (Opcode::Jmp, 0x20),
        (Opcode::Jz, 0x21),
        (Opcode::Jnz, 0x22),
        (Opcode::Jal, 0x23),
        (Opcode::JmpReg, 0x24),
        (Opcode::Ecall, 0x30),
        (Opcode::Halt, 0xFF),
    ];

    #[test]
    fn opcode_discriminants_match_spec() {
        for (opcode, byte) in TABLE {
            assert_eq!(opcode as u8, byte, "{opcode:?}");
            assert_eq!(opcode.as_u8(), byte, "{opcode:?}");
            assert_eq!(u8::from(opcode), byte, "{opcode:?}");
        }
    }

    #[test]
    fn opcode_try_from_accepts_exactly_the_table() {
        for byte in 0..=u8::MAX {
            let expected = TABLE.iter().find(|(_, b)| *b == byte).map(|(op, _)| *op);
            match (Opcode::try_from(byte), expected) {
                (Ok(opcode), Some(want)) => assert_eq!(opcode, want, "byte 0x{byte:02X}"),
                (Err(DecodeError::InvalidOpcode(got)), None) => {
                    assert_eq!(got, byte, "error must carry the raw byte")
                }
                (got, want) => panic!("byte 0x{byte:02X}: got {got:?}, want {want:?}"),
            }
        }
    }

    #[test]
    fn all_lists_every_opcode_once_in_order() {
        assert_eq!(Opcode::ALL.len(), TABLE.len());
        for (opcode, (want, _)) in Opcode::ALL.iter().zip(TABLE.iter()) {
            assert_eq!(opcode, want);
        }
        // Strictly ascending, hence no duplicates.
        assert!(Opcode::ALL.windows(2).all(|w| (w[0] as u8) < (w[1] as u8)));
    }

    #[test]
    fn encode_uses_the_spec_bit_layout() {
        // Add r3, r4, r5 with imm 0: 01 | 00011 | 00100 | 00101 | 0...
        assert_eq!(encode(Opcode::Add, 3, 4, 5, 0), Some(0x0119_0A00));
        // Every field at its maximum / most negative.
        assert_eq!(
            encode(Opcode::Halt, 31, 31, 31, -1),
            Some(0xFFFF_FFFF),
            "imm -1 is all ones in 9 bits"
        );
        assert_eq!(encode(Opcode::Nop, 0, 0, 0, 0), Some(0x0000_0000));
        // imm -256 is 1_0000_0000 in 9 bits; imm 255 is 0_1111_1111.
        assert_eq!(encode(Opcode::Jmp, 0, 0, 0, -256), Some(0x2000_0100));
        assert_eq!(encode(Opcode::Jmp, 0, 0, 0, 255), Some(0x2000_00FF));
    }

    #[test]
    fn decode_extracts_every_field() {
        let decoded = decode(0x0119_0A00).unwrap();
        assert_eq!(
            decoded,
            Decoded {
                opcode: Opcode::Add,
                rd: 3,
                rs1: 4,
                rs2: 5,
                imm: 0,
            }
        );
        // Fields do not bleed into each other at their extremes.
        let decoded = decode(0xFFFF_FFFF).unwrap();
        assert_eq!(decoded.opcode, Opcode::Halt);
        assert_eq!((decoded.rd, decoded.rs1, decoded.rs2), (31, 31, 31));
        assert_eq!(decoded.imm, -1);
    }

    #[test]
    fn decode_sign_extends_the_immediate() {
        // Raw 9-bit patterns and their signed values.
        for (raw, want) in [
            (0x000u32, 0i16),
            (0x001, 1),
            (0x0FF, 255),
            (0x100, -256),
            (0x101, -255),
            (0x1FF, -1),
        ] {
            let word = ((Opcode::Addi as u32) << 24) | raw;
            assert_eq!(decode(word).unwrap().imm, want, "raw 0x{raw:03X}");
        }
    }

    #[test]
    fn encode_decode_round_trip() {
        for opcode in Opcode::ALL {
            for (rd, rs1, rs2, imm) in [
                (0u8, 0u8, 0u8, 0i16),
                (31, 31, 31, 255),
                (31, 0, 17, -256),
                (1, 2, 3, -1),
                (10, 11, 12, 42),
            ] {
                let word = encode(opcode, rd, rs1, rs2, imm).unwrap();
                let decoded = decode(word).unwrap();
                assert_eq!(
                    decoded,
                    Decoded {
                        opcode,
                        rd,
                        rs1,
                        rs2,
                        imm
                    },
                    "{opcode:?} r{rd}, r{rs1}, r{rs2}, {imm}"
                );
                assert_eq!(decoded.encode(), Some(word));
            }
        }
    }

    #[test]
    fn every_immediate_value_round_trips() {
        for imm in IMM_MIN..=IMM_MAX {
            let word = encode(Opcode::Addi, 1, 2, 0, imm).unwrap();
            assert_eq!(decode(word).unwrap().imm, imm);
        }
    }

    #[test]
    fn encode_rejects_out_of_range_fields() {
        // Registers: 32 and above do not fit in 5 bits, in any position.
        assert_eq!(encode(Opcode::Add, 32, 0, 0, 0), None);
        assert_eq!(encode(Opcode::Add, 0, 32, 0, 0), None);
        assert_eq!(encode(Opcode::Add, 0, 0, 32, 0), None);
        assert_eq!(encode(Opcode::Add, 255, 255, 255, 0), None);
        // Immediates just outside the 9-bit signed range, and far outside.
        assert_eq!(encode(Opcode::Addi, 1, 0, 0, 256), None);
        assert_eq!(encode(Opcode::Addi, 1, 0, 0, -257), None);
        assert_eq!(encode(Opcode::Addi, 1, 0, 0, i16::MAX), None);
        assert_eq!(encode(Opcode::Addi, 1, 0, 0, i16::MIN), None);
        // The boundary values themselves are accepted.
        assert!(encode(Opcode::Addi, 31, 31, 31, IMM_MAX).is_some());
        assert!(encode(Opcode::Addi, 31, 31, 31, IMM_MIN).is_some());
    }

    #[test]
    fn decode_rejects_unknown_opcodes_but_keeps_the_byte() {
        // Gaps in the opcode map, including neighbours of valid ranges.
        for byte in [0x0C, 0x0F, 0x14, 0x1F, 0x25, 0x2F, 0x31, 0x40, 0xFE] {
            let word = (byte as u32) << 24;
            assert_eq!(
                decode(word),
                Err(DecodeError::InvalidOpcode(byte)),
                "byte 0x{byte:02X}"
            );
            // Junk in the other fields does not change the error.
            assert_eq!(
                decode(word | 0x00FF_FFFF),
                Err(DecodeError::InvalidOpcode(byte))
            );
        }
    }

    #[test]
    fn decode_preserves_unused_fields_for_the_verifier() {
        // Halt with garbage in every other field still decodes; rejecting
        // it is the verifier's job, not the decoder's.
        let decoded = decode(0xFFAB_CDEF).unwrap();
        assert_eq!(decoded.opcode, Opcode::Halt);
        assert_eq!(decoded.rd, 0x15);
        assert_eq!(decoded.rs1, 0x0F);
        assert_eq!(decoded.rs2, 0x06);
        assert_eq!(decoded.imm, 0x1EF - 0x200);
    }

    #[test]
    fn hand_built_decoded_with_bad_fields_does_not_encode() {
        let bad_reg = Decoded {
            opcode: Opcode::Add,
            rd: 32,
            rs1: 0,
            rs2: 0,
            imm: 0,
        };
        assert_eq!(bad_reg.encode(), None);
        let bad_imm = Decoded {
            opcode: Opcode::Addi,
            rd: 1,
            rs1: 0,
            rs2: 0,
            imm: 1000,
        };
        assert_eq!(bad_imm.encode(), None);
    }

    #[test]
    fn decode_error_displays_the_offending_byte() {
        assert_eq!(
            DecodeError::InvalidOpcode(0x0C).to_string(),
            "invalid opcode 0x0C"
        );
        assert_eq!(
            DecodeError::InvalidOpcode(0xFE).to_string(),
            "invalid opcode 0xFE"
        );
    }
}
