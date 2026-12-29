//! Independent primary-only logical scope oracle. Exact ordered topology is
//! a temporary guard, not physical display/WindowServer authority or ABA
//! protection; a later typed inventory revision must cover that case.
use super::{Scope, ScopeTicket, remap_scope};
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
