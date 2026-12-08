//! Guest physical memory: a flat, zero-initialised byte array.
//!
//! All accesses are bounds-checked and never panic: out-of-range loads
//! return `None` and out-of-range stores return `false` (leaving memory
//! untouched, including for partially overlapping accesses). 64-bit
//! accesses are little-endian and need not be aligned, per SPEC.md.

/// Flat guest memory backed by a heap-allocated byte vector.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GuestMemory {
    pub data: Vec<u8>,
}

impl GuestMemory {
    /// Create `len` bytes of zero-initialised guest memory.
    #[inline]
    pub fn new(len: usize) -> Self {
        Self { data: vec![0; len] }
    }

    /// Size of guest memory in bytes.
    #[inline(always)]
    pub fn len(&self) -> usize {
        self.data.len()
    }

    /// Whether guest memory has zero length.
    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Load 8 bytes little-endian at `addr` (alignment not required).
    /// Returns `None` if any of the 8 bytes lies outside guest memory.
    #[inline(always)]
    pub fn load64(&self, addr: u64) -> Option<u64> {
        // `checked` form avoids overflow for addr near u64::MAX and also
        // rejects memories smaller than 8 bytes.
        if addr > (self.data.len() as u64).checked_sub(8)? {
            return None;
        }
        // SAFETY: addr <= len - 8, so addr..addr+8 is in bounds and addr
        // fits in usize. read_unaligned permits any alignment.
        let value = unsafe {
            self.data
                .as_ptr()
                .add(addr as usize)
                .cast::<u64>()
                .read_unaligned()
        };
        Some(u64::from_le(value))
    }

    /// Store `v` as 8 bytes little-endian at `addr` (alignment not
    /// required). Returns `false`, writing nothing, if any of the 8
    /// bytes lies outside guest memory.
    #[inline(always)]
    pub fn store64(&mut self, addr: u64, v: u64) -> bool {
        if addr
            > match (self.data.len() as u64).checked_sub(8) {
                Some(limit) => limit,
                None => return false,
            }
        {
            return false;
        }
        // SAFETY: addr <= len - 8, so addr..addr+8 is in bounds and addr
        // fits in usize. write_unaligned permits any alignment.
        unsafe {
            self.data
                .as_mut_ptr()
                .add(addr as usize)
                .cast::<u64>()
                .write_unaligned(v.to_le());
        }
        true
    }

    /// Load one byte at `addr`, or `None` if out of range.
    #[inline(always)]
    pub fn load8(&self, addr: u64) -> Option<u8> {
        if addr >= self.data.len() as u64 {
            return None;
        }
        // SAFETY: addr < len, so addr is in bounds and fits in usize.
        Some(unsafe { *self.data.get_unchecked(addr as usize) })
    }

    /// Store one byte at `addr`. Returns `false`, writing nothing, if
    /// out of range.
    #[inline(always)]
    pub fn store8(&mut self, addr: u64, v: u8) -> bool {
        if addr >= self.data.len() as u64 {
            return false;
        }
        // SAFETY: addr < len, so addr is in bounds and fits in usize.
        unsafe {
            *self.data.get_unchecked_mut(addr as usize) = v;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_is_zeroed_and_reports_len() {
        let mem = GuestMemory::new(64);
        assert_eq!(mem.len(), 64);
        assert!(!mem.is_empty());
        assert!(mem.data.iter().all(|&b| b == 0));
        assert_eq!(mem.load64(0), Some(0));
        assert_eq!(mem.load8(63), Some(0));

        let empty = GuestMemory::new(0);
        assert_eq!(empty.len(), 0);
        assert!(empty.is_empty());
    }

    #[test]
    fn store64_load64_round_trip_little_endian() {
        let mut mem = GuestMemory::new(16);
        assert!(mem.store64(0, 0x0807_0605_0403_0201));
        assert_eq!(&mem.data[0..8], &[1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(mem.load64(0), Some(0x0807_0605_0403_0201));
        // Byte view agrees with the 64-bit view.
        assert_eq!(mem.load8(0), Some(1));
        assert_eq!(mem.load8(7), Some(8));
    }

    #[test]
    fn unaligned_accesses_work() {
        let mut mem = GuestMemory::new(32);
        for addr in [1u64, 3, 7, 13, 24] {
            assert!(mem.store64(addr, 0xdead_beef_cafe_f00d), "addr {addr}");
            assert_eq!(mem.load64(addr), Some(0xdead_beef_cafe_f00d));
        }
    }

    #[test]
    fn boundary_accesses() {
        let mut mem = GuestMemory::new(16);
        // Last fully in-range 64-bit access.
        assert!(mem.store64(8, u64::MAX));
        assert_eq!(mem.load64(8), Some(u64::MAX));
        // One byte further overlaps the end: rejected, nothing written.
        assert!(!mem.store64(9, 0));
        assert_eq!(mem.load64(8), Some(u64::MAX));
        assert_eq!(mem.load64(9), None);
        // Last byte.
        assert!(mem.store8(15, 0xab));
        assert_eq!(mem.load8(15), Some(0xab));
        assert!(!mem.store8(16, 0xcd));
        assert_eq!(mem.load8(16), None);
    }

    #[test]
    fn out_of_range_never_panics_or_partially_writes() {
        let mut mem = GuestMemory::new(8);
        assert!(mem.store64(0, 0x1122_3344_5566_7788));
        for addr in [1u64, 8, 100, u64::MAX - 7, u64::MAX] {
            assert_eq!(mem.load64(addr), None, "addr {addr}");
            assert!(!mem.store64(addr, 0), "addr {addr}");
        }
        assert_eq!(mem.load64(0), Some(0x1122_3344_5566_7788));
        assert_eq!(mem.load8(u64::MAX), None);
        assert!(!mem.store8(u64::MAX, 1));
    }

    #[test]
    fn memory_smaller_than_eight_bytes() {
        for len in [0usize, 1, 7] {
            let mut mem = GuestMemory::new(len);
            assert_eq!(mem.load64(0), None, "len {len}");
            assert!(!mem.store64(0, 1), "len {len}");
        }
        let mut mem = GuestMemory::new(7);
        assert!(mem.store8(6, 9));
        assert_eq!(mem.load8(6), Some(9));
    }

    #[test]
    fn store8_load8_round_trip_and_overwrite() {
        let mut mem = GuestMemory::new(4);
        assert!(mem.store8(2, 0x5a));
        assert_eq!(mem.load8(2), Some(0x5a));
        assert!(mem.store8(2, 0xa5));
        assert_eq!(mem.data, vec![0, 0, 0xa5, 0]);
    }
}
