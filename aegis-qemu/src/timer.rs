//! Timer del guest: contador monótono de ticks.
//!
//! Contrato (SPEC.md): `Timer { pub ticks: u64 }`, `new()`, `tick(n)`,
//! `read() -> u64`.
//!
//! Quién avanza el tiempo: el intérprete/integrador. Se espera que llame a
//! `devices.timer.tick(1)` por instrucción ejecutada (o por paso), de modo
//! que el ecall `ticks` (4) devuelva un valor creciente. `Devices::ecall`
//! por sí solo NO avanza el timer.

/// Contador de ticks del guest. Empieza en 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timer {
    pub ticks: u64,
}

impl Timer {
    pub fn new() -> Self {
        Self { ticks: 0 }
    }

    /// Avanza el contador en `n` ticks.
    ///
    /// Saturante: al llegar a `u64::MAX` se queda ahí en vez de desbordar
    /// (panic en debug / wrap en release). Un guest que lea `ticks` nunca
    /// verá el tiempo ir hacia atrás.
    pub fn tick(&mut self, n: u64) {
        self.ticks = self.ticks.saturating_add(n);
    }

    /// Valor actual del contador (lo que devuelve el ecall 4 en r10).
    pub fn read(&self) -> u64 {
        self.ticks
    }

    /// Vuelve a 0 (p. ej. al reiniciar la VM sin recrear los dispositivos).
    pub fn reset(&mut self) {
        self.ticks = 0;
    }
}

impl Default for Timer {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_starts_at_zero() {
        let t = Timer::new();
        assert_eq!(t.ticks, 0);
        assert_eq!(t.read(), 0);
        assert_eq!(Timer::default().read(), 0);
    }

    #[test]
    fn tick_accumulates() {
        let mut t = Timer::new();
        t.tick(1);
        t.tick(1);
        t.tick(40);
        assert_eq!(t.read(), 42);
        assert_eq!(t.ticks, 42);
    }

    #[test]
    fn tick_zero_is_noop() {
        let mut t = Timer::new();
        t.tick(7);
        t.tick(0);
        assert_eq!(t.read(), 7);
    }

    #[test]
    fn tick_saturates_instead_of_overflowing() {
        let mut t = Timer {
            ticks: u64::MAX - 1,
        };
        t.tick(10);
        assert_eq!(t.read(), u64::MAX);
        t.tick(1);
        assert_eq!(t.read(), u64::MAX);
    }

    #[test]
    fn reset_returns_to_zero() {
        let mut t = Timer::new();
        t.tick(123);
        t.reset();
        assert_eq!(t.read(), 0);
    }
}
