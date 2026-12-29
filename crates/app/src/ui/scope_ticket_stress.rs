//! Independent unbound logical and physically bound primary scope oracles.
//! Pure represented tickets are not native setter authorization; the
//! production App additionally compares a fresh complete inventory.
use super::{PrimaryScopeTicket, Scope, ScopeTicket, remap_scope};
use proto::ApplyTarget;

fn next(bits: &mut u64) -> u64 {
    *bits ^= *bits << 13;
    *bits ^= *bits >> 7;
    *bits ^= *bits << 17;
    *bits
}

fn unique_index(topology: &[String], name: &str) -> Option<usize> {
    if name.is_empty() || name == "*" {
        return None;
    }
    let indices: Vec<_> = (0..topology.len()).filter(|&i| topology[i] == name).collect();
    if indices.len() == 1 { Some(indices[0]) } else { None }
}

fn expected_ticket(scope: Scope, before: &[String], after: &[String]) -> Option<(ApplyTarget, bool)> {
    if before != after {
        return None;
    }
    match scope {
        Scope::All => Some((ApplyTarget::Default, true)),
        Scope::Space(index) => {
            let name = before.get(index)?;
            if unique_index(before, name) != Some(index) {
                return None;
            }
            Some((ApplyTarget::Space { space: name.clone() }, false))
        }
    }
}

fn expected_remap(scope: Scope, before: &[String], after: &[String]) -> Option<Scope> {
    match scope {
        Scope::All => Some(Scope::All),
        Scope::Space(index) => {
            let name = before.get(index)?;
            if unique_index(before, name) != Some(index) {
                return None;
            }
            unique_index(after, name).map(Scope::Space)
        }
    }
}

fn synthetic_topology(bits: &mut u64) -> Vec<String> {
    let count = usize::try_from(next(bits) % 6).unwrap();
    let mut keys: Vec<String> = (0..count).map(|i| format!("fixture-space-{i}")).collect();
    match next(bits) % 5 {
        0 if !keys.is_empty() => keys[0] = String::new(),
        1 if !keys.is_empty() => keys[0] = "*".into(),
        2 if keys.len() > 1 => keys[1] = keys[0].clone(),
        3 => keys.reverse(),
        _ => {}
    }
    keys
}

#[test]
fn seeded_delayed_tickets_and_visual_remaps_match_independent_exact_key_oracle() {
    for seed in [0xD15A_51C0_u64, 0xC0FF_EE23, 0x9E37_79D4, 0xBAD5_BACA] {
        let mut bits = seed;
        for tick in 0..192 {
            let before = synthetic_topology(&mut bits);
            let mut after = before.clone();
            match next(&mut bits) % 7 {
                0 => {}
                1 => after.reverse(),
                2 if !after.is_empty() => {
                    after.remove(0);
                }
                3 => after.insert(0, "fixture-added".into()),
                4 if !after.is_empty() => after.push(after[0].clone()),
                5 if !after.is_empty() => after[0] = "*".into(),
                _ => after = synthetic_topology(&mut bits),
            }
            let scopes = std::iter::once(Scope::All).chain((0..=before.len()).map(Scope::Space));
            for scope in scopes {
                let ticket = ScopeTicket::capture(scope, &before);
                assert_eq!(
                    ticket.is_some(),
                    expected_ticket(scope, &before, &before).is_some(),
                    "seed {seed:x} tick {tick} capture scope"
                );
                if let Some(ticket) = ticket {
                    let wire = serde_json::to_string(&ticket).unwrap();
                    let represented: ScopeTicket = serde_json::from_str(&wire).unwrap();
                    assert_eq!(
                        represented.destination(&after),
                        expected_ticket(scope, &before, &after),
                        "seed {seed:x} tick {tick} delayed scope"
                    );
                    if expected_ticket(scope, &before, &after).is_none() {
                        assert!(represented.resolve(&after).is_none(), "must not fall back to all");
                    }
                }
                assert!(
                    remap_scope(scope, &before, &after) == expected_remap(scope, &before, &after),
                    "seed {seed:x} tick {tick} retained visual scope"
                );
            }
        }
    }
}

#[test]
fn represented_command_with_unknown_space_or_malformed_variant_cannot_become_default() {
    let topology = vec!["fixture-a".to_owned(), "fixture-b".to_owned()];
    for key in ["", "*", "different"] {
        let wire = serde_json::json!({"target":"space","key":key,"topology":topology.clone()});
        let ticket: ScopeTicket = serde_json::from_value(wire).unwrap();
        assert!(ticket.destination(&topology).is_none());
    }
    for value in [
        serde_json::json!({"target":"bogus","topology":topology.clone()}),
        serde_json::json!({"target":"space","key":"fixture-a","topology":topology.clone(),"extra":false}),
        serde_json::json!({"target":0,"topology":topology.clone()}),
        serde_json::json!({"target":"all","topology":"fixture-a"}),
    ] {
        assert!(serde_json::from_value::<ScopeTicket>(value).is_err());
    }
    let duplicate = r#"{"target":"space","key":"fixture-a","key":"fixture-b","topology":["fixture-a","fixture-b"]}"#;
    assert!(serde_json::from_str::<ScopeTicket>(duplicate).is_err());
}

fn primary(display: u64, observation: u64) -> PrimaryScopeTicket {
    PrimaryScopeTicket {
        display: format!("12345678-abcd-4abc-8abc-{display:012x}"),
        observation: serde_json::from_value(serde_json::json!(observation)).unwrap(),
    }
}

#[test]
fn seeded_bound_tickets_never_cross_changed_primary_or_observation_even_with_identical_spaces() {
    for seed in [0xC101_2011_u64, 0xC101_2012, 0xC101_2013, 0xC101_2014] {
        let mut bits = seed;
        for tick in 1..=96_u64 {
            let before = synthetic_topology(&mut bits);
            let mut after = before.clone();
            match next(&mut bits) % 4 {
                1 => after.reverse(),
                2 => after.push("fixture-later".into()),
                3 if !after.is_empty() => {
                    after.remove(0);
                }
                _ => {}
            }
            let shown = primary(1, tick);
            let changed_display = primary(2, tick);
            let changed_revision = primary(1, tick + 1);
            let returned = primary(1, tick + 2);
            let scopes = std::iter::once(Scope::All).chain((0..=before.len()).map(Scope::Space));
            for scope in scopes {
                for captured in [Some(&shown), None] {
                    let expected_capture = expected_ticket(scope, &before, &before)
                        .filter(|_| matches!(scope, Scope::All) || captured.is_some());
                    let ticket = ScopeTicket::capture_bound(scope, &before, captured);
                    assert_eq!(ticket.is_some(), expected_capture.is_some(), "seed {seed:x} tick {tick}");
                    let Some(ticket) = ticket else { continue };
                    let (target, _) = expected_capture.unwrap();
                    assert_eq!(
                        ScopeTicket::capture_target_bound(&target, &before, captured),
                        Some(ticket.clone()),
                        "explicit target and visible Space must bind the same authority"
                    );
                    let encoded = serde_json::to_string(&ticket).unwrap();
                    let represented: ScopeTicket = serde_json::from_str(&encoded).unwrap();
                    for authority in
                        [Some(&shown), Some(&changed_display), Some(&changed_revision), Some(&returned), None]
                    {
                        for actual_spaces in [&before, &after] {
                            let expected = expected_ticket(scope, &before, actual_spaces).filter(|_| {
                                matches!(scope, Scope::All) || (captured.is_some() && captured == authority)
                            });
                            assert_eq!(
                                represented.destination_bound(actual_spaces, authority),
                                expected,
                                "seed {seed:x} tick {tick} authority {authority:?}"
                            );
                            if expected.is_none() {
                                assert!(represented.resolve_bound(actual_spaces, authority).is_none());
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn represented_space_with_missing_or_conflicting_nested_proof_cannot_become_default() {
    let spaces = vec!["12345678-abcd-4abc-8abc-000000000101".to_owned()];
    let actual = primary(1, 10);
    let valid = ScopeTicket::capture_bound(Scope::Space(0), &spaces, Some(&actual)).unwrap();
    let wire = serde_json::to_value(valid).unwrap();
    for missing in [true, false] {
        let mut edited = wire.clone();
        let fields = edited.as_object_mut().unwrap();
        if missing {
            fields.remove("primary");
        } else {
            fields.insert("primary".into(), serde_json::Value::Null);
        }
        let ticket: ScopeTicket = serde_json::from_value(edited).unwrap();
        assert!(ticket.destination_bound(&spaces, Some(&actual)).is_none());
    }
    for proof in [
        serde_json::json!({"display": actual.display.clone()}),
        serde_json::json!({"observation": 10}),
        serde_json::json!({"display": actual.display.clone(), "observation": 10, "unknown": false}),
        serde_json::json!({"display": actual.display.clone(), "observation": "10"}),
    ] {
        let mut edited = wire.clone();
        edited["primary"] = proof;
        assert!(serde_json::from_value::<ScopeTicket>(edited).is_err());
    }
    let mut stale = wire;
    stale["primary"] = serde_json::to_value(primary(1, 9)).unwrap();
    let ticket: ScopeTicket = serde_json::from_value(stale).unwrap();
    assert!(ticket.destination_bound(&spaces, Some(&actual)).is_none());
    // An All ticket may never hide a contradictory Space authority payload.
    let malformed = serde_json::json!({
        "target": "all", "topology": spaces,
        "primary": serde_json::to_value(&actual).unwrap()
    });
    assert!(serde_json::from_value::<ScopeTicket>(malformed).is_err());
}
