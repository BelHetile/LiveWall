//! Parsing and refresh rules shared by settings and inspector controls.

pub fn number(input: &str, suffix: &str) -> Option<f64> {
    if input.len() > 128 {
        return None;
    }
    let text = input.trim();
    let text = text.strip_suffix(suffix).unwrap_or(text).trim_end();
    let text = text.replace('−', "-").replace(',', ".");
    let digits = text.strip_prefix(['+', '-']).unwrap_or(&text);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    text.parse::<f64>().ok().filter(|n| n.is_finite())
}

pub fn seconds(input: &str) -> Option<f64> {
    if input.len() > 128 {
        return None;
    }
    let Some((minutes, tail)) = input.trim().split_once(':') else {
        return number(input, "").filter(|v| *v >= 0.0);
    };
    let whole = tail.split(['.', ',']).next()?;
    if minutes.is_empty()
        || !minutes.bytes().all(|b| b.is_ascii_digit())
        || whole.is_empty()
        || whole.len() > 2
        || !tail.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b','))
    {
        return None;
    }
    let remainder = number(tail, "")?;
    let value = minutes.parse::<f64>().ok()?.mul_add(60.0, remainder);
    (remainder < 60.0 && value.is_finite()).then_some(value)
}

pub fn scene_time_known(requested: Option<f32>, ready: Option<f64>, pending: Option<f32>) -> bool {
    requested.is_some_and(|time| {
        pending.is_some_and(|queued| queued.to_bits() == time.to_bits())
            || ready.is_some_and(|shown| shown.to_bits() == f64::from(time).to_bits())
    })
}

pub fn unfinished(editing: bool, current: &str, settled: &str) -> bool {
    editing && current != settled
}

pub fn same_inspector_target<T: Copy + Eq>(current: Option<T>, captured: T) -> bool {
    current == Some(captured)
}

pub fn bound_item<T: Copy + Eq>(selected: Option<T>, rendered: Option<T>) -> Option<T> {
    rendered.filter(|id| same_inspector_target(selected, *id))
}

pub fn transport_labels(silent: bool, playing: bool) -> [(&'static str, &'static str); 2] {
    [
        if silent { ("speaker.slash.fill", "Unmute") } else { ("speaker.wave.2.fill", "Mute") },
        if playing { ("pause.fill", "Pause Preview") } else { ("play.fill", "Play Preview") },
    ]
}

pub fn toggle_mute<T: Copy + Eq>(
    selected: Option<T>,
    sender: Option<T>,
    muted: bool,
    volume: f64,
) -> Option<(bool, f64)> {
    bound_item(selected, sender)?;
    let silence = !muted && volume > 0.0;
    let volume = if !silence && volume <= 0.0 { 0.6 } else { volume };
    Some((silence, volume))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finishing_the_same_scene_time_does_not_restart_the_still() {
        let first = Some(7.5);
        assert!(!scene_time_known(first, None, None));
        assert!(scene_time_known(first, None, first), "Return then leaving the field before the render finishes");
        assert!(scene_time_known(first, Some(7.5), None));
        assert!(!scene_time_known(Some(9.0), None, first), "a different time supersedes queued work");
        assert!(!scene_time_known(first, None, None), "failure or selection change permits another render");
        assert!(!scene_time_known(None, None, None), "invalid input still gets an explanation");
    }

    fn rng(default: u32) -> impl FnMut() -> u32 {
        let mut state = std::env::var("LIVEWALL_QA_SEED").map_or(default, |v| v.parse().expect("decimal seed"));
        assert_ne!(state, 0);
        println!("reproduce with LIVEWALL_QA_SEED={state}");
        move || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state
        }
    }

    #[test]
    fn symbol_buttons_describe_the_next_action_in_each_state() {
        for silent in [false, true] {
            for playing in [false, true] {
                let [sound, play] = transport_labels(silent, playing);
                assert_eq!(sound.1, if silent { "Unmute" } else { "Mute" });
                assert_eq!(play.1, if playing { "Pause Preview" } else { "Play Preview" });
                assert_ne!(sound.0, sound.1);
                assert_ne!(play.0, play.1);
            }
        }
    }

    #[test]
    fn detached_buttons_and_filtered_items_cannot_target_a_new_selection() {
        let cases = [None, Some(1), Some(2)];
        for selected in cases {
            for rendered in cases {
                let allowed = selected.into_iter().find(|id| Some(*id) == rendered);
                assert_eq!(bound_item(selected, rendered), allowed);
            }
        }
    }

    #[test]
    fn mute_requires_the_current_button_and_unmutes_zero_volume_in_one_click() {
        let a = Some(1);
        let b = Some(2);
        for (selection, sender) in [(b, a), (None, a), (a, None), (None, None)] {
            assert_eq!(toggle_mute(selection, sender, false, 0.4), None);
        }
        for muted in [false, true] {
            assert_eq!(toggle_mute(a, a, muted, 0.0), Some((false, 0.6)));
        }
        assert_eq!(toggle_mute(a, a, false, 0.4), Some((true, 0.4)));
        assert_eq!(toggle_mute(a, a, true, 0.4), Some((false, 0.4)));
    }

    #[test]
    fn disallowed_characters_cannot_join_separate_digits_or_change_units() {
        for s in ["1e2", "1abc2", "2 px", "12%3", "12%%", "1 2", "--3", "2,3.4", "−", ".", "INF", "NaN"] {
            assert_eq!(number(s, "%"), None, "{s}");
        }
        assert_eq!(number(&"1".repeat(4096), "%"), None);
        for s in ["1:02:03", "-1:20", "1:60", "1:099", "1:0x2", "1: 2", "1.5:00", "-1"] {
            assert_eq!(seconds(s), None, "{s}");
        }
        assert_eq!(seconds("2:03,50"), Some(123.5));
        assert_eq!(number(" −1,25 px ", "px"), Some(-1.25));
    }

    #[test]
    fn localized_values_round_trip_and_mutations_never_merge_digits() {
        let mut next = rng(0xc2b7_9081);
        for _ in 0..4096 {
            let count = i32::try_from(next() % 100_001).unwrap() - 50_000;
            let unit = ["px", "%", "ms", "×"][(next() % 4) as usize];
            let mark = if next() & 1 == 0 { "." } else { "," };
            let scaled = f64::from(count) / 100.0;
            let buffer = format!("{scaled:.2}").replace('.', mark);
            assert_eq!(number(&format!("{buffer} {unit}"), unit), Some(scaled));
            assert_eq!(number(&format!("{buffer}x7 {unit}"), unit), None);
            let ticks = next() % 8_640_000;
            let timestamp = format!("{}:{:02}{mark}{:02}", ticks / 6000, ticks / 100 % 60, ticks % 100);
            let restored = seconds(&timestamp).unwrap();
            assert!((restored * 100.0 - f64::from(ticks)).abs() < 1e-8);
        }
    }

    #[test]
    fn queued_edits_are_bound_to_selection_and_progress_preserves_unfinished_text() {
        let mut next = rng(0x7365_1bd2);
        let mut selected = Some(0_usize);
        let mut saved = [0; 7];
        let mut model = saved;
        let mut settled = "0".to_owned();
        let mut editor: Option<String> = None;
        let mut pending = Vec::new();
        for step in 1..8192 {
            match next() % 7 {
                0 | 1 => {
                    let i = (next() % 8) as usize;
                    selected = (i < 7).then_some(i);
                    editor = None;
                    if let Some(id) = selected {
                        settled = saved[id].to_string();
                    }
                }
                2 | 3 if selected.is_some() => editor = Some(format!("{step}")),
                4 => {
                    if let (Some(id), Some(text)) = (selected, editor.take()) {
                        pending.push((id, text.parse::<i32>().unwrap()));
                        settled = text;
                    }
                }
                5 if !pending.is_empty() => {
                    let (id, value) = pending.swap_remove((next() as usize) % pending.len());
                    if same_inspector_target(selected, id) {
                        saved[id] = value;
                    }
                    if let Some(current) = selected.filter(|i| *i == id) {
                        model[current] = value;
                    }
                }
                _ => {
                    if let Some(id) = selected {
                        let expect = editor.clone();
                        let current = editor.as_ref().unwrap_or(&settled);
                        if !unfinished(editor.is_some(), current, &settled) {
                            settled = saved[id].to_string();
                            if let Some(text) = &mut editor {
                                text.clone_from(&settled);
                            }
                        }
                        if let Some(draft) = expect {
                            assert_eq!(editor.as_ref(), Some(&draft));
                        }
                    }
                }
            }
            assert_eq!(saved, model, "interrupted at step {step}");
        }
    }
}
