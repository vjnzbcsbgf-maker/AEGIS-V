//! Cargador de programas AEGIS-QEMU en formato binario crudo.
//!
//! El formato en disco es una secuencia de palabras de 32 bits
//! ([`Word`]) codificadas en little-endian, sin cabecera ni metadatos:
//! la primera palabra del archivo es la instrucción en `pc = 0`, la
//! segunda la de `pc = 1`, y así sucesivamente. Es el mismo formato que
//! produce [`words_to_bytes`], por lo que ambas funciones son inversas
//! exactas (round-trip sin pérdida).
//!
//! La validación semántica del programa (opcodes conocidos, saltos
//! dentro de rango, programa no vacío, …) no es responsabilidad de este
//! módulo: corresponde al verificador (`verifier.rs`). Aquí solo se
//! comprueba que la entrada pueda dividirse en palabras completas.

use crate::isa::Word;

/// Bytes que ocupa cada [`Word`] en el formato binario.
const WORD_BYTES: usize = 4;

/// Decodifica un programa binario crudo a palabras de 32 bits.
///
/// Cada grupo de 4 bytes se interpreta como una [`Word`] en
/// little-endian: el primer byte es el menos significativo.
///
/// # Errores
///
/// Devuelve `Err` si `bytes.len()` no es múltiplo de 4, ya que en ese
/// caso la última palabra quedaría truncada. El mensaje indica el
/// tamaño recibido y cuántos bytes sobran, para que el usuario pueda
/// localizar el problema (p. ej. un archivo cortado o en otro formato).
///
/// Una entrada vacía no es error en este nivel: devuelve un vector
/// vacío y será el verificador quien rechace el programa por vacío.
pub fn load_words(bytes: &[u8]) -> Result<Vec<Word>, String> {
    let remainder = bytes.len() % WORD_BYTES;
    if remainder != 0 {
        return Err(format!(
            "tamaño de programa inválido: {} bytes no es múltiplo de 4 \
             (sobran {} byte{}; cada instrucción AEGIS ocupa exactamente 4 bytes en little-endian)",
            bytes.len(),
            remainder,
            if remainder == 1 { "" } else { "s" },
        ));
    }

    let mut words = Vec::with_capacity(bytes.len() / WORD_BYTES);
    for chunk in bytes.chunks_exact(WORD_BYTES) {
        // chunks_exact(4) garantiza chunk.len() == 4.
        words.push(Word::from_le_bytes([
            chunk[0], chunk[1], chunk[2], chunk[3],
        ]));
    }
    Ok(words)
}

/// Codifica palabras de 32 bits al formato binario crudo little-endian.
///
/// Es la inversa exacta de [`load_words`]: para todo `words`,
/// `load_words(&words_to_bytes(words)) == Ok(words.to_vec())`, y para
/// todo `bytes` con longitud múltiplo de 4,
/// `words_to_bytes(&load_words(bytes)?) == bytes`.
pub fn words_to_bytes(words: &[Word]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(words.len() * WORD_BYTES);
    for word in words {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_input_loads_as_empty_program() {
        assert_eq!(load_words(&[]), Ok(vec![]));
    }

    #[test]
    fn empty_program_serializes_to_empty_bytes() {
        assert_eq!(words_to_bytes(&[]), Vec::<u8>::new());
    }

    #[test]
    fn single_word_is_little_endian() {
        // 0xFF000000 = Halt (opcode 0xFF en los bits [31:24]):
        // en little-endian el byte 0xFF va el último.
        assert_eq!(load_words(&[0x00, 0x00, 0x00, 0xFF]), Ok(vec![0xFF00_0000]));
        assert_eq!(words_to_bytes(&[0xFF00_0000]), vec![0x00, 0x00, 0x00, 0xFF]);
    }

    #[test]
    fn byte_order_within_word() {
        // Cada byte en una posición distinta: detecta cualquier
        // confusión entre little-endian y big-endian.
        assert_eq!(load_words(&[0x78, 0x56, 0x34, 0x12]), Ok(vec![0x1234_5678]));
        assert_eq!(words_to_bytes(&[0x1234_5678]), vec![0x78, 0x56, 0x34, 0x12]);
    }

    #[test]
    fn multiple_words_keep_order() {
        let bytes = [
            0x00, 0x00, 0x00, 0x00, // Nop
            0x01, 0x02, 0x03, 0x04, 0x00, 0x00, 0x00, 0xFF, // Halt
        ];
        assert_eq!(
            load_words(&bytes),
            Ok(vec![0x0000_0000, 0x0403_0201, 0xFF00_0000])
        );
        assert_eq!(
            words_to_bytes(&[0x0000_0000, 0x0403_0201, 0xFF00_0000]),
            bytes.to_vec()
        );
    }

    #[test]
    fn round_trip_words_bytes_words() {
        let words: Vec<Word> = vec![
            0x0000_0000,
            0xFFFF_FFFF,
            0x1234_5678,
            0xFF00_0000,
            0x0100_0001,
            0xDEAD_BEEF,
        ];
        let bytes = words_to_bytes(&words);
        assert_eq!(bytes.len(), words.len() * 4);
        assert_eq!(load_words(&bytes), Ok(words));
    }

    #[test]
    fn round_trip_bytes_words_bytes() {
        let bytes: Vec<u8> = (0u8..=255).collect(); // 256 bytes = 64 palabras
        let words = load_words(&bytes).expect("256 es múltiplo de 4");
        assert_eq!(words.len(), 64);
        assert_eq!(words_to_bytes(&words), bytes);
    }

    #[test]
    fn non_multiple_of_four_is_an_error() {
        for len in [1usize, 2, 3, 5, 6, 7, 9, 1023] {
            let bytes = vec![0u8; len];
            let err = load_words(&bytes).expect_err(&format!("{len} bytes no debería cargar"));
            // El error debe ser claro: tamaño recibido y requisito.
            assert!(
                err.contains(&len.to_string()),
                "el error debería mencionar el tamaño {len}: {err}"
            );
            assert!(
                err.contains("múltiplo de 4"),
                "el error debería mencionar el múltiplo de 4: {err}"
            );
        }
    }

    #[test]
    fn error_reports_leftover_bytes() {
        let err = load_words(&[0u8; 6]).unwrap_err();
        assert!(err.contains("sobran 2 bytes"), "error inesperado: {err}");

        let err = load_words(&[0u8; 5]).unwrap_err();
        assert!(err.contains("sobran 1 byte"), "error inesperado: {err}");
        assert!(!err.contains("1 bytes"), "plural incorrecto: {err}");
    }

    #[test]
    fn truncated_last_word_is_rejected_not_padded() {
        // Un programa válido seguido de media palabra: no debe
        // rellenarse con ceros ni descartarse en silencio.
        let mut bytes = words_to_bytes(&[0xFF00_0000]);
        bytes.extend_from_slice(&[0x00, 0x00]);
        assert!(load_words(&bytes).is_err());
    }
}
