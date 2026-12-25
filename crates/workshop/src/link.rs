const HOST: &str = "steamcommunity.com";
const SHORTEST: usize = 6;

pub fn identifier(text: &str) -> Option<u64> {
    let text = text.trim();
    if text.len() >= SHORTEST && text.chars().all(|letter| letter.is_ascii_digit()) {
        return text.parse().ok();
    }
    if let Some(rest) = text.strip_prefix("steam://url/CommunityFilePage/") {
        return digits(rest);
    }
    let rest = text.strip_prefix("https://").or_else(|| text.strip_prefix("http://")).unwrap_or(text);
    let (host, path) = rest.split_once('/')?;
    if host != HOST && !host.ends_with(&format!(".{HOST}")) {
        return None;
    }
    let (page, query) = path.split_once('?')?;
    if !["sharedfiles/filedetails", "workshop/filedetails"].contains(&page.trim_end_matches('/')) {
        return None;
    }
    let query = query.split('#').next().unwrap_or_default();
    return query.split('&').find_map(|part| part.strip_prefix("id=")).and_then(digits);
}

fn digits(text: &str) -> Option<u64> {
    let end = text.find(|letter: char| !letter.is_ascii_digit()).unwrap_or(text.len());
    return text[..end].parse().ok();
}

pub fn page(id: u64) -> String {
    return format!("https://{HOST}/sharedfiles/filedetails/?id={id}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_in_every_shape_give_the_same_item() {
        for text in [
            "3263183365",
            " https://steamcommunity.com/sharedfiles/filedetails/?id=3263183365 ",
            "https://steamcommunity.com/workshop/filedetails/?l=russian&id=3263183365#comments",
            "steam://url/CommunityFilePage/3263183365",
            "steamcommunity.com/sharedfiles/filedetails?id=3263183365",
        ] {
            assert_eq!(identifier(text), Some(3_263_183_365), "{text}");
        }
        assert_eq!(identifier(&page(42_000_000)), Some(42_000_000));
    }

    #[test]
    fn other_text_is_not_a_link() {
        for text in [
            "",
            "rain",
            "2077",
            "https://example.com/sharedfiles/filedetails/?id=3263183365",
            "https://steamcommunity.com.example.com/sharedfiles/filedetails/?id=3263183365",
            "https://steamcommunity.com/id/someone?id=3263183365",
            "https://steamcommunity.com/sharedfiles/filedetails/?id=",
        ] {
            assert_eq!(identifier(text), None, "{text}");
        }
    }
}
