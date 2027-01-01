use regex::Regex;
use std::sync::OnceLock;

pub fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos..];
        let Some(end) = after.find(';').filter(|end| *end <= 10) else {
            out.push('&');
            rest = &after[1..];
            continue;
        };
        let entity = &after[1..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            "hellip" => Some('…'),
            "mdash" => Some('—'),
            "ndash" => Some('–'),
            "laquo" => Some('«'),
            "raquo" => Some('»'),
            _ => entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .or_else(|| {
                    entity
                        .strip_prefix('#')
                        .and_then(|dec| dec.parse::<u32>().ok())
                })
                .and_then(char::from_u32),
        };
        if let Some(c) = decoded {
            out.push(c);
            rest = &after[end + 1..];
        } else {
            out.push('&');
            rest = &after[1..];
        }
    }
    out.push_str(rest);
    return out;
}

fn tag_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    return RE.get_or_init(|| Regex::new(r"(?s)<[^>]*>").expect("tag regex"));
}

fn br_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    return RE.get_or_init(|| Regex::new(r"(?i)<br\s*/?>").expect("br regex"));
}

pub fn strip_tags(html: &str) -> String {
    let with_breaks = br_regex().replace_all(html, "\n");
    let stripped = tag_regex().replace_all(&with_breaks, "");
    let mut lines: Vec<String> = stripped
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect();
    while lines.first().is_some_and(String::is_empty) {
        lines.remove(0);
    }
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    return unescape(&lines.join("\n"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entities_decode_named_and_numeric() {
        assert_eq!(unescape("a &amp; b &#39;c&#x27; &nbsp;d"), "a & b 'c'  d");
        assert_eq!(unescape("5 &lt; 6 &unknown; 7"), "5 < 6 &unknown; 7");
    }

    #[test]
    fn tags_are_stripped_and_breaks_kept() {
        assert_eq!(
            strip_tags("  <b>Hi</b><br/>there &amp; <i>you</i> "),
            "Hi\nthere & you"
        );
    }
}
