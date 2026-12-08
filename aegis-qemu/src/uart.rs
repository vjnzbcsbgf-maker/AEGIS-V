//! UART virtual de AEGIS-QEMU.
//!
//! Modelo mínimo, sin dependencias ni E/S real:
//! - La salida del guest se acumula en [`Uart::output`] mediante [`Uart::putc`].
//! - La entrada hacia el guest es una cola FIFO que el host rellena con
//!   [`Uart::push_input`] y el guest consume con [`Uart::getc`].
//!
//! Contrato (SPEC.md):
//! `Uart { pub output: Vec<u8>, input: VecDeque<u8> }` con `new()`,
//! `push_input(&[u8])`, `putc(u8)`, `getc() -> Option<u8>` y
//! `take_output() -> Vec<u8>`.

use std::collections::VecDeque;

/// UART virtual: buffer de salida público y cola FIFO de entrada privada.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Uart {
    /// Bytes emitidos por el guest, en orden de emisión.
    pub output: Vec<u8>,
    /// Bytes pendientes de entregar al guest, en orden FIFO.
    input: VecDeque<u8>,
}

impl Uart {
    /// Crea una UART sin entrada pendiente ni salida acumulada.
    pub fn new() -> Self {
        Self {
            output: Vec::new(),
            input: VecDeque::new(),
        }
    }

    /// Encola bytes de entrada para el guest.
    ///
    /// Los bytes se entregan en el orden en que se encolan, también entre
    /// llamadas sucesivas. Encolar una slice vacía no tiene efecto.
    pub fn push_input(&mut self, bytes: &[u8]) {
        self.input.extend(bytes.iter().copied());
    }

    /// Emite un byte del guest: se añade al final de [`Uart::output`].
    pub fn putc(&mut self, byte: u8) {
        self.output.push(byte);
    }

    /// Lee el siguiente byte de entrada, o `None` si no hay ninguno.
    ///
    /// Cada byte se entrega una sola vez, en orden FIFO.
    pub fn getc(&mut self) -> Option<u8> {
        self.input.pop_front()
    }

    /// Devuelve toda la salida acumulada y deja [`Uart::output`] vacío.
    ///
    /// No afecta a la entrada pendiente.
    pub fn take_output(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_is_empty() {
        let mut uart = Uart::new();
        assert!(uart.output.is_empty());
        assert_eq!(uart.getc(), None);
        assert!(uart.take_output().is_empty());
    }

    #[test]
    fn default_matches_new() {
        assert_eq!(Uart::default(), Uart::new());
    }

    #[test]
    fn putc_appends_in_order() {
        let mut uart = Uart::new();
        for &b in b"hola\n" {
            uart.putc(b);
        }
        assert_eq!(uart.output, b"hola\n");
    }

    #[test]
    fn putc_preserves_binary_bytes() {
        let mut uart = Uart::new();
        uart.putc(0x00);
        uart.putc(0xff);
        uart.putc(0x1b);
        assert_eq!(uart.output, vec![0x00, 0xff, 0x1b]);
    }

    #[test]
    fn getc_is_fifo_and_consumes_each_byte_once() {
        let mut uart = Uart::new();
        uart.push_input(b"abc");
        assert_eq!(uart.getc(), Some(b'a'));
        assert_eq!(uart.getc(), Some(b'b'));
        assert_eq!(uart.getc(), Some(b'c'));
        assert_eq!(uart.getc(), None);
        // Leer de una cola vacía sigue devolviendo None, sin efectos.
        assert_eq!(uart.getc(), None);
    }

    #[test]
    fn push_input_appends_across_calls() {
        let mut uart = Uart::new();
        uart.push_input(b"ab");
        assert_eq!(uart.getc(), Some(b'a'));
        uart.push_input(b"cd");
        uart.push_input(b"");
        assert_eq!(uart.getc(), Some(b'b'));
        assert_eq!(uart.getc(), Some(b'c'));
        assert_eq!(uart.getc(), Some(b'd'));
        assert_eq!(uart.getc(), None);
    }

    #[test]
    fn push_input_preserves_binary_bytes() {
        let mut uart = Uart::new();
        uart.push_input(&[0x00, 0xff, 0x80]);
        assert_eq!(uart.getc(), Some(0x00));
        assert_eq!(uart.getc(), Some(0xff));
        assert_eq!(uart.getc(), Some(0x80));
        assert_eq!(uart.getc(), None);
    }

    #[test]
    fn take_output_drains_and_leaves_empty() {
        let mut uart = Uart::new();
        uart.putc(b'x');
        uart.putc(b'y');
        assert_eq!(uart.take_output(), b"xy");
        assert!(uart.output.is_empty());
        assert!(uart.take_output().is_empty());
        // Tras drenar, la salida nueva se acumula desde cero.
        uart.putc(b'z');
        assert_eq!(uart.take_output(), b"z");
    }

    #[test]
    fn input_and_output_are_independent() {
        let mut uart = Uart::new();
        uart.push_input(b"in");
        uart.putc(b'o');
        // Drenar la salida no consume la entrada.
        assert_eq!(uart.take_output(), b"o");
        assert_eq!(uart.getc(), Some(b'i'));
        // Consumir la entrada no toca la salida.
        uart.putc(b'p');
        assert_eq!(uart.getc(), Some(b'n'));
        assert_eq!(uart.output, b"p");
    }

    #[test]
    fn handles_large_input_and_output() {
        let mut uart = Uart::new();
        let data: Vec<u8> = (0..=255u8).cycle().take(10_000).collect();
        uart.push_input(&data);
        for &expected in &data {
            assert_eq!(uart.getc(), Some(expected));
        }
        assert_eq!(uart.getc(), None);

        for &b in &data {
            uart.putc(b);
        }
        assert_eq!(uart.take_output(), data);
    }
}
