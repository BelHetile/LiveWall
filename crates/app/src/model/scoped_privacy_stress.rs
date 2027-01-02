//! Independent seeded logical precedence and privacy oracle. No filesystem,
//! renderer, user library, native identity or setter is used.
use crate::model::scoped_assignment::{BindingOrigin, DisplayKey, ScopedTarget, VerifiedSpaceKey, VerifiedTarget};
use crate::model::{Assignment, Availability, Item, ItemId, Library, PlaylistEdit, PlaylistId};
use serde_json::json;
use uuid::Uuid;

fn id(n: u128) -> ItemId {
    Uuid::from_u128(n)
}
fn item(n: u128) -> Item {
    serde_json::from_value(json!({"id":id(n),"kind":"image","title":"synthetic fixture","path":format!("/fixture/{n}.png"),"added_at":"2024-01-01T00:00:00Z"})).unwrap()
}
fn next(bits: &mut u64) -> u64 {
    *bits ^= *bits << 13;
    *bits ^= *bits >> 7;
    *bits ^= *bits << 17;
    *bits
}

#[derive(Clone, Copy, Debug)]
struct Row {
    item: Option<ItemId>,
    bound: bool,
    safe: Option<ItemId>,
}
impl Row {
    fn generated(bits: &mut u64) -> Self {
        let choice = next(bits) % 8;
        let safe = next(bits) % 7;
        Self {
            item: if (1..=6).contains(&choice) { Some(id(u128::from(choice))) } else { None },
            bound: choice == 7,
            safe: (safe != 0).then(|| id(u128::from(safe))),
        }
    }
    fn active(self) -> bool {
        self.item.is_some() || self.bound
    }
    fn assignment(self, empty: PlaylistId) -> Assignment {
        Assignment { item: self.item, playlist: self.bound.then_some(empty), ..Assignment::default() }
    }
}

struct CaseScope {
    display: DisplayKey,
    space: VerifiedSpaceKey,
    lower: String,
    upper: String,
}
impl CaseScope {
    fn new(index: u128) -> Self {
        let display = DisplayKey::parse(&id(0xabcd_0000 + index).to_string()).unwrap();
        let lower = id(0xabcd_1000 + index).to_string();
        let upper = lower.to_ascii_uppercase();
        let space = VerifiedSpaceKey::parse(&lower).unwrap();
        Self { display, space, lower, upper }
    }
    fn row(&self, whole_display: bool) -> ScopedTarget {
        if whole_display {
            ScopedTarget::Display(self.display.clone())
        } else {
            ScopedTarget::Space { display: self.display.clone(), space: self.space.clone() }
        }
    }
    fn observed<'a>(&'a self, raw: &'a str) -> VerifiedTarget<'a> {
        VerifiedTarget { display: &self.display, space: Some(&self.space), raw_space: Some(raw) }
    }
}

fn add_typed(library: &mut Library, target: &ScopedTarget, row: Row, empty: PlaylistId) {
    // Materialize a safe history while every fixture item is still public,
    // then allow later private/unavailable/missing source changes. Do not rely
    // on a helper accepting falsely labelled private rows at insertion time.
    let assigned = Assignment { item: Some(id(1)), ..Assignment::default() };
    library.placement.display_targets.set_assignment(target, assigned).unwrap();
    if let Some(safe) = row.safe {
        library.placement.display_targets.remember_public(target, safe, true);
    }
    library.placement.display_targets.set_assignment(target, row.assignment(empty)).unwrap();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Origin {
    Global,
    Display,
    Space,
    Legacy,
}
struct ScopedRows {
    display: Row,
    space: Row,
    lower: Option<Row>,
    upper: Option<Row>,
}
impl ScopedRows {
    fn generated(bits: &mut u64) -> Self {
        let display = Row::generated(bits);
        let space = Row::generated(bits);
        let lower = (next(bits) & 1 == 1).then(|| Row::generated(bits));
        let upper = (next(bits) & 1 == 1).then(|| Row::generated(bits));
        Self { display, space, lower, upper }
    }
    fn install(&self, library: &mut Library, scope: &CaseScope, empty: PlaylistId) {
        add_typed(library, &scope.row(true), self.display, empty);
        add_typed(library, &scope.row(false), self.space, empty);
        for (raw, row) in [(&scope.lower, self.lower), (&scope.upper, self.upper)] {
            if let Some(row) = row {
                library.placement.spaces.insert(raw.clone(), row.assignment(empty));
                if let Some(safe) = row.safe {
                    library.placement.safe.insert(raw.clone(), safe);
                }
            }
        }
    }
    // Independent literal selection: the observed spelling must match an
    // active historical binding. A different canonical alias conflicts
    // only when it also carries a desired item or a bound playlist; an
    // empty/geometry/safe-history row is preserved but cannot override it.
    // Invalid observation or runtime-only means global only.
    fn expected(&self, scope: &CaseScope, raw: &str, global: Row) -> (Origin, Row) {
        if raw != scope.lower && raw != scope.upper {
            return (Origin::Global, global);
        }
        if self.space.active() {
            return (Origin::Space, self.space);
        }
        let (exact, alias) = if raw == scope.lower { (self.lower, self.upper) } else { (self.upper, self.lower) };
        if let Some(row) = exact.filter(|row| row.active())
            && alias.is_none_or(|other| !other.active())
        {
            return (Origin::Legacy, row);
        }
        if self.display.active() {
            return (Origin::Display, self.display);
        }
        (Origin::Global, global)
    }
}

fn actual_origin(origin: BindingOrigin<'_>) -> Origin {
    match origin {
        BindingOrigin::Global => Origin::Global,
        BindingOrigin::Display(_) => Origin::Display,
        BindingOrigin::VerifiedSpace(..) => Origin::Space,
        BindingOrigin::LegacySpace(_) => Origin::Legacy,
    }
}

// Only fixture IDs 1–3 are public; a bitmask controls their availability.
// ID4 is private, 5 unavailable managed, 6 deliberately removed. Explicit
// empty bound list always yields no cursor. No fallback from missing raw
// static assignment, no borrowing another origin's remembered safe item.
fn expected_visible(row: Row, reveal: bool, available: u64) -> Option<ItemId> {
    let cursor = row.item?;
    let public_ready = |id: ItemId| {
        (1..=3).contains(&id.as_u128()) && available & (1 << u32::try_from(id.as_u128() - 1).unwrap()) != 0
    };
    if cursor == id(4) {
        if reveal {
            return Some(cursor);
        }
        return row.safe.filter(|safe| public_ready(*safe)).or_else(|| (1..=3).map(id).find(|id| public_ready(*id)));
    }
    public_ready(cursor).then_some(cursor)
}

#[test]
fn seeded_exact_scope_precedence_and_public_fallback_never_borrow_other_history() {
    let scopes = [CaseScope::new(1), CaseScope::new(2)];
    for seed in [0xD15A_51C0_u64, 0xC0FF_EE23, 0x9E37_79D4, 0xBAD5_BACA] {
        let mut bits = seed;
        for tick in 0..128 {
            let global = Row::generated(&mut bits);
            let rows = [ScopedRows::generated(&mut bits), ScopedRows::generated(&mut bits)];
            let available = next(&mut bits) % 8;
            let mut library = Library { items: (1..=6).map(item).collect(), ..Library::default() };
            let empty = library
                .create_playlist(PlaylistEdit {
                    name: Some("Empty synthetic list".into()),
                    items: Some(Vec::new()),
                    ..PlaylistEdit::default()
                })
                .unwrap();
            library.placement.default = global.assignment(empty);
            library.placement.safe_default = global.safe;
            for (scope, scoped) in scopes.iter().zip(&rows) {
                scoped.install(&mut library, scope, empty);
            }
            for entry in &mut library.items {
                let n = entry.id.as_u128();
                if n <= 3 && available & (1 << u32::try_from(n - 1).unwrap()) == 0 || n == 5 {
                    entry.availability = Availability::Unavailable;
                }
            }
            // Deliberately model stale serialized cursor/safe history after
            // source disappearance: projection must not trust missing UUIDs.
            library.items.retain(|entry| entry.id != id(6));
            let folder = library.create_folder("synthetic sealed".into());
            library.set_folder_flags(folder, Some(true), Some(true));
            library.move_items(&[id(4)], Some(folder));
            let before = serde_json::to_vec(&library).unwrap();
            for (scope, scoped) in scopes.iter().zip(&rows) {
                for raw in [scope.lower.as_str(), scope.upper.as_str(), "", "*", "ffffffff-ffff-4fff-8fff-ffffffffffff"]
                {
                    let observed = scope.observed(raw);
                    let (origin, wanted) = scoped.expected(scope, raw, global);
                    let selected = library.raw_scoped_binding(Some(observed));
                    assert_eq!(actual_origin(selected.origin), origin, "seed {seed:x} tick {tick} raw {raw}");
                    assert_eq!(selected.assignment, &wanted.assignment(empty));
                    assert_eq!(selected.safe, wanted.safe);
                    for (reveal, unlocked) in [(false, false), (false, true), (true, false), (true, true)] {
                        let actual = library.effective_wallpaper_for_scope(Some(observed), reveal, unlocked);
                        assert_eq!(
                            actual,
                            expected_visible(wanted, reveal, available),
                            "seed {seed:x} tick {tick} raw {raw}"
                        );
                    }
                }
            }
            for reveal in [false, true] {
                assert_eq!(
                    library.effective_wallpaper_for_scope(None, reveal, false),
                    expected_visible(global, reveal, available)
                );
            }
            assert_eq!(
                serde_json::to_vec(&library).unwrap(),
                before,
                "projection must not rewrite persisted scope or cursor"
            );
        }
    }
}

#[test]
fn nonbinding_legacy_alias_preserved_but_actual_bound_alias_blocks_exact_legacy() {
    let scope = CaseScope::new(1);
    let mut lib = Library { items: (1..=3).map(item).collect(), ..Library::default() };
    let empty = lib
        .create_playlist(PlaylistEdit {
            name: Some("Synthetic bound empty".into()),
            items: Some(Vec::new()),
            ..PlaylistEdit::default()
        })
        .unwrap();
    lib.placement.default.item = Some(id(3));
    lib.placement.spaces.insert(scope.lower.clone(), Assignment { item: Some(id(1)), ..Assignment::default() });
    lib.placement.safe.insert(scope.lower.clone(), id(2));
    lib.placement.spaces.insert(
        scope.upper.clone(),
        Assignment { geometry_override: Some(proto::Geometry::default()), ..Assignment::default() },
    );
    lib.placement.safe.insert(scope.upper.clone(), id(3));
    let before = serde_json::to_vec(&lib).unwrap();
    let exact = lib.raw_scoped_binding(Some(scope.observed(&scope.lower)));
    assert_eq!(actual_origin(exact.origin), Origin::Legacy);
    assert_eq!(exact.assignment.item, Some(id(1)));
    assert_eq!(exact.safe, Some(id(2)));
    let nonbinding = lib.raw_scoped_binding(Some(scope.observed(&scope.upper)));
    assert_eq!(actual_origin(nonbinding.origin), Origin::Global);
    assert_eq!(nonbinding.assignment.item, Some(id(3)));
    assert_eq!(serde_json::to_vec(&lib).unwrap(), before);

    // Empty playlist is still a binding, although it has no cursor.
    // Two actual historical spellings must remain dormant rather than
    // selecting one by ordinal, lowercasing, or borrowing the other's safe history.
    lib.placement.spaces.get_mut(&scope.upper).unwrap().playlist = Some(empty);
    let conflicting = serde_json::to_vec(&lib).unwrap();
    for raw in [&scope.lower, &scope.upper] {
        let binding = lib.raw_scoped_binding(Some(scope.observed(raw)));
        assert_eq!(actual_origin(binding.origin), Origin::Global);
        assert_eq!(binding.assignment.item, Some(id(3)));
        assert_eq!(binding.safe, None);
    }
    assert_eq!(serde_json::to_vec(&lib).unwrap(), conflicting);
    assert_eq!(lib.placement.spaces.len(), 2);
    assert_eq!(lib.placement.safe.len(), 2);
}
