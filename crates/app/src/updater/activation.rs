//! Release policy shared by the runtime and the publication check.
//! A configured signed feed, verified running image and explicit consent are still required.
const PRODUCTION_INSTALL_ENABLED: bool = true;

pub(crate) const fn production_install_enabled() -> bool {
    PRODUCTION_INSTALL_ENABLED
}
