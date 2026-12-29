//! Conservative updater admission on already-owned ordinary desktop records.
//! Absence of durable evidence is not evidence that macOS has no wallpaper.
//! No setter, recovery, lock acquisition, data repair or migration authority.
use std::cell::Cell;
use std::io;

/// Only a `NotFound` result inside the same verified owner scope is an absence.
/// Any named object (including an invalid, empty, old or aliased journal) is debt.
/// A permission/metadata failure is not a missing file.
pub(crate) fn exact_absence(
    verify_owner: impl Fn() -> io::Result<()>,
    observe_leaf: impl FnOnce() -> io::Result<()>,
) -> io::Result<bool> {
    verify_owner()?;
    let absent = match observe_leaf() {
        Ok(()) => false,
        Err(error) if error.kind() == io::ErrorKind::NotFound => true,
        Err(error) => return Err(error),
    };
    verify_owner()?;
    Ok(absent)
}

/// Once this process positively observes outstanding original/lease debt,
/// don't reinterpret its disappearance as restoration. A new process may make
/// a fresh, owner-verified absence check; this is not historical restore proof.
/// No existing restore path clears this latch, because full native restoration
/// and the durable handoff across an update are not yet proven.
#[derive(Default)]
pub(crate) struct RestoreDebtLatch {
    observed: Cell<bool>,
}
impl RestoreDebtLatch {
    pub(crate) fn permits_update(
        &self,
        verified_staging: bool,
        memory_clear: bool,
        durable_clear: impl FnOnce() -> io::Result<bool>,
    ) -> bool {
        if verified_staging {
            return true;
        }
        if self.observed.get() || !memory_clear {
            self.observed.set(true);
            return false;
        }
        match durable_clear() {
            Ok(true) => true,
            Ok(false) => {
                self.observed.set(true);
                false
            }
            Err(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn missing() -> io::Result<()> {
        Err(io::Error::from(io::ErrorKind::NotFound))
    }
    #[test]
    fn absence_is_checked_before_and_after_under_the_owner() {
        let called = Cell::new(0);
        let verify = || {
            called.set(called.get() + 1);
            Ok(())
        };
        assert!(exact_absence(verify, missing).unwrap());
        assert_eq!(called.get(), 2);
        // Existing object has no removal authority, regardless of type/content.
        assert!(!exact_absence(verify, || Ok(())).unwrap());
        called.set(0);
        assert!(
            exact_absence(
                || {
                    called.set(called.get() + 1);
                    if called.get() == 1 { Ok(()) } else { Err(io::Error::other("owner changed")) }
                },
                missing
            )
            .is_err()
        );
        assert!(
            exact_absence(|| Err(io::Error::other("owner absent")), || panic!("cannot check a foreign leaf")).is_err()
        );
        assert!(exact_absence(verify, || Err(io::Error::from(io::ErrorKind::PermissionDenied))).is_err());
    }
    #[test]
    fn witnessed_debt_remains_held_despite_disappearance() {
        let latch = RestoreDebtLatch::default();
        assert!(!latch.permits_update(false, true, || Ok(false)));
        assert!(!latch.permits_update(false, true, || panic!("later absence is not a restore")));
        let retained = RestoreDebtLatch::default();
        assert!(!retained.permits_update(false, false, || panic!("loaded original is debt")));
        assert!(!retained.permits_update(false, true, || Ok(true)));
    }
    #[test]
    fn only_actual_staging_bypasses_durable_admission() {
        let staged = RestoreDebtLatch::default();
        assert!(staged.permits_update(true, false, || panic!("verified staging is inert")));
        // A reopened ordinary production hold also has inert Desktop. Its
        // memory is empty but only its actual owner docs can prove absence.
        let reopened = RestoreDebtLatch::default();
        assert!(!reopened.permits_update(false, true, || Err(io::Error::other("ordinary owner missing"))));
        let proof_calls = Cell::new(0);
        assert!(reopened.permits_update(false, true, || {
            proof_calls.set(proof_calls.get() + 1);
            Ok(true)
        }));
        assert_eq!(proof_calls.get(), 1);
    }
    #[test]
    fn every_admission_rechecks_clear_proof() {
        let latch = RestoreDebtLatch::default();
        let proofs = Cell::new(0);
        for _ in 0..2 {
            assert!(latch.permits_update(false, true, || {
                proofs.set(proofs.get() + 1);
                Ok(true)
            }));
        }
        assert_eq!(proofs.get(), 2);
        assert!(!latch.permits_update(false, true, || Err(io::Error::other("ledger unreadable"))));
        assert!(!latch.permits_update(false, true, || Ok(false)));
        assert!(!latch.permits_update(false, true, || Ok(true)));
    }
}
