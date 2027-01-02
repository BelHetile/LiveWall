use workshop::search;

#[test]
fn seeded_details_and_search_page_boundaries() {
    let seed = std::env::var("LIVEWALL_QA_SEED").map_or(0x5185_a323_u32, |s| s.parse().expect("u32 seed"));
    eprintln!("LIVEWALL_QA_SEED={seed}");
    let base = br#"{"response":{"result":1,"publishedfiledetails":[]}}"#;
    let mut state = seed;
    for step in 0..192 {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let mut input = base.to_vec();
        let at = usize::try_from(state).unwrap() % input.len();
        match step % 4 {
            0 => input.truncate(at),
            1 => input[at] ^= 1,
            2 => input.extend_from_slice(base),
            _ => {}
        }
        if let Ok(entries) = search::parse_details(&input) {
            assert!(entries.is_empty(), "empty detail fixture acquired a wallpaper, step {step}");
        }
        let _page = search::parse(&String::from_utf8_lossy(&input), 1);
    }
}
