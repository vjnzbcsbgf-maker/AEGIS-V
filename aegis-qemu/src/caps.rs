//! Tabla de capacidades (capabilities) de memoria.
//!
//! Una capacidad autoriza acceso de lectura y/o escritura a un rango
//! `[base, base + len)` de direcciones guest. El guest nunca ve la
//! capacidad en sí: solo recibe un *handle* opaco de 64 bits.
//!
//! # Handles y anti-ABA
//!
//! El handle codifica `(generación << 32) | (slot + 1)`:
//!
//! - El `+ 1` hace que el handle `0` sea siempre inválido (centinela).
//! - La generación empieza en 1 y se incrementa **al revocar**. El slot
//!   puede reutilizarse para una capacidad nueva (free-list, O(1)), pero
//!   el handle nuevo lleva otra generación, así que un handle revocado
//!   jamás vuelve a ser válido aunque el slot se recicle con el mismo
//!   rango y permisos (problema ABA resuelto).
//! - Si la generación llegara a `u32::MAX`, el slot se retira para
//!   siempre en vez de envolver a un valor ya usado: ningún handle
//!   emitido en el pasado puede resucitar.
//! - Revocar un handle viejo/forjado es un no-op: en particular, revocar
//!   dos veces no revoca la capacidad nueva que ocupó el slot.
//!
//! # Coste
//!
//! `check`, `issue` y `revoke` son O(1): indexación directa en el vector
//! de slots, sin hash ni escaneo. `revoke_all` es O(n) sobre los slots.
//!
//! # Rangos límite
//!
//! La comprobación usa offsets respecto a `base` y verifica que el
//! último byte accedido no envuelva `u64`, así que una capacidad puede
//! llegar exactamente hasta el final del espacio de direcciones
//! (`base + len == 2^64`) sin conceder acceso envuelto al principio.
//! Un acceso de longitud 0 se concede si hay permiso y `addr` está en
//! `[base, base + len]` (rango vacío válido, como en los slices de Rust);
//! una capacidad de longitud 0 no concede ningún acceso de longitud > 0.

/// Un slot de la tabla. `generation == 0` marca un slot retirado
/// (generación agotada): nunca se reutiliza y ningún handle lo nombra,
/// porque las generaciones emitidas empiezan en 1.
#[derive(Debug)]
struct Slot {
    base: u64,
    len: u64,
    read: bool,
    write: bool,
    generation: u32,
    active: bool,
}

/// Tabla de capacidades. Ver la documentación del módulo.
#[derive(Debug)]
pub struct CapabilityTable {
    slots: Vec<Slot>,
    /// Índices de slots inactivos reutilizables (pila LIFO).
    free: Vec<u32>,
}

impl Default for CapabilityTable {
    fn default() -> Self {
        Self::new()
    }
}

impl CapabilityTable {
    pub fn new() -> Self {
        CapabilityTable {
            slots: Vec::new(),
            free: Vec::new(),
        }
    }

    /// Emite una capacidad sobre `[base, base + len)` y devuelve su
    /// handle (nunca 0, nunca igual a un handle emitido antes).
    ///
    /// Siempre emite un handle fresco, incluso para rangos degenerados
    /// (`len == 0`, sin permisos, o que se salen del espacio `u64`):
    /// `check` simplemente no concederá accesos que se salgan del rango
    /// real. La única excepción es agotar el espacio de slots
    /// (2^32 - 1 capacidades vivas e históricas no retiradas), en cuyo
    /// caso devuelve el handle inválido 0 en vez de reutilizar uno.
    #[must_use]
    pub fn issue(&mut self, base: u64, len: u64, read: bool, write: bool) -> u64 {
        let index = match self.free.pop() {
            Some(index) => index,
            None => {
                // El campo bajo del handle es `index + 1` en 32 bits.
                if self.slots.len() >= u32::MAX as usize {
                    return 0;
                }
                self.slots.push(Slot {
                    base: 0,
                    len: 0,
                    read: false,
                    write: false,
                    generation: 1,
                    active: false,
                });
                (self.slots.len() - 1) as u32
            }
        };
        let slot = &mut self.slots[index as usize];
        debug_assert!(!slot.active && slot.generation != 0);
        slot.base = base;
        slot.len = len;
        slot.read = read;
        slot.write = write;
        slot.active = true;
        encode(index, slot.generation)
    }

    /// ¿Autoriza `handle` un acceso de `len` bytes en `addr`?
    /// `write == true` exige permiso de escritura; `false`, de lectura.
    ///
    /// O(1) e `#[inline]`: pensado para el camino caliente de
    /// load/store. Falla cerrado ante handles forjados, revocados, de
    /// otra generación, sin permiso o fuera de rango.
    #[inline]
    #[must_use]
    pub fn check(&self, handle: u64, addr: u64, len: u64, write: bool) -> bool {
        let Some((index, generation)) = decode(handle) else {
            return false;
        };
        let Some(slot) = self.slots.get(index as usize) else {
            return false;
        };
        if !slot.active || slot.generation != generation {
            return false;
        }
        if write {
            if !slot.write {
                return false;
            }
        } else if !slot.read {
            return false;
        }
        // Offset dentro de la capacidad; `offset == slot.len` solo
        // puede pasar con un acceso de longitud 0 en el extremo.
        let Some(offset) = addr.checked_sub(slot.base) else {
            return false;
        };
        if offset > slot.len || len > slot.len - offset {
            return false;
        }
        // El último byte no debe envolver el espacio de direcciones
        // (una capacidad puede extenderse más allá de u64::MAX en
        // teoría; el acceso real no).
        if len > 0 && addr.checked_add(len - 1).is_none() {
            return false;
        }
        true
    }

    /// Revoca la capacidad de `handle`. Su handle queda inválido para
    /// siempre, aunque el slot se reutilice. Revocar un handle ya
    /// revocado, forjado o 0 es un no-op (y no afecta a la capacidad
    /// que haya ocupado el slot después).
    pub fn revoke(&mut self, handle: u64) {
        let Some((index, generation)) = decode(handle) else {
            return;
        };
        let Some(slot) = self.slots.get_mut(index as usize) else {
            return;
        };
        if !slot.active || slot.generation != generation {
            return;
        }
        slot.active = false;
        slot.read = false;
        slot.write = false;
        slot.len = 0;
        if slot.generation == u32::MAX {
            // Retirar el slot: envolver resucitaría handles antiguos.
            slot.generation = 0;
        } else {
            slot.generation += 1;
            self.free.push(index);
        }
    }

    /// Revoca todas las capacidades vivas. Todos los handles emitidos
    /// hasta ahora quedan inválidos para siempre; las capacidades que
    /// se emitan después llevan generaciones nuevas.
    pub fn revoke_all(&mut self) {
        self.free.clear();
        for (index, slot) in self.slots.iter_mut().enumerate() {
            if slot.active {
                slot.active = false;
                slot.read = false;
                slot.write = false;
                slot.len = 0;
                if slot.generation == u32::MAX {
                    slot.generation = 0;
                } else {
                    slot.generation += 1;
                }
            }
            if slot.generation != 0 {
                self.free.push(index as u32);
            }
        }
    }
}

/// Handle = `(generación << 32) | (slot + 1)`; nunca 0 porque la
/// generación emitida es >= 1 y el campo bajo es >= 1.
#[inline]
fn encode(index: u32, generation: u32) -> u64 {
    ((generation as u64) << 32) | (index as u64 + 1)
}

/// Inverso de `encode`; `None` para el centinela 0 y generaciones 0,
/// que nunca se emiten.
#[inline]
fn decode(handle: u64) -> Option<(u32, u32)> {
    let low = handle as u32;
    let generation = (handle >> 32) as u32;
    if low == 0 || generation == 0 {
        return None;
    }
    Some((low - 1, generation))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn issue_y_check_basico() {
        let mut t = CapabilityTable::new();
        let h = t.issue(0x1000, 0x100, true, true);
        assert_ne!(h, 0);
        assert!(t.check(h, 0x1000, 8, false));
        assert!(t.check(h, 0x1000, 8, true));
        assert!(t.check(h, 0x10f8, 8, false)); // último tramo exacto
        assert!(t.check(h, 0x1000, 0x100, false)); // rango entero
    }

    #[test]
    fn permisos_lectura_escritura() {
        let mut t = CapabilityTable::new();
        let ro = t.issue(0, 64, true, false);
        let wo = t.issue(0, 64, false, true);
        let rw = t.issue(0, 64, true, true);
        let nada = t.issue(0, 64, false, false);
        assert!(t.check(ro, 0, 1, false));
        assert!(!t.check(ro, 0, 1, true));
        assert!(!t.check(wo, 0, 1, false));
        assert!(t.check(wo, 0, 1, true));
        assert!(t.check(rw, 0, 1, false) && t.check(rw, 0, 1, true));
        assert!(!t.check(nada, 0, 1, false) && !t.check(nada, 0, 1, true));
    }

    #[test]
    fn fuera_de_rango() {
        let mut t = CapabilityTable::new();
        let h = t.issue(0x1000, 0x100, true, true);
        assert!(!t.check(h, 0x0fff, 1, false)); // antes de base
        assert!(!t.check(h, 0x0ff8, 8, false)); // empieza antes
        assert!(!t.check(h, 0x1100, 1, false)); // justo tras el final
        assert!(!t.check(h, 0x10f9, 8, false)); // cruza el final
        assert!(!t.check(h, 0x1000, 0x101, false)); // más que la capacidad
        assert!(!t.check(h, u64::MAX, 1, false));
        assert!(!t.check(h, 0, 1, false));
    }

    #[test]
    fn longitud_cero() {
        let mut t = CapabilityTable::new();
        let h = t.issue(0x1000, 0x100, true, false);
        assert!(t.check(h, 0x1000, 0, false));
        assert!(t.check(h, 0x1100, 0, false)); // extremo final incluido
        assert!(!t.check(h, 0x1101, 0, false));
        assert!(!t.check(h, 0x0fff, 0, false));
        assert!(!t.check(h, 0x1000, 0, true)); // sin permiso de escritura

        let vacia = t.issue(0x2000, 0, true, true);
        assert_ne!(vacia, 0);
        assert!(!t.check(vacia, 0x2000, 1, false));
        assert!(t.check(vacia, 0x2000, 0, false));
    }

    #[test]
    fn handles_forjados() {
        let mut t = CapabilityTable::new();
        let h = t.issue(0, 64, true, true);
        assert!(!t.check(0, 0, 1, false)); // centinela
        assert!(!t.check(h ^ (1 << 32), 0, 1, false)); // otra generación
        assert!(!t.check(h & 0xffff_ffff, 0, 1, false)); // generación 0
        assert!(!t.check(h + 1, 0, 1, false)); // slot inexistente
        assert!(!t.check(u64::MAX, 0, 1, false));
        // Revocar forjados no toca la capacidad real.
        t.revoke(0);
        t.revoke(h ^ (1 << 32));
        t.revoke(u64::MAX);
        assert!(t.check(h, 0, 1, false));
    }

    #[test]
    fn revocacion() {
        let mut t = CapabilityTable::new();
        let a = t.issue(0, 64, true, true);
        let b = t.issue(64, 64, true, true);
        t.revoke(a);
        assert!(!t.check(a, 0, 1, false));
        assert!(!t.check(a, 0, 0, false));
        assert!(t.check(b, 64, 1, false)); // la otra no se entera
        t.revoke(a); // doble revocación: no-op, sin pánico
        assert!(t.check(b, 64, 1, false));
    }

    #[test]
    fn aba_slot_reutilizado_handle_no() {
        let mut t = CapabilityTable::new();
        let viejo = t.issue(0x1000, 0x100, true, true);
        t.revoke(viejo);
        // Mismo rango y permisos: el slot se reutiliza (free-list LIFO)…
        let nuevo = t.issue(0x1000, 0x100, true, true);
        assert_eq!(viejo as u32, nuevo as u32, "mismo slot");
        // …pero el handle es otro y el viejo sigue muerto.
        assert_ne!(viejo, nuevo);
        assert!(!t.check(viejo, 0x1000, 8, false));
        assert!(t.check(nuevo, 0x1000, 8, false));
        // Revocar el handle viejo no revoca al nuevo ocupante.
        t.revoke(viejo);
        assert!(t.check(nuevo, 0x1000, 8, false));
        t.revoke(nuevo);
        assert!(!t.check(nuevo, 0x1000, 8, false));
    }

    #[test]
    fn aba_muchos_ciclos_sin_repetir_handle() {
        let mut t = CapabilityTable::new();
        let mut emitidos = HashSet::new();
        let mut muertos = Vec::new();
        for _ in 0..1000 {
            let h = t.issue(0, 64, true, true);
            assert!(emitidos.insert(h), "handle repetido: {h:#x}");
            assert!(t.check(h, 0, 8, true));
            t.revoke(h);
            assert!(!t.check(h, 0, 8, true));
            muertos.push(h);
        }
        // Ningún handle histórico resucita al final.
        let vivo = t.issue(0, 64, true, true);
        for h in muertos {
            assert!(!t.check(h, 0, 8, true));
            t.revoke(h); // tampoco puede matar al vivo
        }
        assert!(t.check(vivo, 0, 8, true));
    }

    #[test]
    fn revoke_all_invalida_todo_y_no_resucita() {
        let mut t = CapabilityTable::new();
        let a = t.issue(0, 64, true, true);
        let b = t.issue(64, 64, true, false);
        let c = t.issue(128, 64, false, true);
        t.revoke(b); // uno ya revocado antes del barrido
        t.revoke_all();
        assert!(!t.check(a, 0, 1, false));
        assert!(!t.check(b, 64, 1, false));
        assert!(!t.check(c, 128, 1, true));
        t.revoke_all(); // idempotente

        // Reemitir los mismos rangos da handles nuevos; los viejos
        // siguen muertos y revocarlos no afecta a los nuevos.
        let a2 = t.issue(0, 64, true, true);
        let b2 = t.issue(64, 64, true, false);
        let c2 = t.issue(128, 64, false, true);
        for (viejo, nuevo) in [(a, a2), (b, b2), (c, c2)] {
            assert_ne!(viejo, nuevo);
        }
        assert!(t.check(a2, 0, 1, true));
        assert!(t.check(b2, 64, 1, false));
        assert!(t.check(c2, 128, 1, true));
        t.revoke(a);
        t.revoke(b);
        t.revoke(c);
        assert!(t.check(a2, 0, 1, true));
        assert!(t.check(b2, 64, 1, false));
        assert!(t.check(c2, 128, 1, true));
    }

    #[test]
    fn capacidades_solapadas_independientes() {
        let mut t = CapabilityTable::new();
        let amplia = t.issue(0, 1024, true, false);
        let estrecha = t.issue(512, 16, true, true);
        assert_ne!(amplia, estrecha);
        t.revoke(estrecha);
        assert!(t.check(amplia, 512, 16, false));
        assert!(!t.check(estrecha, 512, 16, true));
    }

    #[test]
    fn borde_superior_del_espacio_de_direcciones() {
        let mut t = CapabilityTable::new();
        // Capacidad que llega exactamente a 2^64.
        let h = t.issue(u64::MAX - 7, 8, true, true);
        assert!(t.check(h, u64::MAX - 7, 8, false));
        assert!(t.check(h, u64::MAX, 1, false));
        assert!(!t.check(h, u64::MAX, 2, false)); // envolvería a 0
        assert!(!t.check(h, u64::MAX - 7, 9, false));

        // Capacidad que en teoría se sale del espacio u64: concede lo
        // que existe, nunca acceso envuelto al principio.
        let enorme = t.issue(u64::MAX - 10, 100, true, true);
        assert!(t.check(enorme, u64::MAX - 7, 8, false));
        assert!(t.check(enorme, u64::MAX, 1, false));
        assert!(!t.check(enorme, u64::MAX - 5, 10, false));
        assert!(!t.check(enorme, 0, 1, false));

        // Acceso cuya longitud envuelve u64.
        let todo = t.issue(0, u64::MAX, true, true);
        assert!(t.check(todo, 0, u64::MAX, false));
        assert!(!t.check(todo, 1, u64::MAX, false));
        assert!(!t.check(todo, u64::MAX, 1, false)); // fuera: len = MAX
    }

    #[test]
    fn generacion_agotada_retira_el_slot() {
        let mut t = CapabilityTable::new();
        let h = t.issue(0, 64, true, true);
        // Forzar la generación al máximo, como tras 2^32 revocaciones.
        t.slots[0].generation = u32::MAX;
        let ultimo = encode(0, u32::MAX);
        assert!(t.check(ultimo, 0, 1, false));
        t.revoke(ultimo);
        // El slot no vuelve a la free-list: el siguiente issue usa otro.
        assert!(t.free.is_empty());
        let nuevo = t.issue(0, 64, true, true);
        assert_ne!(nuevo as u32, ultimo as u32);
        assert!(!t.check(ultimo, 0, 1, false));
        assert!(!t.check(h, 0, 1, false));
        assert!(t.check(nuevo, 0, 1, false));
    }

    #[test]
    fn generacion_agotada_en_revoke_all() {
        let mut t = CapabilityTable::new();
        let _ = t.issue(0, 64, true, true);
        let b = t.issue(64, 64, true, true);
        t.slots[0].generation = u32::MAX;
        t.revoke_all();
        // Solo el slot 1 vuelve a la free-list.
        assert_eq!(t.free, vec![1]);
        assert!(!t.check(encode(0, u32::MAX), 0, 1, false));
        assert!(!t.check(b, 64, 1, false));
        let nuevo = t.issue(0, 64, true, true);
        assert_eq!(nuevo as u32, b as u32, "reutiliza el slot 1");
        assert_ne!(nuevo, b);
    }

    #[test]
    fn handles_simultaneos_distintos_y_no_cero() {
        let mut t = CapabilityTable::new();
        let mut vistos = HashSet::new();
        for i in 0..256u64 {
            let h = t.issue(i * 64, 64, true, true);
            assert_ne!(h, 0);
            assert!(vistos.insert(h));
            assert!(t.check(h, i * 64, 64, true));
        }
    }
}
