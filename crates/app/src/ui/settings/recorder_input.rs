#[derive(Debug, PartialEq, Eq)]
pub enum Key {
    Capture,
    Start,
    Next,
    Previous,
    Forward,
}

pub fn key(recording: bool, code: u16, modified: bool, shift: bool) -> Key {
    if recording {
        return Key::Capture;
    }
    match (code, modified, shift) {
        (0x24 | 0x31 | 0x4c, false, false) => Key::Start,
        (0x30, false, false) => Key::Next,
        (0x30, false, true) => Key::Previous,
        _ => Key::Forward,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn idle_keyboard_focus_never_records_a_shortcut_without_activation() {
        for code in 0..128 {
            for modified in [false, true] {
                for shift in [false, true] {
                    assert_eq!(key(true, code, modified, shift), Key::Capture);
                    let idle = key(false, code, modified, shift);
                    assert_ne!(idle, Key::Capture);
                    if modified {
                        assert_eq!(idle, Key::Forward);
                    }
                }
            }
        }
        assert_eq!(key(false, 0x30, false, false), Key::Next);
        assert_eq!(key(false, 0x30, false, true), Key::Previous);
        assert_eq!(key(false, 0x31, false, false), Key::Start);
        assert_eq!(key(false, 0x24, false, false), Key::Start);
        assert_eq!(key(false, 5, false, false), Key::Forward);
    }
}
