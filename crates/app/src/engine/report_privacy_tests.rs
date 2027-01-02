//! Pure diagnostics projection fixtures: no native windows, readers or setters.
use super::{NodeReport, WindowReport, seal_reports};
use crate::model::{ItemId, ItemKind};

fn window(item: Option<ItemId>) -> WindowReport {
    WindowReport {
        space: "fixture-space".into(),
        display: "fixture-display".into(),
        scale: 1.0,
        number: 1,
        level: 0,
        frame: [0.0, 0.0, 640.0, 480.0],
        is_on_active_space: true,
        active: true,
        can_join_all: false,
        item: item.map(|id| id.to_string()),
        rate: 1.0,
        ready: true,
    }
}

fn node(item: ItemId, kind: ItemKind) -> NodeReport {
    NodeReport { item: item.to_string(), kind, layers: 1, keys: vec!["fixture-space".into()] }
}

#[test]
fn diagnostics_do_not_identify_sealed_or_stale_media_on_actual_windows() {
    let public = ItemId::from_u128(1);
    let sealed = ItemId::from_u128(2);
    let stale = ItemId::from_u128(3);
    let mut windows = [window(Some(public)), window(Some(sealed)), window(Some(stale))];
    let mut nodes = vec![node(public, ItemKind::Image), node(sealed, ItemKind::Video), node(stale, ItemKind::Web)];
    seal_reports(&mut windows, &mut nodes, &[public].into_iter().collect());
    assert_eq!(windows[0].item.as_deref(), Some(public.to_string().as_str()));
    assert!(windows[0].ready);
    assert!((windows[0].rate - 1.0).abs() < f64::EPSILON);
    for hidden in &windows[1..] {
        assert!(hidden.item.is_none());
        assert!(!hidden.ready);
        assert!(hidden.rate.abs() < f64::EPSILON);
    }
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0].item, public.to_string());
    let serialized = serde_json::json!({"windows": windows, "nodes": nodes}).to_string();
    assert!(!serialized.contains(&sealed.to_string()));
    assert!(!serialized.contains(&stale.to_string()));
}

#[test]
fn malformed_diagnostic_identity_is_not_visible() {
    let mut windows = [window(None)];
    windows[0].item = Some("unverified".into());
    let mut nodes = vec![NodeReport {
        item: "unverified".into(),
        kind: ItemKind::Video,
        layers: 1,
        keys: vec!["fixture-space".into()],
    }];
    seal_reports(&mut windows, &mut nodes, &std::collections::HashSet::default());
    assert!(windows[0].item.is_none());
    assert!(!windows[0].ready);
    assert!(nodes.is_empty());
}
