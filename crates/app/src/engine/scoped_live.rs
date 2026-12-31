//! What the library has for one desktop of one display.
use crate::model::scoped_assignment::{BindingOrigin, DisplayKey, RawBinding, VerifiedSpaceKey, VerifiedTarget};
use crate::model::{ItemId, ItemKind, Library};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LiveScope {
    display: DisplayKey,
    space: Option<VerifiedSpaceKey>,
    /// As the system spells it. The first desktop has an empty name, an unknown one has none.
    raw_space: Option<String>,
    pub primary: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Selection {
    Empty,
    Unavailable,
    UnsupportedMaterial,
    Item(ItemId),
}

impl Selection {
    pub(crate) fn item(self) -> Option<ItemId> {
        if let Self::Item(item) = self { Some(item) } else { None }
    }
}

impl LiveScope {
    pub(crate) fn desktop(display: &DisplayKey, raw: &str, primary: bool) -> Option<Self> {
        let space = VerifiedSpaceKey::parse(raw);
        if space.is_none() && !raw.is_empty() {
            return None;
        }
        Some(Self { display: display.clone(), space, raw_space: Some(raw.to_owned()), primary })
    }

    /// A display whose desktops are unknown.
    pub(crate) fn display(display: &DisplayKey, primary: bool) -> Self {
        Self { display: display.clone(), space: None, raw_space: None, primary }
    }

    pub(crate) fn display_key(&self) -> &DisplayKey {
        &self.display
    }

    pub(crate) fn raw_space(&self) -> Option<&str> {
        self.raw_space.as_deref()
    }

    /// The name under which the library keeps a wallpaper of this desktop. The empty name does not tell displays
    /// apart, and it was saved for the primary one.
    pub(crate) fn library_space(&self) -> Option<&str> {
        self.raw_space().filter(|raw| self.primary || !raw.is_empty())
    }

    pub(crate) fn binding<'a>(&'a self, library: &'a Library) -> RawBinding<'a> {
        library.raw_scoped_binding(Some(self.target()))
    }

    fn target(&self) -> VerifiedTarget<'_> {
        VerifiedTarget { display: &self.display, space: self.space.as_ref(), raw_space: self.library_space() }
    }

    pub(crate) fn uses_typed_binding(&self, library: &Library) -> bool {
        is_typed(self.binding(library).origin)
    }

    /// Whether a sealed library must not tell what is chosen here, even if a public substitute is shown.
    pub(crate) fn protected(&self, library: &Library, unlocked: bool) -> bool {
        if unlocked {
            return false;
        }
        let assignment = self.binding(library).assignment;
        assignment.item.is_some_and(|id| library.is_private_id(id))
            || assignment.playlist.is_some_and(|id| library.playlist_private(id))
    }

    pub(crate) fn select(&self, library: &Library, reveal: bool, unlocked: bool) -> Selection {
        let Some(id) = library.effective_wallpaper_for_scope(Some(self.target()), reveal, unlocked) else {
            let empty = self.binding(library).assignment.item.is_none();
            return if empty { Selection::Empty } else { Selection::Unavailable };
        };
        let Some(item) = library.items.iter().find(|item| item.id == id) else {
            return Selection::Unavailable;
        };
        if supports_material(self.primary, item.kind) { Selection::Item(id) } else { Selection::UnsupportedMaterial }
    }

    /// A file outside the library that was chosen for this display. It is watched while it is away, so that the
    /// wallpaper comes back with it.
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

#[cfg(test)]
#[path = "scoped_live_tests.rs"]
mod tests;
