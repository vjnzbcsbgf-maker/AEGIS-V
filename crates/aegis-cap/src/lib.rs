//! Capability-table prototype.
//!
//! Handles are opaque to callers. This is an in-process software model, not a
//! hardware-enforced capability system or a complete security boundary.

/// Rights represented as a compact bitset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rights(u64);

impl Rights {
    pub const READ: Self = Self(1 << 0);
    pub const WRITE: Self = Self(1 << 1);
    pub const EXECUTE: Self = Self(1 << 2);
    pub const SEND: Self = Self(1 << 3);
    pub const RECEIVE: Self = Self(1 << 4);
    pub const ADMIN: Self = Self(1 << 5);

    pub const fn empty() -> Self {
        Self(0)
    }
    pub const fn bits(self) -> u64 {
        self.0
    }
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }
    pub const fn is_subset_of(self, other: Self) -> bool {
        (self.0 & !other.0) == 0
    }
}

impl core::ops::BitOr for Rights {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

/// Opaque handle. Fields are private so callers cannot construct arbitrary handles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Capability {
    slot: usize,
    generation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Entry {
    object: u128,
    rights: Rights,
    start: u64,
    end: u64,
    generation: u64,
    live: bool,
    /// Slot of the capability this one was derived from, if any.
    ///
    /// Entries are only ever appended, so a parent always occupies a
    /// lower slot than any of its descendants. `revoke` relies on that
    /// ordering to propagate in a single forward pass.
    parent: Option<usize>,
}

/// Errors from capability operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapabilityError {
    InvalidHandle,
    InvalidBounds,
    RightsEscalation,
}

/// In-memory capability registry for the prototype runtime.
#[derive(Debug, Default)]
pub struct CapabilityTable {
    entries: Vec<Entry>,
}

impl CapabilityTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a table pre-sized for `capacity` entries. The runtime
    /// issues exactly one root capability per VM, so pre-sizing avoids
    /// the default first-push over-allocation without changing any
    /// capability semantics.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            entries: Vec::with_capacity(capacity),
        }
    }

    pub fn issue(
        &mut self,
        object: u128,
        rights: Rights,
        start: u64,
        end: u64,
    ) -> Result<Capability, CapabilityError> {
        self.issue_with_parent(object, rights, start, end, None)
    }

    fn issue_with_parent(
        &mut self,
        object: u128,
        rights: Rights,
        start: u64,
        end: u64,
        parent: Option<usize>,
    ) -> Result<Capability, CapabilityError> {
        if start > end {
            return Err(CapabilityError::InvalidBounds);
        }
        let slot = self.entries.len();
        self.entries.push(Entry {
            object,
            rights,
            start,
            end,
            generation: 1,
            live: true,
            parent,
        });
        Ok(Capability {
            slot,
            generation: 1,
        })
    }

    pub fn derive(
        &mut self,
        parent: Capability,
        rights: Rights,
        start: u64,
        end: u64,
    ) -> Result<Capability, CapabilityError> {
        if start > end {
            return Err(CapabilityError::InvalidBounds);
        }
        // Copy the fields we need so the borrow ends before appending.
        // `resolve` also rejects a parent that is revoked, or that
        // descends from a revoked capability, with `InvalidHandle`.
        let (object, parent_rights, parent_start, parent_end) = {
            let source = self.resolve(parent)?;
            (source.object, source.rights, source.start, source.end)
        };
        if !rights.is_subset_of(parent_rights) || start < parent_start || end > parent_end {
            return Err(CapabilityError::RightsEscalation);
        }
        self.issue_with_parent(object, rights, start, end, Some(parent.slot))
    }

    #[inline]
    pub fn check(
        &self,
        cap: Capability,
        required: Rights,
        start: u64,
        end: u64,
    ) -> Result<u128, CapabilityError> {
        if start > end {
            return Err(CapabilityError::InvalidBounds);
        }
        let entry = self.resolve(cap)?;
        if !entry.rights.contains(required) || start < entry.start || end > entry.end {
            return Err(CapabilityError::RightsEscalation);
        }
        Ok(entry.object)
    }

    /// Revoke `cap` and, transitively, every capability derived from it.
    ///
    /// Each invalidated entry is marked not live and has its generation
    /// incremented, so previously issued handles for the whole subtree
    /// stop resolving. Sibling branches and unrelated roots are
    /// unaffected. Revoking an already-invalid handle fails with
    /// `InvalidHandle` and changes nothing.
    pub fn revoke(&mut self, cap: Capability) -> Result<(), CapabilityError> {
        // Validate the handle (including its ancestors) before mutating.
        self.resolve(cap)?;

        // Mark the whole subtree. A parent always sits in a lower slot
        // than its children (entries are append-only), so one forward
        // pass propagates the mark from parents to descendants,
        // however deep the derivation chain is. The mark spreads
        // through already-revoked entries too, so no live descendant
        // can hide below a dead intermediate entry.
        let mut invalidated = vec![false; self.entries.len()];
        invalidated[cap.slot] = true;
        for (slot, entry) in self.entries.iter().enumerate() {
            if entry.parent.is_some_and(|parent| invalidated[parent]) {
                invalidated[slot] = true;
            }
        }

        for (slot, entry) in self.entries.iter_mut().enumerate() {
            if invalidated[slot] && entry.live {
                entry.live = false;
                entry.generation = entry.generation.wrapping_add(1);
            }
        }
        Ok(())
    }

    #[inline]
    fn resolve(&self, cap: Capability) -> Result<&Entry, CapabilityError> {
        let entry = self
            .entries
            .get(cap.slot)
            .ok_or(CapabilityError::InvalidHandle)?;
        if !entry.live || entry.generation != cap.generation {
            return Err(CapabilityError::InvalidHandle);
        }
        // Defence in depth: `revoke` already invalidates descendants,
        // but a handle must never resolve while any ancestor is dead.
        let mut ancestor = entry.parent;
        while let Some(slot) = ancestor {
            let parent_entry = self
                .entries
                .get(slot)
                .ok_or(CapabilityError::InvalidHandle)?;
            if !parent_entry.live {
                return Err(CapabilityError::InvalidHandle);
            }
            ancestor = parent_entry.parent;
        }
        Ok(entry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derived_capability_cannot_gain_rights_or_bounds() {
        let mut table = CapabilityTable::new();
        let root = table.issue(7, Rights::READ, 10, 100).unwrap();
        assert!(table
            .derive(root, Rights::READ | Rights::WRITE, 10, 20)
            .is_err());
        assert!(table.derive(root, Rights::READ, 0, 20).is_err());
        let child = table.derive(root, Rights::READ, 20, 30).unwrap();
        assert_eq!(table.check(child, Rights::READ, 20, 30), Ok(7));
    }

    #[test]
    fn revoked_handle_is_invalid() {
        let mut table = CapabilityTable::new();
        let cap = table.issue(9, Rights::READ, 0, 8).unwrap();
        table.revoke(cap).unwrap();
        assert_eq!(
            table.check(cap, Rights::READ, 0, 1),
            Err(CapabilityError::InvalidHandle)
        );
    }

    #[test]
    fn revoking_root_invalidates_grandchildren() {
        let mut table = CapabilityTable::new();
        let root = table
            .issue(7, Rights::READ | Rights::WRITE, 0, 100)
            .unwrap();
        let child = table.derive(root, Rights::READ, 0, 50).unwrap();
        let grandchild = table.derive(child, Rights::READ, 10, 20).unwrap();
        let great_grandchild = table.derive(grandchild, Rights::READ, 10, 15).unwrap();
        assert_eq!(table.check(grandchild, Rights::READ, 10, 20), Ok(7));

        table.revoke(root).unwrap();

        assert_eq!(
            table.check(root, Rights::READ, 0, 1),
            Err(CapabilityError::InvalidHandle)
        );
        assert_eq!(
            table.check(child, Rights::READ, 0, 1),
            Err(CapabilityError::InvalidHandle)
        );
        assert_eq!(
            table.check(grandchild, Rights::READ, 10, 20),
            Err(CapabilityError::InvalidHandle)
        );
        assert_eq!(
            table.check(great_grandchild, Rights::READ, 10, 15),
            Err(CapabilityError::InvalidHandle)
        );
        // Handles in the revoked subtree can neither derive nor be
        // revoked a second time.
        assert_eq!(
            table.derive(grandchild, Rights::READ, 10, 15),
            Err(CapabilityError::InvalidHandle)
        );
        assert_eq!(
            table.revoke(grandchild),
            Err(CapabilityError::InvalidHandle)
        );
    }

    #[test]
    fn revoking_one_branch_leaves_siblings_and_other_roots_live() {
        let mut table = CapabilityTable::new();
        let root = table
            .issue(7, Rights::READ | Rights::WRITE, 0, 100)
            .unwrap();
        let branch_a = table.derive(root, Rights::READ, 0, 50).unwrap();
        let branch_a_child = table.derive(branch_a, Rights::READ, 0, 25).unwrap();
        let branch_b = table.derive(root, Rights::READ, 50, 100).unwrap();
        let other_root = table.issue(9, Rights::READ, 0, 8).unwrap();

        table.revoke(branch_a).unwrap();

        assert_eq!(
            table.check(branch_a, Rights::READ, 0, 1),
            Err(CapabilityError::InvalidHandle)
        );
        assert_eq!(
            table.check(branch_a_child, Rights::READ, 0, 1),
            Err(CapabilityError::InvalidHandle)
        );
        // The parent, the sibling branch, and an unrelated root all
        // keep working, including further derivation.
        assert_eq!(table.check(root, Rights::READ, 0, 1), Ok(7));
        assert_eq!(table.check(branch_b, Rights::READ, 50, 100), Ok(7));
        let branch_b_child = table.derive(branch_b, Rights::READ, 60, 70).unwrap();
        assert_eq!(table.check(branch_b_child, Rights::READ, 60, 70), Ok(7));
        assert_eq!(table.check(other_root, Rights::READ, 0, 8), Ok(9));
    }

    #[test]
    fn derive_from_revoked_capability_fails() {
        let mut table = CapabilityTable::new();
        let root = table.issue(7, Rights::READ, 0, 100).unwrap();
        let child = table.derive(root, Rights::READ, 0, 50).unwrap();

        table.revoke(child).unwrap();
        assert_eq!(
            table.derive(child, Rights::READ, 0, 10),
            Err(CapabilityError::InvalidHandle)
        );

        table.revoke(root).unwrap();
        assert_eq!(
            table.derive(root, Rights::READ, 0, 10),
            Err(CapabilityError::InvalidHandle)
        );
        assert_eq!(
            table.derive(child, Rights::READ, 0, 10),
            Err(CapabilityError::InvalidHandle)
        );
    }

    #[test]
    fn rejects_inverted_bounds() {
        let mut table = CapabilityTable::new();
        assert_eq!(
            table.issue(1, Rights::READ, 9, 2),
            Err(CapabilityError::InvalidBounds)
        );
    }
}
