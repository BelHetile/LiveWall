//! One explicit production update activation gate. Keep this module pure so
//! official release policy can compile an assertion of the exact same value.

// Public cancellation does not prove the external prepared helper has stopped.
// Production remains disabled pending independent native cancellation, recovery
// and real-profile release validation; positive staging alone is insufficient.
const PRODUCTION_INSTALL_VERIFIED: bool = false;

pub(crate) const fn production_install_enabled() -> bool {
    PRODUCTION_INSTALL_VERIFIED
}
