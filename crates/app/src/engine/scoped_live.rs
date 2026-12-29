//! Pure projection of an already accepted live-surface observation. A saved
//! logical scope is not a native system-wallpaper destination or a setter
//! capability; this code never observes macOS or modifies the manifest.
use crate::model::scoped_assignment::{BindingOrigin, DisplayKey, RawBinding, VerifiedSpaceKey, VerifiedTarget};
use crate::model::{ItemId, ItemKind, Library};

#[derive(Clone, Debug, PartialEq, Eq)]
enum Observation {
    Verified { display: DisplayKey, space: VerifiedSpaceKey, raw_space: String },
    // Positively observed raw-empty singleton: only Global Default.
    RuntimeDefaultOnly,
    // Startup physical-only fallback: no private pixels or durable scope.
    LegacyPublicOnly,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LiveScope {
    observation: Observation,
    pub primary: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Selection {
    Empty,
    Unavailable,
    UnsupportedMaterial,
    UnsupportedAssignment,
    Item(ItemId),
}

impl Selection {
    pub(crate) fn item(self) -> Option<ItemId> {
        if let Self::Item(item) = self { Some(item) } else { None }
    }
}

impl LiveScope {
    /// Both canonical planner keys and the exact literal native Space are
    /// supplied. A mismatch never degrades into a global candidate.
    pub(crate) fn verified(display: &str, space: &str, raw: &str, primary: bool) -> Option<Self> {
        let display = DisplayKey::parse(display)?;
        let space = VerifiedSpaceKey::parse(space)?;
        if VerifiedSpaceKey::parse(raw).as_ref() != Some(&space) {
            return None;
        }
        Some(Self { observation: Observation::Verified { display, space, raw_space: raw.to_owned() }, primary })
    }

    pub(crate) fn runtime_default(primary: bool) -> Self {
        Self { observation: Observation::RuntimeDefaultOnly, primary }
    }

    pub(crate) fn legacy_public() -> Self {
        Self { observation: Observation::LegacyPublicOnly, primary: true }
    }

    pub(crate) fn verified_target(&self) -> Option<VerifiedTarget<'_>> {
        if let Observation::Verified { display, space, raw_space } = &self.observation {
            Some(VerifiedTarget { display, space, raw_space })
        } else {
            None
        }
    }

    pub(crate) fn raw_space(&self) -> Option<&str> {
        self.verified_target().map(|target| target.raw_space)
    }

    pub(crate) fn binding<'a>(&'a self, library: &'a Library) -> RawBinding<'a> {
        library.raw_scoped_binding(self.verified_target())
    }

    pub(crate) fn uses_typed_binding(&self, library: &Library) -> bool {
        is_typed(self.binding(library).origin)
    }

    /// Redact the raw origin before reporting even a substituted public
    /// image or an unsupported material/list. No private item IDs/counts.
    pub(crate) fn protected(&self, library: &Library, unlocked: bool) -> bool {
        if unlocked {
            return false;
        }
        let assignment = self.binding(library).assignment;
        assignment.item.is_some_and(|id| library.is_private_id(id))
            || assignment.playlist.is_some_and(|id| library.playlist_private(id))
    }

    pub(crate) fn select(&self, library: &Library, reveal: bool, unlocked: bool) -> Selection {
        let binding = self.binding(library);
        // Independent typed list schedulers are a later step. Never render a
        // frozen typed/list cursor or silently inherit another scope instead.
        if binding.assignment.playlist.is_some()
            && (is_typed(binding.origin) || (!self.primary && matches!(binding.origin, BindingOrigin::LegacySpace(_))))
        {
            return Selection::UnsupportedAssignment;
        }
        let (reveal, unlocked) =
            if self.observation == Observation::LegacyPublicOnly { (false, false) } else { (reveal, unlocked) };
        let Some(id) = library.effective_wallpaper_for_scope(self.verified_target(), reveal, unlocked) else {
            return if binding.assignment.item.is_some() { Selection::Unavailable } else { Selection::Empty };
        };
        let Some(item) = library.items.iter().find(|item| item.id == id) else {
            return Selection::Unavailable;
        };
        if supports_material(self.primary, item.kind) { Selection::Item(id) } else { Selection::UnsupportedMaterial }
    }

    /// A qualified direct typed reference can be temporarily unavailable
    /// with no node. Keep only the real public supported source in bounded
    /// reference demand so its return can reconcile without changing intent.
    pub(crate) fn typed_reference_item(&self, library: &Library) -> Option<ItemId> {
        let binding = self.binding(library);
        if !is_typed(binding.origin) || binding.assignment.playlist.is_some() {
            return None;
        }
        let id = binding.assignment.item?;
        let item = library.items.iter().find(|item| item.id == id)?;
        (item.is_external()
            && item.kind.supports_reference()
            && !library.is_private(item)
            && supports_material(self.primary, item.kind))
        .then_some(id)
    }
}

fn is_typed(origin: BindingOrigin<'_>) -> bool {
    matches!(origin, BindingOrigin::Display(_) | BindingOrigin::VerifiedSpace(..))
}

pub(super) fn supports_material(primary: bool, kind: ItemKind) -> bool {
    primary || matches!(kind, ItemKind::Image | ItemKind::Gif)
}

/// The ordinary C1 native route is independent from a new typed live
/// mutation. Even resetting a typed row to inherited Global must not issue
/// a native setter in that mutation's call. Historical leases stay held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NativePolicy {
    Ordinary,
    TypedMutation,
}

impl NativePolicy {
    pub(super) fn permits_ordinary(self, library: &Library, scopes: impl IntoIterator<Item = LiveScope>) -> bool {
        self == Self::Ordinary && !scopes.into_iter().any(|scope| scope.uses_typed_binding(library))
    }
}

#[cfg(test)]
#[path = "scoped_live_stress.rs"]
mod scoped_live_stress;
