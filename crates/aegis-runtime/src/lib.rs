//! Experimental MultiVM lifecycle, guest-memory model and reference
//! interpreter for the AEGIS-V64 instruction set.
//!
//! Each VM owns a separate byte buffer, register file, program counter and
//! capability table. This models separation inside one host process; it is
//! not equivalent to process, hypervisor, or hardware isolation. Guest
//! loads and stores are mediated by the VM's own memory capability, so
//! revoking that capability makes subsequent accesses trap.

use aegis_cap::{Capability, CapabilityTable, Rights};
use aegis_isa::{decode, Opcode};

/// Unique identifier assigned by the runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct VmId(u64);

impl VmId {
    pub fn get(self) -> u64 {
        self.0
    }
}

/// Runtime configuration for one guest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VmConfig {
    pub memory_bytes: usize,
}

/// Errors returned by the VM manager and by host-side VM operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VmError {
    ZeroMemory,
    MemoryLimitExceeded,
    UnknownVm,
    AddressOutOfBounds,
    RegisterOutOfRange,
    ProgramTooLarge,
}

/// A guest execution fault. When a trap is returned, the program counter
/// still points at the faulting instruction and the VM is not halted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trap {
    Decode(aegis_isa::DecodeError),
    PcOutOfBounds,
    DivisionByZero,
    MemoryFault,
    CapabilityFault,
}

/// Result of executing a single instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepOutcome {
    Executed,
    Halted,
}

/// Result of running a VM for a bounded number of steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunOutcome {
    Halted { steps: usize },
    StepLimitReached { steps: usize },
}

/// One VM's private prototype execution context and guest memory.
#[derive(Debug)]
pub struct MicroVm {
    id: VmId,
    memory: Vec<u8>,
    registers: [u64; 32],
    capabilities: CapabilityTable,
    memory_capability: Capability,
    pc: usize,
    halted: bool,
}

impl MicroVm {
    pub fn id(&self) -> VmId {
        self.id
    }

    pub fn memory_len(&self) -> usize {
        self.memory.len()
    }

    pub fn capabilities(&self) -> &CapabilityTable {
        &self.capabilities
    }

    pub fn capabilities_mut(&mut self) -> &mut CapabilityTable {
        &mut self.capabilities
    }

    /// The capability authorising this VM's guest loads and stores over
    /// `[0, memory_len)`. Revoking it (through
    /// [`MicroVm::capabilities_mut`]) makes later `Load64`/`Store64`
    /// instructions trap with [`Trap::CapabilityFault`].
    pub fn memory_capability(&self) -> Capability {
        self.memory_capability
    }

    /// Current program counter, as an instruction index (the byte address
    /// of the next instruction is `pc * 4`).
    pub fn pc(&self) -> usize {
        self.pc
    }

    pub fn is_halted(&self) -> bool {
        self.halted
    }

    pub fn read_guest(&self, address: usize, output: &mut [u8]) -> Result<(), VmError> {
        let end = address
            .checked_add(output.len())
            .ok_or(VmError::AddressOutOfBounds)?;
        let source = self
            .memory
            .get(address..end)
            .ok_or(VmError::AddressOutOfBounds)?;
        output.copy_from_slice(source);
        Ok(())
    }

    pub fn write_guest(&mut self, address: usize, input: &[u8]) -> Result<(), VmError> {
        let end = address
            .checked_add(input.len())
            .ok_or(VmError::AddressOutOfBounds)?;
        let destination = self
            .memory
            .get_mut(address..end)
            .ok_or(VmError::AddressOutOfBounds)?;
        destination.copy_from_slice(input);
        Ok(())
    }

    pub fn register(&self, index: usize) -> Option<u64> {
        self.registers.get(index).copied()
    }

    pub fn set_register(&mut self, index: usize, value: u64) -> Result<(), VmError> {
        let slot = self
            .registers
            .get_mut(index)
            .ok_or(VmError::RegisterOutOfRange)?;
        *slot = value;
        Ok(())
    }

    /// Load a program of 32-bit instruction words at guest address 0,
    /// little-endian, and reset execution to the first instruction.
    /// Registers and memory beyond the program are left unchanged.
    pub fn load_program(&mut self, words: &[u32]) -> Result<(), VmError> {
        let byte_len = words.len().checked_mul(4).ok_or(VmError::ProgramTooLarge)?;
        if byte_len > self.memory.len() {
            return Err(VmError::ProgramTooLarge);
        }
        for (index, word) in words.iter().enumerate() {
            let start = index * 4;
            self.memory[start..start + 4].copy_from_slice(&word.to_le_bytes());
        }
        self.pc = 0;
        self.halted = false;
        Ok(())
    }

    /// Execute one instruction. On a trap the program counter is left
    /// pointing at the faulting instruction and the VM stays unhalted.
    /// Stepping an already halted VM is a no-op returning
    /// [`StepOutcome::Halted`].
    pub fn step(&mut self) -> Result<StepOutcome, Trap> {
        if self.halted {
            return Ok(StepOutcome::Halted);
        }

        let byte_address = self.pc.checked_mul(4).ok_or(Trap::PcOutOfBounds)?;
        let end = byte_address.checked_add(4).ok_or(Trap::PcOutOfBounds)?;
        let bytes: [u8; 4] = self
            .memory
            .get(byte_address..end)
            .ok_or(Trap::PcOutOfBounds)?
            .try_into()
            .map_err(|_| Trap::PcOutOfBounds)?;
        let instruction = decode(u32::from_le_bytes(bytes)).map_err(Trap::Decode)?;

        let rd = instruction.rd as usize;
        let rs1_value = self.register_value(instruction.rs1);
        let rs2_value = self.register_value(instruction.rs2);
        let immediate = instruction.immediate;

        match instruction.opcode {
            Opcode::Nop => {
                self.pc += 1;
            }
            Opcode::Add => {
                self.write_register(rd, rs1_value.wrapping_add(rs2_value));
                self.pc += 1;
            }
            Opcode::Sub => {
                self.write_register(rd, rs1_value.wrapping_sub(rs2_value));
                self.pc += 1;
            }
            Opcode::Mul => {
                self.write_register(rd, rs1_value.wrapping_mul(rs2_value));
                self.pc += 1;
            }
            Opcode::DivU => {
                if rs2_value == 0 {
                    return Err(Trap::DivisionByZero);
                }
                self.write_register(rd, rs1_value / rs2_value);
                self.pc += 1;
            }
            Opcode::Addi => {
                let offset = i64::from(immediate) as u64;
                self.write_register(rd, rs1_value.wrapping_add(offset));
                self.pc += 1;
            }
            Opcode::And => {
                self.write_register(rd, rs1_value & rs2_value);
                self.pc += 1;
            }
            Opcode::Or => {
                self.write_register(rd, rs1_value | rs2_value);
                self.pc += 1;
            }
            Opcode::Xor => {
                self.write_register(rd, rs1_value ^ rs2_value);
                self.pc += 1;
            }
            Opcode::Load64 => {
                let address = self.checked_memory_address(rs1_value, immediate, Rights::READ)?;
                let mut bytes = [0u8; 8];
                bytes.copy_from_slice(&self.memory[address..address + 8]);
                self.write_register(rd, u64::from_le_bytes(bytes));
                self.pc += 1;
            }
            Opcode::Store64 => {
                let address = self.checked_memory_address(rs1_value, immediate, Rights::WRITE)?;
                let value = self.register_value(instruction.rd);
                self.memory[address..address + 8].copy_from_slice(&value.to_le_bytes());
                self.pc += 1;
            }
            Opcode::Jmp => {
                self.pc = self.branch_target(immediate)?;
            }
            Opcode::Jz => {
                if rs1_value == 0 {
                    self.pc = self.branch_target(immediate)?;
                } else {
                    self.pc += 1;
                }
            }
            Opcode::Jnz => {
                if rs1_value != 0 {
                    self.pc = self.branch_target(immediate)?;
                } else {
                    self.pc += 1;
                }
            }
            Opcode::Halt => {
                self.halted = true;
                self.pc += 1;
                return Ok(StepOutcome::Halted);
            }
        }
        Ok(StepOutcome::Executed)
    }

    /// Run until the VM halts or `max_steps` instructions have executed.
    pub fn run(&mut self, max_steps: usize) -> Result<RunOutcome, Trap> {
        let mut steps = 0;
        while steps < max_steps {
            if self.halted {
                return Ok(RunOutcome::Halted { steps });
            }
            let outcome = self.step()?;
            steps += 1;
            if outcome == StepOutcome::Halted {
                return Ok(RunOutcome::Halted { steps });
            }
        }
        if self.halted {
            Ok(RunOutcome::Halted { steps })
        } else {
            Ok(RunOutcome::StepLimitReached { steps })
        }
    }

    fn register_value(&self, index: u8) -> u64 {
        // The decoder only produces register fields below 32; fall back to
        // zero rather than panicking if that contract ever changes.
        self.registers.get(index as usize).copied().unwrap_or(0)
    }

    fn write_register(&mut self, index: usize, value: u64) {
        // Register 0 is an ordinary writable register in this draft ISA.
        if let Some(slot) = self.registers.get_mut(index) {
            *slot = value;
        }
    }

    /// Resolve `base + immediate` to a guest byte address for an 8-byte
    /// access, enforcing both the memory bounds and the VM's memory
    /// capability with the required right.
    fn checked_memory_address(
        &self,
        base: u64,
        immediate: i16,
        required: Rights,
    ) -> Result<usize, Trap> {
        // Compute in i128 so an overflowing effective address traps
        // instead of wrapping back into the capability's bounds.
        let address_i128 = i128::from(base) + i128::from(immediate);
        let address = u64::try_from(address_i128).map_err(|_| Trap::MemoryFault)?;
        let end = address.checked_add(8).ok_or(Trap::MemoryFault)?;
        if end > self.memory.len() as u64 {
            return Err(Trap::MemoryFault);
        }
        self.capabilities
            .check(self.memory_capability, required, address, end)
            .map_err(|_| Trap::CapabilityFault)?;
        usize::try_from(address).map_err(|_| Trap::MemoryFault)
    }

    /// Resolve a PC-relative branch: `pc + 1 + immediate`, which must land
    /// on a whole instruction inside guest memory.
    fn branch_target(&self, immediate: i16) -> Result<usize, Trap> {
        let target = self.pc as i128 + 1 + i128::from(immediate);
        let instruction_count = (self.memory.len() / 4) as i128;
        if target < 0 || target >= instruction_count {
            return Err(Trap::PcOutOfBounds);
        }
        usize::try_from(target).map_err(|_| Trap::PcOutOfBounds)
    }
}

/// Creates and tracks independent VM instances.
#[derive(Debug)]
pub struct VmManager {
    vms: Vec<MicroVm>,
    next_id: u64,
    max_vm_memory: usize,
}

impl VmManager {
    pub fn new(max_vm_memory: usize) -> Self {
        Self {
            vms: Vec::new(),
            next_id: 1,
            max_vm_memory,
        }
    }

    pub fn create(&mut self, config: VmConfig) -> Result<VmId, VmError> {
        if config.memory_bytes == 0 {
            return Err(VmError::ZeroMemory);
        }
        if config.memory_bytes > self.max_vm_memory {
            return Err(VmError::MemoryLimitExceeded);
        }
        let id = VmId(self.next_id);
        self.next_id = self
            .next_id
            .checked_add(1)
            .expect("VM identifier space exhausted");
        let mut capabilities = CapabilityTable::new();
        let memory_end = u64::try_from(config.memory_bytes).expect("guest memory size fits in u64");
        let memory_capability = capabilities
            .issue(
                u128::from(id.get()),
                Rights::READ | Rights::WRITE,
                0,
                memory_end,
            )
            .expect("memory capability bounds are valid by construction");
        self.vms.push(MicroVm {
            id,
            memory: vec![0; config.memory_bytes],
            registers: [0; 32],
            capabilities,
            memory_capability,
            pc: 0,
            halted: false,
        });
        Ok(id)
    }

    pub fn get(&self, id: VmId) -> Result<&MicroVm, VmError> {
        self.vms
            .iter()
            .find(|vm| vm.id == id)
            .ok_or(VmError::UnknownVm)
    }

    pub fn get_mut(&mut self, id: VmId) -> Result<&mut MicroVm, VmError> {
        self.vms
            .iter_mut()
            .find(|vm| vm.id == id)
            .ok_or(VmError::UnknownVm)
    }

    pub fn destroy(&mut self, id: VmId) -> Result<(), VmError> {
        let index = self
            .vms
            .iter()
            .position(|vm| vm.id == id)
            .ok_or(VmError::UnknownVm)?;
        self.vms.swap_remove(index);
        Ok(())
    }

    pub fn count(&self) -> usize {
        self.vms.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aegis_isa::encode;

    fn word(opcode: Opcode, rd: u8, rs1: u8, rs2: u8, immediate: i16) -> u32 {
        encode(opcode, rd, rs1, rs2, immediate).expect("valid test instruction")
    }

    fn manager_with_program(words: &[u32], memory_bytes: usize) -> (VmManager, VmId) {
        let mut manager = VmManager::new(4096);
        let id = manager.create(VmConfig { memory_bytes }).unwrap();
        manager.get_mut(id).unwrap().load_program(words).unwrap();
        (manager, id)
    }

    #[test]
    fn guests_have_independent_memory() {
        let mut manager = VmManager::new(4096);
        let first = manager.create(VmConfig { memory_bytes: 64 }).unwrap();
        let second = manager.create(VmConfig { memory_bytes: 64 }).unwrap();
        manager
            .get_mut(first)
            .unwrap()
            .write_guest(0, b"AEGIS")
            .unwrap();
        let mut bytes = [0; 5];
        manager
            .get(second)
            .unwrap()
            .read_guest(0, &mut bytes)
            .unwrap();
        assert_eq!(&bytes, &[0; 5]);
    }

    #[test]
    fn enforces_memory_limit_and_bounds() {
        let mut manager = VmManager::new(32);
        assert_eq!(
            manager.create(VmConfig { memory_bytes: 33 }),
            Err(VmError::MemoryLimitExceeded)
        );
        let id = manager.create(VmConfig { memory_bytes: 32 }).unwrap();
        assert_eq!(
            manager.get(id).unwrap().read_guest(31, &mut [0; 2]),
            Err(VmError::AddressOutOfBounds)
        );
    }

    #[test]
    fn arithmetic_program_runs_to_halt() {
        let program = [
            word(Opcode::Addi, 1, 0, 0, 40),
            word(Opcode::Addi, 2, 0, 0, 2),
            word(Opcode::Add, 3, 1, 2, 0),
            word(Opcode::Halt, 0, 0, 0, 0),
        ];
        let (mut manager, id) = manager_with_program(&program, 64);
        let vm = manager.get_mut(id).unwrap();
        assert_eq!(vm.run(100), Ok(RunOutcome::Halted { steps: 4 }));
        assert_eq!(vm.register(3), Some(42));
        assert!(vm.is_halted());
        assert_eq!(vm.pc(), 4);
        // Stepping a halted VM is a no-op.
        assert_eq!(vm.step(), Ok(StepOutcome::Halted));
        assert_eq!(vm.pc(), 4);
    }

    #[test]
    fn loop_sums_one_to_five() {
        // r1 = sum, r2 = counter counting down from 5.
        let program = [
            word(Opcode::Addi, 2, 0, 0, 5),
            word(Opcode::Add, 1, 1, 2, 0),
            word(Opcode::Addi, 2, 2, 0, -1),
            word(Opcode::Jnz, 0, 2, 0, -3),
            word(Opcode::Halt, 0, 0, 0, 0),
        ];
        let (mut manager, id) = manager_with_program(&program, 64);
        let vm = manager.get_mut(id).unwrap();
        assert!(matches!(vm.run(100), Ok(RunOutcome::Halted { .. })));
        assert_eq!(vm.register(1), Some(15));
        assert_eq!(vm.register(2), Some(0));
    }

    #[test]
    fn store_and_load_round_trip() {
        let program = [
            word(Opcode::Addi, 1, 0, 0, 123),
            word(Opcode::Addi, 2, 0, 0, 64),
            word(Opcode::Store64, 1, 2, 0, 0),
            word(Opcode::Addi, 1, 0, 0, 0),
            word(Opcode::Load64, 3, 2, 0, 0),
            word(Opcode::Halt, 0, 0, 0, 0),
        ];
        let (mut manager, id) = manager_with_program(&program, 128);
        let vm = manager.get_mut(id).unwrap();
        assert!(matches!(vm.run(100), Ok(RunOutcome::Halted { .. })));
        assert_eq!(vm.register(3), Some(123));
    }

    #[test]
    fn division_by_zero_traps_without_advancing() {
        let program = [
            word(Opcode::Addi, 1, 0, 0, 10),
            word(Opcode::DivU, 3, 1, 0, 0),
            word(Opcode::Halt, 0, 0, 0, 0),
        ];
        let (mut manager, id) = manager_with_program(&program, 64);
        let vm = manager.get_mut(id).unwrap();
        assert_eq!(vm.run(100), Err(Trap::DivisionByZero));
        assert_eq!(vm.pc(), 1);
        assert!(!vm.is_halted());
    }

    #[test]
    fn revoked_memory_capability_faults_on_load() {
        let program = [
            word(Opcode::Load64, 1, 0, 0, 64),
            word(Opcode::Halt, 0, 0, 0, 0),
        ];
        let (mut manager, id) = manager_with_program(&program, 128);
        let vm = manager.get_mut(id).unwrap();
        let capability = vm.memory_capability();
        vm.capabilities_mut().revoke(capability).unwrap();
        assert_eq!(vm.step(), Err(Trap::CapabilityFault));
        assert_eq!(vm.pc(), 0);
        assert!(!vm.is_halted());
    }

    #[test]
    fn step_limit_stops_infinite_loop() {
        let program = [word(Opcode::Jmp, 0, 0, 0, -1)];
        let (mut manager, id) = manager_with_program(&program, 64);
        let vm = manager.get_mut(id).unwrap();
        assert_eq!(vm.run(10), Ok(RunOutcome::StepLimitReached { steps: 10 }));
        assert_eq!(vm.pc(), 0);
        assert!(!vm.is_halted());
    }

    #[test]
    fn load_program_and_register_bounds_are_checked() {
        let mut manager = VmManager::new(64);
        let id = manager.create(VmConfig { memory_bytes: 16 }).unwrap();
        let vm = manager.get_mut(id).unwrap();
        assert_eq!(vm.load_program(&[0; 5]), Err(VmError::ProgramTooLarge));
        assert_eq!(vm.set_register(32, 1), Err(VmError::RegisterOutOfRange));
        vm.set_register(0, 7).unwrap();
        assert_eq!(vm.register(0), Some(7));
    }
}
