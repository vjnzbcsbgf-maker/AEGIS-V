//! Snapshot / plantilla pre-verificada: lanzamiento rápido sin re-verificar.
//!
//! # Qué es esto
//!
//! [`VerifiedProgram`] es un *token*: su único constructor verifica el
//! programa una vez (vía [`crate::verifier::verify`]) y guarda las palabras
//! junto a su forma decodificada. Sus campos son privados y no existe
//! constructor `unchecked`, así que en código seguro nadie puede fabricar un
//! token para un programa no verificado, ni mutar las palabras tras verificar
//! (los accesores devuelven slices de solo lectura).
//!
//! [`VmTemplate`] añade a ese token la imagen mínima de memoria guest
//! (programa en little-endian en el offset 0, ceros en el resto, más datos
//! iniciales opcionales fuera de la región del programa). De la plantilla se
//! lanzan VMs listas para ejecutar con `pc = 0`, registros a cero y
//! dispositivos frescos, **sin volver a verificar ni decodificar**.
//!
//! # Definiciones honestas de coste (meta: < 500 ns en Uno Q)
//!
//! Hay tres rutas distintas y no deben mezclarse al medir:
//!
//! 1. **Lanzamiento frío completo** (fuera de esta ruta rápida): verificar y
//!    decodificar todas las palabras — O(nº de instrucciones) —, construir la
//!    plantilla y su imagen de memoria. Eso ocurre una sola vez en
//!    [`VerifiedProgram::new`] / [`VmTemplate::new`], no por lanzamiento.
//! 2. **[`VmTemplate::clone_launch`]** (VM nueva cada vez). Incluye: dos
//!    asignaciones (clon de la imagen de memoria de `mem_bytes` y copia del
//!    `Vec<Word>` del programa), la copia de ambos buffers, poner a cero los
//!    32 registros, `pc = steps = 0` y dispositivos frescos (UART vacía,
//!    timer a 0). Excluye: verificación, decodificación, construcción de la
//!    plantilla, emisión de capabilities (no se emite ninguna), ejecución
//!    (ni siquiera el primer `halt`), compilación JIT, E/S, arranque de
//!    proceso/hilo y el calentamiento del asignador (primeras páginas,
//!    fallos de página). Su coste es O(`mem_bytes` + tamaño del programa) y
//!    en la práctica lo dominan los dos `malloc`; que baje de 500 ns en el
//!    Uno Q depende del asignador y **no se afirma hasta medirlo allí**.
//! 3. **Ruta de pool / reset** ([`VmPool`], [`VmTemplate::reset_vm`],
//!    [`VmTemplate::reset_launched`]): reutiliza los buffers ya asignados de
//!    una VM anterior. En régimen estacionario (mismos tamaños) incluye solo
//!    copiar la plantilla sobre la memoria existente, copiar las palabras,
//!    cero en registros, scrub de la UART, `revoke_all` de capabilities y un
//!    incremento atómico de generación; excluye asignación, verificación,
//!    decodificación y ejecución. Esta es la ruta diseñada para la meta de
//!    < 500 ns con memoria mínima (p. ej. 128 B): el trabajo restante es unas
//!    pocas copias pequeñas. Aun así es una expectativa de diseño, no una
//!    medición: hay que medirla en el Uno Q.
//!
//! Ojo con la contabilidad del pool: el reset se paga en
//! [`VmPool::release`], así que [`VmPool::acquire`] por sí solo es casi
//! gratis. Medir solo `acquire` subestima el ciclo; lo honesto es medir
//! `acquire + release` o directamente `reset_*`.
//!
//! No hay copy-on-write ni memoria compartida entre VMs (sin dependencias ni
//! `mmap` no se puede hacer en Rust seguro): cada VM lanzada posee su propio
//! buffer. El pool reutiliza buffers solo secuencialmente — la propiedad
//! (`&mut`/move) impide que dos VMs vivas compartan memoria. El coste crece
//! linealmente con `mem_bytes`; la plantilla no abarata memorias grandes.
//!
//! # Seguridad del reset y capabilities
//!
//! [`VmTemplate::clone_launch_isolated`] devuelve una [`LaunchedVm`] con una
//! [`CapabilityTable`] **vacía** y una generación nueva. Las capabilities que
//! se emitan después se entregan como [`CapToken`] ligado a
//! `(program_id, generación, handle)`. El reset revoca todas las capabilities
//! y avanza la generación, de modo que un token del inquilino anterior sigue
//! siendo inválido aunque la tabla reutilice el mismo `handle` numérico para
//! una capability nueva: la comprobación exige que la generación coincida
//! antes de consultar la tabla. El reset de una VM con una plantilla de otro
//! programa falla sin tocar su generación (para no poder colisionar con una
//! generación futura de la plantilla correcta), pero igualmente revoca sus
//! capabilities y limpia registros/memoria/UART.
//!
//! Límites honestos:
//! - La garantía del token vale en el instante del lanzamiento. `Vm` expone
//!   campos públicos (`program`, `mem`, `regs`…): mutarlos después queda
//!   fuera de la garantía; el reset restaura el estado de la plantilla.
//! - Verificado ≠ sin faults ni terminante: loads fuera de rango, división
//!   por cero o bucles infinitos siguen siendo posibles en ejecución.
//! - El scrub del reset es aislamiento lógico, no borrado forense: sobrescribe
//!   memoria guest, programa, registros y la salida UART antes de liberarla,
//!   pero la entrada UART (privada, sin API de borrado) solo se descarta, y
//!   no puede garantizar nada sobre copias en registros de CPU, cachés o
//!   asignaciones ya liberadas.
//! - La forma decodificada no se copia por lanzamiento (el `Vm` de
//!   `interp.rs` no la almacena); queda en la plantilla accesible vía
//!   [`VmTemplate::decoded`] para rutas que ejecuten desde ella directamente.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::caps::CapabilityTable;
use crate::devices::Devices;
use crate::interp::Vm;
use crate::isa::{Decoded, Word};
use crate::memory::GuestMemory;
use crate::verifier::{verify, VerifyError};

/// Contador global de identidad de programa verificado. Empieza en 1 para que
/// el 0 nunca sea un id válido.
static NEXT_PROGRAM_ID: AtomicU64 = AtomicU64::new(1);

fn next_program_id() -> u64 {
    // Relaxed basta: solo se necesita unicidad, no ordenación con otros datos.
    let mut id = NEXT_PROGRAM_ID.fetch_add(1, Ordering::Relaxed);
    if id == 0 {
        // Solo tras 2^64 programas; el 0 está reservado como "sin programa".
        id = NEXT_PROGRAM_ID.fetch_add(1, Ordering::Relaxed);
    }
    id
}

/// Programa verificado una única vez. Token opaco: sin constructor sin
/// verificar y sin acceso mutable a las palabras.
pub struct VerifiedProgram {
    id: u64,
    words: Vec<Word>,
    decoded: Vec<Decoded>,
}

impl VerifiedProgram {
    /// Verifica `words` (decodificando cada instrucción) y, si pasa, crea el
    /// token. Este es el coste frío que la ruta rápida paga una sola vez.
    pub fn new(words: Vec<Word>) -> Result<Self, VerifyError> {
        let decoded = verify(&words)?;
        Ok(Self {
            id: next_program_id(),
            words,
            decoded,
        })
    }

    /// Como [`VerifiedProgram::new`] pero copiando desde un slice.
    pub fn from_slice(words: &[Word]) -> Result<Self, VerifyError> {
        Self::new(words.to_vec())
    }

    /// Identidad única de este token (distingue dos verificaciones del mismo
    /// bytecode: son programas distintos a efectos de capabilities).
    #[inline]
    pub fn id(&self) -> u64 {
        self.id
    }

    #[inline]
    pub fn words(&self) -> &[Word] {
        &self.words
    }

    /// Forma decodificada producida durante la verificación. No se copia en
    /// cada lanzamiento; el intérprete estándar re-decodifica al ejecutar.
    #[inline]
    pub fn decoded(&self) -> &[Decoded] {
        &self.decoded
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.words.len()
    }

    /// Siempre `false`: el verificador rechaza programas vacíos. Existe por
    /// convención junto a [`VerifiedProgram::len`].
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    /// Bytes que ocupa el programa en la imagen de memoria guest.
    #[inline]
    pub fn byte_len(&self) -> usize {
        self.words.len() * 4
    }
}

/// Error al construir una plantilla.
pub enum TemplateError {
    /// El programa no pasó la verificación.
    Verify(VerifyError),
    /// `mem_bytes` no alcanza para contener el programa en el offset 0.
    MemoryTooSmall { needed: usize, given: usize },
    /// Datos iniciales fuera de la memoria o solapando la región del programa.
    InitialDataOutOfBounds {
        offset: usize,
        len: usize,
        mem_bytes: usize,
    },
}

impl fmt::Debug for TemplateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Manual: no se exige `Debug` a `VerifyError`.
        match self {
            TemplateError::Verify(e) => match e {
                VerifyError::Empty => write!(f, "Verify(Empty)"),
                VerifyError::Decode { index } => write!(f, "Verify(Decode {{ index: {index} }})"),
                VerifyError::UnusedFields { index } => {
                    write!(f, "Verify(UnusedFields {{ index: {index} }})")
                }
                VerifyError::BranchOutOfBounds { index, target } => {
                    write!(
                        f,
                        "Verify(BranchOutOfBounds {{ index: {index}, target: {target} }})"
                    )
                }
            },
            TemplateError::MemoryTooSmall { needed, given } => {
                write!(f, "MemoryTooSmall {{ needed: {needed}, given: {given} }}")
            }
            TemplateError::InitialDataOutOfBounds {
                offset,
                len,
                mem_bytes,
            } => write!(
                f,
                "InitialDataOutOfBounds {{ offset: {offset}, len: {len}, mem_bytes: {mem_bytes} }}"
            ),
        }
    }
}

impl fmt::Display for TemplateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TemplateError::Verify(e) => match e {
                VerifyError::Empty => write!(f, "programa vacío"),
                VerifyError::Decode { index } => {
                    write!(f, "instrucción {index} no decodificable")
                }
                VerifyError::UnusedFields { index } => {
                    write!(f, "instrucción {index} con campos no usados no nulos")
                }
                VerifyError::BranchOutOfBounds { index, target } => {
                    write!(f, "salto en {index} fuera de rango (destino {target})")
                }
            },
            TemplateError::MemoryTooSmall { needed, given } => write!(
                f,
                "memoria guest demasiado pequeña: hacen falta {needed} B, hay {given} B"
            ),
            TemplateError::InitialDataOutOfBounds {
                offset,
                len,
                mem_bytes,
            } => write!(
                f,
                "datos iniciales [{offset}, {}) fuera de la memoria de {mem_bytes} B o sobre el programa",
                offset.saturating_add(*len)
            ),
        }
    }
}

impl std::error::Error for TemplateError {}

/// Error al resetear una [`LaunchedVm`] con una plantilla ajena.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetError {
    /// La VM se lanzó desde otro programa. Aun así quedó revocada y limpia.
    WrongProgram {
        vm_program: u64,
        template_program: u64,
    },
}

impl fmt::Display for ResetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ResetError::WrongProgram {
                vm_program,
                template_program,
            } => write!(
                f,
                "la VM es del programa {vm_program}, la plantilla del {template_program}"
            ),
        }
    }
}

impl std::error::Error for ResetError {}

/// Token de capability ligado a una generación concreta de una VM lanzada.
/// Un token de una generación anterior nunca vuelve a ser válido tras un
/// reset, aunque el `handle` interno se reutilice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CapToken {
    program_id: u64,
    generation: u64,
    handle: u64,
}

impl CapToken {
    #[inline]
    pub fn program_id(&self) -> u64 {
        self.program_id
    }

    #[inline]
    pub fn generation(&self) -> u64 {
        self.generation
    }
}

/// VM lanzada desde una plantilla, con tabla de capabilities propia y
/// generación. La tabla nace vacía: ninguna capability existe al lanzar.
pub struct LaunchedVm {
    /// La VM lista para ejecutar (`pc = 0`, registros a cero).
    pub vm: Vm,
    caps: CapabilityTable,
    program_id: u64,
    generation: u64,
    /// Generación agotada (solo tras 2^64 resets): no acepta capabilities y
    /// el pool la descarta en vez de reutilizarla.
    retired: bool,
}

impl LaunchedVm {
    #[inline]
    pub fn program_id(&self) -> u64 {
        self.program_id
    }

    #[inline]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Emite una capability y devuelve su token ligado a la generación
    /// actual. Tras un reset, este token deja de validar para siempre.
    pub fn issue_cap(&mut self, base: u64, len: u64, read: bool, write: bool) -> CapToken {
        let handle = self.caps.issue(base, len, read, write);
        CapToken {
            program_id: self.program_id,
            generation: self.generation,
            handle,
        }
    }

    /// Comprueba un token: primero programa y generación (un token viejo
    /// muere aquí aunque su handle haya sido reutilizado), después la tabla.
    #[inline]
    pub fn check_cap(&self, token: CapToken, addr: u64, len: u64, write: bool) -> bool {
        !self.retired
            && token.program_id == self.program_id
            && token.generation == self.generation
            && self.caps.check(token.handle, addr, len, write)
    }

    /// Revoca la capability de un token de la generación actual.
    /// Devuelve `false` si el token es de otro programa/generación.
    pub fn revoke_cap(&mut self, token: CapToken) -> bool {
        if token.program_id != self.program_id || token.generation != self.generation {
            return false;
        }
        self.caps.revoke(token.handle);
        true
    }
}

/// Plantilla de lanzamiento: programa verificado + imagen mínima de memoria.
/// Los registros de entrada son siempre cero y `pc = 0`; no hay snapshot de
/// registros arbitrarios.
pub struct VmTemplate {
    program: VerifiedProgram,
    /// Imagen guest completa: programa LE en 0, datos iniciales, ceros.
    mem_image: Vec<u8>,
    next_generation: AtomicU64,
}

impl VmTemplate {
    /// Construye la plantilla (coste frío, una vez). Exige que el programa
    /// quepa en `mem_bytes`, porque la imagen lo copia en el offset 0 igual
    /// que `Vm::new`.
    pub fn new(program: VerifiedProgram, mem_bytes: usize) -> Result<Self, TemplateError> {
        let needed = program.byte_len();
        if mem_bytes < needed {
            return Err(TemplateError::MemoryTooSmall {
                needed,
                given: mem_bytes,
            });
        }
        let mut mem_image = vec![0u8; mem_bytes];
        for (i, word) in program.words().iter().enumerate() {
            mem_image[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
        }
        Ok(Self {
            program,
            mem_image,
            next_generation: AtomicU64::new(1),
        })
    }

    /// Atajo frío completo: verifica `words` y construye la plantilla.
    pub fn from_words(words: Vec<Word>, mem_bytes: usize) -> Result<Self, TemplateError> {
        let program = VerifiedProgram::new(words).map_err(TemplateError::Verify)?;
        Self::new(program, mem_bytes)
    }

    /// Añade datos iniciales a la imagen (snapshot de datos). No puede
    /// solapar la región del programa `[0, byte_len)` ni salir de la
    /// memoria, para que la imagen y el `Vec<Word>` nunca diverjan.
    pub fn with_initial_data(mut self, offset: usize, data: &[u8]) -> Result<Self, TemplateError> {
        let end = offset.checked_add(data.len());
        let ok = offset >= self.program.byte_len()
            && matches!(end, Some(end) if end <= self.mem_image.len());
        if !ok {
            return Err(TemplateError::InitialDataOutOfBounds {
                offset,
                len: data.len(),
                mem_bytes: self.mem_image.len(),
            });
        }
        self.mem_image[offset..offset + data.len()].copy_from_slice(data);
        Ok(self)
    }

    #[inline]
    pub fn program(&self) -> &VerifiedProgram {
        &self.program
    }

    #[inline]
    pub fn decoded(&self) -> &[Decoded] {
        self.program.decoded()
    }

    #[inline]
    pub fn mem_bytes(&self) -> usize {
        self.mem_image.len()
    }

    /// Imagen de memoria de la plantilla, solo lectura.
    #[inline]
    pub fn memory_image(&self) -> &[u8] {
        &self.mem_image
    }

    fn fresh_generation(&self) -> u64 {
        let mut generation = self.next_generation.fetch_add(1, Ordering::Relaxed);
        if generation == 0 {
            generation = self.next_generation.fetch_add(1, Ordering::Relaxed);
        }
        generation
    }

    /// Lanza una VM nueva lista para ejecutar, sin re-verificar ni
    /// re-decodificar. Dos asignaciones (memoria + programa) y dos copias;
    /// ver la documentación del módulo para qué incluye y excluye.
    ///
    /// Esta variante no lleva tabla de capabilities: si el llamante gestiona
    /// capabilities por fuera, revocarlas al reutilizar la VM es su
    /// responsabilidad. Para eso está [`VmTemplate::clone_launch_isolated`].
    #[inline]
    pub fn clone_launch(&self) -> Vm {
        Vm {
            regs: [0; 32],
            pc: 0,
            mem: GuestMemory {
                data: self.mem_image.clone(),
            },
            devices: Devices::new(),
            program: self.program.words().to_vec(),
            steps: 0,
        }
    }

    /// Como [`VmTemplate::clone_launch`], más tabla de capabilities vacía y
    /// generación nueva (un `fetch_add` atómico relajado extra).
    #[inline]
    pub fn clone_launch_isolated(&self) -> LaunchedVm {
        LaunchedVm {
            vm: self.clone_launch(),
            caps: CapabilityTable::new(),
            program_id: self.program.id(),
            generation: self.fresh_generation(),
            retired: false,
        }
    }

    /// Restaura una VM a su estado de lanzamiento reutilizando sus buffers:
    /// en régimen estacionario no asigna. Sobrescribe toda la memoria guest
    /// y el programa (si la VM había crecido, el exceso se pone a cero antes
    /// de truncar), cero en registros/`pc`/`steps` y dispositivos frescos
    /// (UART vacía, timer a 0; ver nota en el cuerpo sobre la entrada UART).
    #[inline]
    pub fn reset_vm(&self, vm: &mut Vm) {
        vm.regs = [0; 32];
        vm.pc = 0;
        vm.steps = 0;

        if vm.mem.data.len() != self.mem_image.len() {
            // Cero antes de truncar: que la capacidad retenida no guarde
            // bytes del inquilino anterior más allá del nuevo len.
            vm.mem.data.fill(0);
            vm.mem.data.resize(self.mem_image.len(), 0);
        }
        vm.mem.data.copy_from_slice(&self.mem_image);

        let words = self.program.words();
        if vm.program.len() != words.len() {
            vm.program.fill(0);
            vm.program.resize(words.len(), 0);
        }
        vm.program.copy_from_slice(words);

        // Dispositivos frescos: la entrada UART es privada y no ofrece
        // limpieza, así que la única forma segura de que el siguiente
        // inquilino no la lea es descartar el dispositivo entero. La salida
        // sí es accesible y se pone a cero antes de liberarla. Sin E/S los
        // buffers nunca se asignaron y esto no cuesta asignaciones; si el
        // guest hizo E/S, el coste es liberar esos buffers.
        if !vm.devices.uart.output.is_empty() {
            vm.devices.uart.output.fill(0);
        }
        vm.devices = Devices::new();
    }

    /// Reset seguro de una [`LaunchedVm`]: revoca todas las capabilities,
    /// avanza la generación (los tokens viejos mueren aunque el handle se
    /// reutilice) y restaura el estado de la plantilla sin asignar en
    /// régimen estacionario.
    ///
    /// Si la VM es de otro programa devuelve [`ResetError::WrongProgram`]
    /// sin cambiar su generación, pero revocando y limpiando igualmente.
    #[inline]
    pub fn reset_launched(&self, launched: &mut LaunchedVm) -> Result<(), ResetError> {
        launched.caps.revoke_all();
        self.reset_vm(&mut launched.vm);
        if launched.program_id != self.program.id() {
            return Err(ResetError::WrongProgram {
                vm_program: launched.program_id,
                template_program: self.program.id(),
            });
        }
        if launched.generation == u64::MAX {
            // No hay generación siguiente: retirar en vez de reutilizar una.
            launched.retired = true;
        } else {
            launched.generation = self.fresh_generation();
            launched.retired = false;
        }
        Ok(())
    }

    /// Crea un pool de VMs reutilizables de esta plantilla, reteniendo como
    /// máximo `max_idle` VMs limpias entre usos (0 = no retener ninguna).
    pub fn pool(self, max_idle: usize) -> VmPool {
        VmPool {
            template: self,
            idle: Vec::new(),
            max_idle,
        }
    }
}

/// Pool/arena secuencial de VMs de una plantilla. `acquire` entrega una VM
/// limpia (nueva o reseteada al devolverla); `release` la resetea de
/// inmediato — revocando capabilities y limpiando estado en ese momento, no
/// al próximo uso — y la retiene si hay hueco.
///
/// Seguridad: una VM solo está en el pool o en manos del llamante, nunca en
/// dos sitios; no hay memoria compartida entre VMs vivas. Las VMs de otro
/// programa y las retiradas se descartan en `release`, no se reutilizan.
pub struct VmPool {
    template: VmTemplate,
    idle: Vec<LaunchedVm>,
    max_idle: usize,
}

impl VmPool {
    pub fn new(template: VmTemplate, max_idle: usize) -> Self {
        template.pool(max_idle)
    }

    #[inline]
    pub fn template(&self) -> &VmTemplate {
        &self.template
    }

    #[inline]
    pub fn idle_len(&self) -> usize {
        self.idle.len()
    }

    /// Entrega una VM limpia lista para ejecutar. Si el pool está vacío es
    /// un [`VmTemplate::clone_launch_isolated`] (con sus asignaciones); si
    /// no, es un `pop`: el coste del reset ya se pagó en `release`.
    #[inline]
    pub fn acquire(&mut self) -> LaunchedVm {
        match self.idle.pop() {
            Some(vm) => vm,
            None => self.template.clone_launch_isolated(),
        }
    }

    /// Resetea `vm` (revoca capabilities, generación nueva, estado de
    /// plantilla) y la retiene para reutilizar si es de este programa, no
    /// está retirada y hay hueco. Devuelve `true` si quedó retenida; en caso
    /// contrario la VM se descarta (ya reseteada si era de este programa).
    #[inline]
    pub fn release(&mut self, mut vm: LaunchedVm) -> bool {
        if vm.program_id != self.template.program.id() {
            // Ajena: no tocarla ni reutilizarla; se descarta tal cual.
            return false;
        }
        // El reset no puede fallar: el programa coincide.
        let _ = self.template.reset_launched(&mut vm);
        if vm.retired || self.idle.len() >= self.max_idle {
            return false;
        }
        self.idle.push(vm);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // halt
    const HALT: Word = 0xFF00_0000;
    // addi r1, r0, 5
    const ADDI_R1_5: Word = (0x05 << 24) | (1 << 19) | 5;

    fn template(mem_bytes: usize) -> VmTemplate {
        match VmTemplate::from_words(vec![ADDI_R1_5, HALT], mem_bytes) {
            Ok(t) => t,
            Err(_) => panic!("plantilla de test debe construirse"),
        }
    }

    #[test]
    fn verified_program_verifies_once_and_rejects_bad() {
        let program = VerifiedProgram::new(vec![ADDI_R1_5, HALT]);
        assert!(program.is_ok());
        let program = program.ok().unwrap();
        assert_eq!(program.len(), 2);
        assert_eq!(program.decoded().len(), 2);
        assert_eq!(program.words(), &[ADDI_R1_5, HALT]);
        assert!(!program.is_empty());

        // Opcode 0x7F no existe: el token no se crea.
        assert!(VerifiedProgram::new(vec![0x7F00_0000]).is_err());
        assert!(VerifiedProgram::new(vec![]).is_err());
    }

    #[test]
    fn template_requires_room_for_program() {
        // 2 palabras = 8 B; con 4 B no cabe.
        assert!(matches!(
            VmTemplate::from_words(vec![ADDI_R1_5, HALT], 4),
            Err(TemplateError::MemoryTooSmall {
                needed: 8,
                given: 4
            })
        ));
        assert!(VmTemplate::from_words(vec![ADDI_R1_5, HALT], 8).is_ok());
    }

    #[test]
    fn clone_launch_is_ready_and_independent() {
        let t = template(128);
        let mut a = t.clone_launch();
        let b = t.clone_launch();

        assert_eq!(a.pc, 0);
        assert_eq!(a.steps, 0);
        assert!(a.regs.iter().all(|&r| r == 0));
        assert_eq!(a.program, vec![ADDI_R1_5, HALT]);
        assert_eq!(a.mem.data.len(), 128);
        // Programa en LE en offset 0, ceros después.
        assert_eq!(&a.mem.data[0..4], &ADDI_R1_5.to_le_bytes());
        assert_eq!(&a.mem.data[4..8], &HALT.to_le_bytes());
        assert!(a.mem.data[8..].iter().all(|&x| x == 0));
        assert!(a.devices.uart.output.is_empty());
        assert_eq!(a.devices.timer.ticks, 0);

        // Mutar una VM lanzada no toca la plantilla ni a la otra VM.
        a.regs[1] = 99;
        a.mem.data[8] = 0xAA;
        a.program[0] = HALT;
        assert_eq!(b.regs[1], 0);
        assert_eq!(b.mem.data[8], 0);
        assert_eq!(t.memory_image()[8], 0);
        assert_eq!(t.clone_launch().program[0], ADDI_R1_5);
    }

    #[test]
    fn initial_data_lives_outside_program_region() {
        let t = template(64).with_initial_data(16, b"hola").ok().unwrap();
        let vm = t.clone_launch();
        assert_eq!(&vm.mem.data[16..20], b"hola");

        // Sobre el programa o fuera de rango: rechazado.
        assert!(template(64).with_initial_data(4, b"x").is_err());
        assert!(template(64).with_initial_data(63, b"xy").is_err());
        assert!(template(64).with_initial_data(usize::MAX, b"x").is_err());
    }

    #[test]
    fn reset_vm_restores_template_reusing_buffers() {
        let t = template(128);
        let mut vm = t.clone_launch();
        let mem_ptr = vm.mem.data.as_ptr();
        let prog_ptr = vm.program.as_ptr();

        vm.regs[5] = 1234;
        vm.pc = 1;
        vm.steps = 77;
        vm.mem.data[40] = 0xFF;
        vm.program[0] = HALT;
        vm.devices.uart.output.extend_from_slice(b"secreto");
        vm.devices.uart.push_input(b"entrada");
        vm.devices.timer.ticks = 999;

        t.reset_vm(&mut vm);

        assert!(vm.regs.iter().all(|&r| r == 0));
        assert_eq!(vm.pc, 0);
        assert_eq!(vm.steps, 0);
        assert_eq!(vm.mem.data, t.memory_image());
        assert_eq!(vm.program, vec![ADDI_R1_5, HALT]);
        assert!(vm.devices.uart.output.is_empty());
        assert_eq!(vm.devices.uart.getc(), None);
        assert_eq!(vm.devices.timer.ticks, 0);
        // Sin reasignar en régimen estacionario.
        assert_eq!(vm.mem.data.as_ptr(), mem_ptr);
        assert_eq!(vm.program.as_ptr(), prog_ptr);
    }

    #[test]
    fn reset_vm_shrinks_grown_buffers() {
        let t = template(32);
        let mut vm = t.clone_launch();
        vm.mem.data.resize(256, 0xEE);
        vm.program.resize(16, HALT);
        t.reset_vm(&mut vm);
        assert_eq!(vm.mem.data.len(), 32);
        assert_eq!(vm.mem.data, t.memory_image());
        assert_eq!(vm.program, vec![ADDI_R1_5, HALT]);
    }

    #[test]
    fn reset_kills_old_cap_tokens_even_if_handle_reused() {
        let t = template(128);
        let mut launched = t.clone_launch_isolated();
        let gen_before = launched.generation();

        let old = launched.issue_cap(0, 128, true, true);
        assert!(launched.check_cap(old, 0, 8, false));
        assert!(launched.check_cap(old, 120, 8, true));
        assert!(!launched.check_cap(old, 124, 8, false));

        assert!(t.reset_launched(&mut launched).is_ok());
        assert_ne!(launched.generation(), gen_before);
        // Token del inquilino anterior: muerto.
        assert!(!launched.check_cap(old, 0, 8, false));
        assert!(!launched.revoke_cap(old));

        // Aunque la tabla reutilice el mismo handle numérico para una
        // capability idéntica, el token viejo sigue sin validar.
        let new = launched.issue_cap(0, 128, true, true);
        assert!(launched.check_cap(new, 0, 8, false));
        assert!(!launched.check_cap(old, 0, 8, false));
    }

    #[test]
    fn reset_with_foreign_template_revokes_but_errors() {
        let t1 = template(128);
        let t2 = template(128); // mismo bytecode, otro token/programa
        assert_ne!(t1.program().id(), t2.program().id());

        let mut launched = t1.clone_launch_isolated();
        let token = launched.issue_cap(0, 128, true, true);
        launched.vm.regs[3] = 42;
        let gen_before = launched.generation();

        assert!(matches!(
            t2.reset_launched(&mut launched),
            Err(ResetError::WrongProgram { .. })
        ));
        // Revocada y limpia, pero generación intacta (sin colisiones futuras).
        assert!(!launched.check_cap(token, 0, 8, false));
        assert_eq!(launched.vm.regs[3], 0);
        assert_eq!(launched.generation(), gen_before);

        // La plantilla correcta sí puede resetearla después.
        assert!(t1.reset_launched(&mut launched).is_ok());
        assert_ne!(launched.generation(), gen_before);
    }

    #[test]
    fn pool_reuses_clean_vm_and_drops_foreign() {
        let mut pool = template(128).pool(1);

        let mut a = pool.acquire();
        let mem_ptr = a.vm.mem.data.as_ptr();
        let token = a.issue_cap(0, 128, true, true);
        a.vm.regs[1] = 5;
        a.vm.mem.data[9] = 0xBB;
        assert!(pool.release(a));
        assert_eq!(pool.idle_len(), 1);

        let b = pool.acquire();
        assert_eq!(pool.idle_len(), 0);
        // Mismo buffer reutilizado, estado limpio, token viejo muerto.
        assert_eq!(b.vm.mem.data.as_ptr(), mem_ptr);
        assert_eq!(b.vm.regs[1], 0);
        assert_eq!(b.vm.mem.data[9], 0);
        assert!(!b.check_cap(token, 0, 8, false));

        // Con max_idle = 1, la segunda devolución se descarta.
        let c = pool.acquire();
        assert!(pool.release(b));
        assert!(!pool.release(c));
        assert_eq!(pool.idle_len(), 1);

        // VM de otro programa: nunca entra en el pool.
        let foreign = template(128).clone_launch_isolated();
        assert!(!pool.release(foreign));
        assert_eq!(pool.idle_len(), 1);
    }

    #[test]
    fn pool_with_zero_idle_never_retains() {
        let mut pool = template(64).pool(0);
        let vm = pool.acquire();
        assert!(!pool.release(vm));
        assert_eq!(pool.idle_len(), 0);
    }

    #[test]
    fn generations_are_unique_across_launches() {
        let t = template(64);
        let a = t.clone_launch_isolated();
        let b = t.clone_launch_isolated();
        assert_ne!(a.generation(), b.generation());
        assert_eq!(a.program_id(), b.program_id());
    }
}
