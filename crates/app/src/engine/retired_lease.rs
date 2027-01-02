use std::collections::BTreeMap;

use serde::Deserialize;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Deserialize)]
pub(super) struct RetiredTarget {
    pub(super) display_number: u32,
    pub(super) physical_display: String,
    // Two old sessions on the same display were distinct keys in the former ledger.
    #[serde(flatten)]
    session: BTreeMap<String, serde_json::Value>,
}

pub(super) fn retain_current_rows(rows: &mut Vec<serde_json::Value>) {
    rows.retain(|row| row["target"]["default_authority"].is_null());
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::HashSet;

    #[test]
    fn old_sessions_on_one_screen_remain_distinct_and_all_other_json_is_preserved() {
        let session = |boot: &str| json!({"display_number":1, "physical_display":"physical-a", "boot":boot});
        let old = [session("first"), session("later")];
        let distinct: HashSet<RetiredTarget> = old.iter().map(|one| RetiredTarget::deserialize(one).unwrap()).collect();
        assert_eq!(distinct.len(), 2);
        let fresh = vec![json!({"target":{"space":""}, "extra":[1,2]}), json!({"target":{"default_authority":null}})];
        let mut mixed = fresh.clone();
        mixed.extend(old.into_iter().map(|one| json!({"target":{"default_authority":one}})));
        retain_current_rows(&mut mixed);
        retain_current_rows(&mut mixed);
        assert_eq!(mixed, fresh);
    }
}
