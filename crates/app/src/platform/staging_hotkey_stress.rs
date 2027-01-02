//! Actual disabled adapter state/counter churn, not a native registration
//! or global staging activation. Every attempted registration is refused
//! even with a valid combo and same item/playlist UUID reuse.
use proto::Modifier;

use super::{HotkeyAction, Hotkeys, ItemId, KeyCombo, RegisterError};

const DEFAULT_SEED: u32 = 0x861c_3ae5;

struct Rng(u32);

impl Rng {
    fn choose(&mut self, len: usize) -> usize {
        assert!(len > 0);
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        usize::try_from(self.0).unwrap() % len
    }
}

fn seed() -> u32 {
    let seed = match std::env::var("LIVEWALL_QA_SEED") {
        Ok(value) => value.parse::<u32>().expect("LIVEWALL_QA_SEED must be a decimal u32"),
        Err(std::env::VarError::NotPresent) => DEFAULT_SEED,
        Err(error) => panic!("invalid LIVEWALL_QA_SEED: {error}"),
    };
    assert_ne!(seed, 0, "LIVEWALL_QA_SEED must be nonzero");
    println!("inert hotkey property seed={seed}; reproduce with LIVEWALL_QA_SEED={seed}");
    seed
}

#[test]
fn seeded_disabled_native_hotkey_churn_never_allocates_or_recognizes_registration() {
    let mut rng = Rng(seed());
    let mut keys = Hotkeys::disabled();
    let initial_counter = keys.next_dynamic;
    let combos = [
        KeyCombo::new("x", vec![Modifier::Command]),
        KeyCombo::new("right", vec![Modifier::Control, Modifier::Option]),
        KeyCombo::new("space", vec![Modifier::Shift]),
        KeyCombo::new("not-a-key", Vec::new()),
    ];
    for tick in 0..4096 {
        let action = HotkeyAction::ALL[rng.choose(HotkeyAction::ALL.len())];
        let id = ItemId::from_u128(u128::try_from(rng.choose(64) + 1).unwrap());
        let combo = &combos[rng.choose(combos.len())];
        match tick % 8 {
            0 => assert_eq!(keys.register(action, combo), Err(RegisterError::Unavailable)),
            1 => assert_eq!(keys.register_item(id, combo), Err(RegisterError::Unavailable)),
            2 => assert_eq!(keys.register_playlist(id, combo), Err(RegisterError::Unavailable)),
            3 => keys.unregister(action),
            4 => keys.unregister_item(id),
            5 => keys.unregister_playlist(id),
            6 => assert!(keys.dynamic_for(initial_counter + u32::try_from(rng.choose(1024)).unwrap()).is_none()),
            _ => assert!(keys.dynamic_for(u32::MAX).is_none()),
        }
        // Actual native-reference/storage counters, not a second fake
        // adapter or reported success. No registration ID ever consumed.
        assert_eq!(keys.next_dynamic, initial_counter);
        assert!(keys.refs.is_empty() && keys.combos.is_empty() && keys.dynamic.is_empty());
        assert!(keys.target.is_null() && keys.handler.is_null());
        assert!(keys.registered_items().is_empty() && keys.registered_playlists().is_empty());
        assert!(HotkeyAction::ALL.iter().all(|action| !keys.is_registered(*action)));
    }
}
