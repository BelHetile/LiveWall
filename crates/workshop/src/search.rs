use std::collections::HashMap;
use std::fmt::Write;

pub use proto::{WorkshopKind as Kind, WorkshopSort as Sort};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::{APP, Error};

pub const DETAILS_URL: &str = "https://api.steampowered.com/ISteamRemoteStorage/GetPublishedFileDetails/v1/";
pub const BROWSE_URL: &str = "https://steamcommunity.com/workshop/browse/";
const PAGE_SIZE: u32 = 30;
const MAX_DETAIL_ITEMS: usize = 100;
const DATA_MARK: &str = "id=\"valve-ssr-data\"";
const BROWSE_KEY: &str = "workshop_browse";
const EVERYONE: &str = "Everyone";
const PREVIEW_WIDTH: u32 = 480;
const MAX_PREVIEW_URL: usize = 4096;
const IMAGE_HOST: &str = "images.steamusercontent.com";
const LEGACY_IMAGE_HOSTS: [&str; 2] = ["steamuserimages-a.akamaihd.net", "steamusercontent-a.akamaihd.net"];

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Query {
    pub text: String,
    pub kind: Kind,
    /// A Steam Workshop tag (not a translated display name); empty means all categories.
    pub category: String,
    pub sort: Sort,
    pub mature: bool,
    pub page: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub id: u64,
    pub title: String,
    pub kind: Kind,
    pub preview: Option<String>,
    pub bytes: u64,
    pub subscriptions: u64,
    pub mature: bool,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub author_id: Option<u64>,
    /// Unix timestamps in seconds. Missing dates are not the Unix epoch.
    #[serde(default)]
    pub created_at: Option<u64>,
    #[serde(default)]
    pub updated_at: Option<u64>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub favorites: u64,
    #[serde(default)]
    pub views: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Page {
    pub entries: Vec<Entry>,
    pub page: u32,
    pub pages: u32,
    pub total: u64,
}

fn kind_of(tags: &[String]) -> Option<Kind> {
    let has = |name: &str| tags.iter().any(|tag| tag == name);
    // Apps are made for Windows.
    if has("Application") {
        return None;
    }
    let known = [("Scene", Kind::Scene), ("Video", Kind::Video), ("Web", Kind::Web)];
    return Some(known.into_iter().find(|(name, _)| has(name)).map_or(Kind::Any, |(_, kind)| kind));
}

fn encoded(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    return out;
}

impl Query {
    /// Direct ID lookups use Steam's details endpoint, which does not apply browse filters.
    pub fn accepts(&self, entry: &Entry) -> bool {
        let has_tag = |tag: &str| entry.tags.iter().any(|value| value.eq_ignore_ascii_case(tag));
        let category = self.category.trim();
        return (self.kind == Kind::Any || entry.kind == self.kind)
            && (category.is_empty() || has_tag(category))
            && (self.mature || (!entry.mature && has_tag(EVERYONE)));
    }

    pub fn url(&self) -> String {
        let text = self.text.trim();
        let sort = match self.sort {
            Sort::Relevance if !text.is_empty() => "textsearch",
            Sort::Relevance | Sort::Trending => "trend",
            Sort::Popular => "totaluniquesubscribers",
            Sort::Newest => "mostrecent",
            Sort::Updated => "lastupdated",
        };
        let mut tags = String::new();
        match self.kind {
            Kind::Any => tags.push_str("&excludedtags%5B%5D=Application"),
            Kind::Scene => tags.push_str("&requiredtags%5B%5D=Scene"),
            Kind::Video => tags.push_str("&requiredtags%5B%5D=Video"),
            Kind::Web => tags.push_str("&requiredtags%5B%5D=Web"),
        }
        let category = self.category.trim();
        if !category.is_empty() {
            let _ = write!(tags, "&requiredtags%5B%5D={}", encoded(category));
        }
        if !self.mature {
            let _ = write!(tags, "&requiredtags%5B%5D={EVERYONE}");
        }
        let (text, page) = (encoded(text), self.page.max(1));
        return format!(
            "{BROWSE_URL}?appid={APP}&searchtext={text}&browsesort={sort}&days=7\
             &section=readytouseitems{tags}&p={page}&numperpage={PAGE_SIZE}"
        );
    }
}

fn loose<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    return Ok(match Value::deserialize(deserializer)? {
        Value::Number(number) => number.as_u64().unwrap_or(0),
        Value::String(text) => text.parse().unwrap_or(0),
        _ => 0,
    });
}

#[derive(Debug, Deserialize)]
struct Tag {
    #[serde(default)]
    tag: String,
}

#[derive(Debug, Deserialize)]
struct Listed {
    #[serde(deserialize_with = "loose")]
    publishedfileid: u64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    preview_url: String,
    #[serde(default, deserialize_with = "loose")]
    file_size: u64,
    #[serde(default, deserialize_with = "loose")]
    subscriptions: u64,
    #[serde(default)]
    tags: Vec<Tag>,
    #[serde(default, deserialize_with = "loose")]
    creator: u64,
    #[serde(default, deserialize_with = "loose")]
    time_created: u64,
    #[serde(default, deserialize_with = "loose")]
    time_updated: u64,
    #[serde(default, deserialize_with = "loose")]
    favorited: u64,
    #[serde(default, deserialize_with = "loose")]
    views: u64,
    short_description: Option<String>,
    description: Option<String>,
}

impl Listed {
    fn entry(self) -> Option<Entry> {
        let tags: Vec<String> = self.tags.into_iter().map(|tag| tag.tag).filter(|tag| !tag.trim().is_empty()).collect();
        let description = [self.short_description, self.description].into_iter().flatten().find_map(|value| {
            let text = value.trim();
            if text.is_empty() {
                return None;
            }
            // Full descriptions on the details endpoint can be very long. This is a plain-text preview.
            let mut chars = text.chars();
            let mut excerpt: String = chars.by_ref().take(2048).collect();
            if chars.next().is_some() {
                excerpt.push('…');
            }
            return Some(excerpt);
        });
        let title = self.title.trim();
        return Some(Entry {
            id: Some(self.publishedfileid).filter(|id| *id > 0)?,
            kind: kind_of(&tags)?,
            title: if title.is_empty() { self.publishedfileid.to_string() } else { title.to_string() },
            preview: Some(self.preview_url).filter(|url| is_preview_url(url)),
            bytes: self.file_size,
            subscriptions: self.subscriptions,
            mature: tags.iter().any(|tag| tag == "Mature" || tag == "Questionable"),
            author: None,
            author_id: (self.creator != 0).then_some(self.creator),
            created_at: (self.time_created != 0).then_some(self.time_created),
            updated_at: (self.time_updated != 0).then_some(self.time_updated),
            tags,
            description,
            favorites: self.favorited,
            views: self.views,
        });
    }
}

#[derive(Debug, Deserialize)]
struct Found {
    total_count: u64,
    #[serde(default)]
    current_page: u32,
    #[serde(default)]
    total_pages: u32,
    #[serde(default)]
    results: Vec<Listed>,
}

fn embedded(html: &str) -> Option<Vec<Value>> {
    let start = html.find(DATA_MARK)?;
    let start = start + html[start..].find('>')? + 1;
    let end = start + html[start..].find("</script>")?;
    let data: Value = serde_json::from_str(&html[start..end]).ok()?;
    let mut queries: Value = serde_json::from_str(data.pointer("/renderContext/queryData")?.as_str()?).ok()?;
    return Some(std::mem::take(queries.get_mut("queries")?.as_array_mut()?));
}

fn as_number(value: &Value) -> Option<u64> {
    return value.as_u64().or_else(|| value.as_str()?.parse().ok());
}

fn check_result(code: Option<&Value>) -> Result<(), Error> {
    return match code.map(as_number) {
        None | Some(Some(1)) => Ok(()),
        Some(Some(_)) => Err(Error::Unavailable),
        Some(None) => Err(Error::Unreadable),
    };
}

pub fn parse(html: &str, page: u32) -> Result<Page, Error> {
    let mut authors = HashMap::new();
    let mut found: Option<Found> = None;
    for mut query in embedded(html).ok_or(Error::Unreadable)? {
        match query.pointer("/queryKey/0").and_then(Value::as_str) {
            Some(BROWSE_KEY) if found.is_none() => {
                let data = query.pointer_mut("/state/data").ok_or(Error::Unreadable)?.take();
                check_result(data.get("eresult"))?;
                // The server should only send one requested page. Do not build
                // unbounded card data even from a response within the byte cap.
                if data.get("results").and_then(Value::as_array).is_some_and(|items| items.len() > PAGE_SIZE as usize) {
                    return Err(Error::Unreadable);
                }
                found = Some(serde_json::from_value(data).map_err(|_| Error::Unreadable)?);
            }
            Some("PlayerLinkDetails") => {
                // Steam ships these public player summaries in the same page; no profile requests or API key needed.
                let Some(player) = query.pointer("/state/data/public_data") else { continue };
                let Some(id) = player.get("steamid").and_then(as_number) else { continue };
                let Some(name) = player.get("persona_name").and_then(Value::as_str) else { continue };
                if !name.trim().is_empty() {
                    authors.insert(id, name.trim().to_owned());
                }
            }
            _ => {}
        }
    }
    let found = found.ok_or(Error::Unreadable)?;
    let entries = found.results.into_iter().filter_map(Listed::entry).map(|mut entry| {
        entry.author = entry.author_id.and_then(|id| authors.get(&id).cloned());
        return entry;
    });
    return Ok(Page {
        entries: entries.collect(),
        page: if found.current_page == 0 { page.max(1) } else { found.current_page },
        pages: found.total_pages,
        total: found.total_count,
    });
}

pub fn details_body(ids: &[u64]) -> String {
    let mut body = format!("itemcount={}", ids.len());
    for (index, id) in ids.iter().enumerate() {
        let _ = write!(body, "&publishedfileids%5B{index}%5D={id}");
    }
    return body;
}

pub fn parse_details(json: &[u8]) -> Result<Vec<Entry>, Error> {
    let root: Value = serde_json::from_slice(json).map_err(|_| Error::Unreadable)?;
    check_result(root.pointer("/response/result"))?;
    let list = root.pointer("/response/publishedfiledetails").and_then(Value::as_array).ok_or(Error::Unreadable)?;
    if list.len() > MAX_DETAIL_ITEMS {
        return Err(Error::Unreadable);
    }
    let ours = |item: &&Value| {
        item.get("consumer_app_id").and_then(as_number) == Some(u64::from(APP))
            && item.get("result").is_none_or(|value| as_number(value) == Some(1))
    };
    let listed = list.iter().filter(ours).filter_map(|item| serde_json::from_value::<Listed>(item.clone()).ok());
    return Ok(listed.filter_map(Listed::entry).collect());
}

// Require the literal HTTPS authority; no userinfo, IP, custom port, wildcard
// subdomain, trailing dot, backslash, whitespace or escaped host can pass this.
fn preview_host(url: &str) -> Option<&str> {
    if url.len() > MAX_PREVIEW_URL || !url.bytes().all(|byte| byte.is_ascii_graphic() && !matches!(byte, b'\\' | b'#'))
    {
        return None;
    }
    let (host, path) = url.strip_prefix("https://")?.split_once('/')?;
    if !path.starts_with("ugc/") {
        return None;
    }
    let known = host.eq_ignore_ascii_case(IMAGE_HOST)
        || LEGACY_IMAGE_HOSTS.iter().any(|known| host.eq_ignore_ascii_case(known));
    return known.then_some(host);
}

/// Only official Valve UGC CDN URLs are suitable for native Workshop previews.
pub fn is_preview_url(url: &str) -> bool {
    return preview_host(url).is_some();
}

pub fn small_preview(url: &str) -> String {
    return sized_preview(url, PREVIEW_WIDTH);
}

pub fn sized_preview(url: &str, width: u32) -> String {
    if !preview_host(url).is_some_and(|host| host.eq_ignore_ascii_case(IMAGE_HOST)) {
        return url.to_string();
    }
    let width = width.clamp(128, 1024);
    let (base, query) = url.split_once('?').unwrap_or((url, ""));
    // Steam metadata sometimes includes sizing parameters already. Do not
    // request an old dimension or pass a second ambiguous sizing parameter.
    let mut query: Vec<&str> = query
        .split('&')
        .filter(|part| !part.is_empty())
        .filter(|part| {
            let key = part.split_once('=').map_or(*part, |(key, _)| key);
            !["imw", "imh", "ima", "impolicy", "letterbox"].iter().any(|known| key.eq_ignore_ascii_case(known))
        })
        .collect();
    let resize = format!("imw={width}&ima=fit&impolicy=Letterbox&letterbox=false");
    query.push(&resize);
    return format!("{base}?{}", query.join("&"));
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn item(id: &str, title: &str, tags: &[&str]) -> Value {
        let tags: Vec<Value> = tags.iter().map(|tag| json!({ "tag": tag })).collect();
        return json!({
            "publishedfileid": id, "title": title, "file_size": "14892923", "subscriptions": 7, "tags": tags,
            "preview_url": "https://images.steamusercontent.com/ugc/1/2/",
        });
    }

    fn html(data: &Value) -> String {
        let queries = json!({ "queries": [
            { "queryKey": ["apphub", 1], "state": { "data": {} } },
            { "queryKey": ["PlayerLinkDetails", "91"], "state": { "data": {
                "public_data": { "steamid": "91", "persona_name": " First Author " }
            } } },
            { "queryKey": ["workshop_browse", {}], "state": { "data": data } },
        ] });
        let root = json!({ "renderContext": { "queryData": queries.to_string() } });
        return format!("<html><script id=\"valve-ssr-data\" type=\"application/json\">{root}</script></html>");
    }

    #[test]
    fn a_page_lists_what_livewall_can_show() {
        let data = json!({ "total_count": 382, "total_pages": 13, "results": [
            item("3263183365", " Rain ", &["Scene", "Everyone"]),
            item("2", "Clip", &["Video", "Mature"]),
            item("3", "Game", &["Application"]),
            item("4", "", &["Web"]),
        ] });
        let page = parse(&html(&data), 2).expect("page");
        assert_eq!((page.page, page.pages, page.total, page.entries.len()), (2, 13, 382, 3));
        let rain = &page.entries[0];
        assert_eq!((rain.id, rain.title.as_str(), rain.kind), (3_263_183_365, "Rain", Kind::Scene));
        assert_eq!((rain.bytes, rain.subscriptions, rain.mature), (14_892_923, 7, false));
        assert_eq!((page.entries[1].kind, page.entries[1].mature), (Kind::Video, true));
        assert_eq!(
            (page.entries[2].title.as_str(), page.entries[2].kind),
            ("4", Kind::Web),
            "an unnamed item shows its number"
        );
        assert_eq!(parse(&html(&json!({ "total_count": 0 })), 1), Ok(Page { page: 1, ..Page::default() }));
    }

    #[test]
    fn previews_use_the_matching_public_author_and_useful_metadata() {
        let mut lake = item("721000", "Lake", &["Video", "Everyone", "Nature"]);
        lake["creator"] = json!(91);
        lake["time_created"] = json!("1600000000");
        lake["time_updated"] = json!(1_700_000_000);
        lake["short_description"] = json!(" A still lake ");
        lake["favorited"] = json!("4");
        lake["views"] = json!(12);
        let mut other = item("721001", "Night", &["Scene"]);
        other["creator"] = json!("92");
        let page = parse(
            &html(&json!({
                "current_page": 2, "total_count": 40, "total_pages": 2, "results": [lake, other]
            })),
            9,
        )
        .expect("parsed");
        let first = &page.entries[0];
        assert_eq!(page.page, 2, "use the page Steam actually served");
        assert_eq!((first.author_id, first.author.as_deref()), (Some(91), Some("First Author")));
        assert_eq!((first.created_at, first.updated_at), (Some(1_600_000_000), Some(1_700_000_000)));
        assert_eq!((first.description.as_deref(), first.favorites, first.views), (Some("A still lake"), 4, 12));
        assert_eq!(first.tags, ["Video", "Everyone", "Nature"]);
        assert_eq!((page.entries[1].author.as_deref(), page.entries[1].created_at), (None, None));
    }

    #[test]
    fn a_direct_lookup_respects_the_same_filters_as_browsing() {
        let data = json!({ "total_count": 3, "results": [
            item("721000", "Lake", &["Scene", "Everyone", "Nature"]),
            item("721001", "Storm", &["Scene", "Mature", "Nature"]),
            item("721002", "Retro", &["Scene", "Everyone", "Retro"])
        ] });
        let page = parse(&html(&data), 1).expect("parsed");
        let query = Query { category: " nature ".into(), kind: Kind::Scene, ..Query::default() };
        assert!(query.accepts(&page.entries[0]));
        assert!(!query.accepts(&page.entries[1]));
        assert!(!query.accepts(&page.entries[2]));
        assert!(Query { mature: true, ..query.clone() }.accepts(&page.entries[1]));
        assert!(!Query { kind: Kind::Web, ..query }.accepts(&page.entries[0]));
    }

    #[test]
    fn a_changed_page_is_an_error() {
        for text in ["", "<html></html>", "<script id=\"valve-ssr-data\">{}</script>", "<script id=\"valve-ssr-data\">"]
        {
            assert_eq!(parse(text, 1), Err(Error::Unreadable), "{text}");
        }
    }

    #[test]
    fn queries_become_addresses() {
        let query = Query { text: " синий кот & co ".into(), kind: Kind::Scene, page: 3, ..Query::default() };
        let url = query.url();
        assert!(url.contains("appid=431960") && url.contains("&p=3&"), "{url}");
        assert!(url.contains("searchtext=%D1%81%D0%B8%D0%BD%D0%B8%D0%B9%20%D0%BA%D0%BE%D1%82%20%26%20co&"), "{url}");
        assert!(url.contains("browsesort=textsearch") && url.contains("requiredtags%5B%5D=Scene"), "{url}");
        assert!(url.contains("requiredtags%5B%5D=Everyone"), "{url}");
        let all = Query { mature: true, sort: Sort::Popular, ..Query::default() }.url();
        assert!(all.contains("excludedtags%5B%5D=Application") && !all.contains("Everyone"), "{all}");
        assert!(all.contains("browsesort=totaluniquesubscribers") && all.contains("&p=1&"), "{all}");
        assert!(Query::default().url().contains("browsesort=trend"), "nothing to match without words");
        let tagged = Query { category: " Pixel art&x ".into(), sort: Sort::Updated, ..Query::default() }.url();
        assert!(tagged.contains("requiredtags%5B%5D=Pixel%20art%26x&"));
        assert!(tagged.contains("browsesort=lastupdated"));
    }

    #[test]
    fn details_name_single_items() {
        assert_eq!(details_body(&[5, 6]), "itemcount=2&publishedfileids%5B0%5D=5&publishedfileids%5B1%5D=6");
        let mut known = item("5", "Lake", &["Scene"]);
        known["consumer_app_id"] = json!(APP);
        let mut foreign = item("6", "Map", &["Scene"]);
        foreign["consumer_app_id"] = json!(730);
        let answer = json!({ "response": { "publishedfiledetails": [known, foreign, { "publishedfileid": "7", "result": 9 }] } });
        let entries = parse_details(answer.to_string().as_bytes()).expect("details");
        assert_eq!(entries.iter().map(|entry| entry.id).collect::<Vec<_>>(), [5]);
        assert_eq!(parse_details(b"[]"), Err(Error::Unreadable));
    }

    #[test]
    fn service_errors_are_not_empty_searches() {
        let data = json!({ "eresult": 16, "total_count": 0, "total_pages": 0 });
        assert_eq!(parse(&html(&data), 1), Err(Error::Unavailable));
        let bad = br#"{"response":{"result":"16","publishedfiledetails":[]}}"#;
        assert_eq!(parse_details(bad), Err(Error::Unavailable));
        let ok = br#"{"response":{"result":1,"publishedfiledetails":[]}}"#;
        assert_eq!(parse_details(ok), Ok(Vec::new()));
    }

    #[test]
    fn previews_are_asked_for_in_a_small_size() {
        assert!(small_preview("https://images.steamusercontent.com/ugc/1/").contains("?imw=480&"));
        assert!(small_preview("https://images.steamusercontent.com/ugc/1/?a=b").contains("?a=b&imw=480&"));
        assert_eq!(small_preview("https://example.com/a.png"), "https://example.com/a.png");
        let other = "https://example.com/steamusercontent.com/a.png";
        assert_eq!(small_preview(other), other);
        assert!(
            sized_preview("https://images.steamusercontent.com/ugc/1/?imw=4096&a=b", 768).contains("?a=b&imw=768&")
        );
        assert!(!sized_preview("https://images.steamusercontent.com/ugc/1/?imw=4096", 768).contains("4096"));
        assert!(sized_preview("https://images.steamusercontent.com/ugc/1/", u32::MAX).contains("?imw=1024&"));
    }

    #[test]
    fn preview_url_rejects_untrusted_or_ambiguous_destinations() {
        for url in [
            "https://images.steamusercontent.com/ugc/123/abc/",
            "https://IMAGES.STEAMUSERCONTENT.COM/ugc/123/abc/?a=b",
            "https://steamuserimages-a.akamaihd.net/ugc/123/abc/",
            "https://steamusercontent-a.akamaihd.net/ugc/123/abc/",
        ] {
            assert!(is_preview_url(url), "{url}");
        }
        for url in [
            "http://images.steamusercontent.com/ugc/a",
            "https://images.steamusercontent.com.evil.example/ugc/a",
            "https://evil.images.steamusercontent.com/ugc/a",
            "https://images.steamusercontent.com@127.0.0.1/ugc/a",
            "https://evil.example/ugc/images.steamusercontent.com",
            "https://images.steamusercontent.com:443/ugc/a",
            "https://images.steamusercontent.com./ugc/a",
            "https://images.steamusercontent.com%40evil.example/ugc/a",
            "https://user:pass@images.steamusercontent.com/ugc/a",
            "https://images.steamusercontent.com/redirect",
            "https://images.steamusercontent.com/ugc/a#other",
            "https://images.steamusercontent.com/ugc/a b",
            r"https://images.steamusercontent.com\@127.0.0.1/ugc/a",
            "https://[::1]/ugc/a",
            "file:///tmp/ugc/a",
        ] {
            assert!(!is_preview_url(url), "{url}");
        }
        assert!(!is_preview_url(&format!("https://images.steamusercontent.com/ugc/{}", "a".repeat(4096))));
    }

    #[test]
    fn overfilled_pages_and_detail_batches_are_not_rendered() {
        let single = item("721000", "Lake", &["Video", "Everyone"]);
        let oversized_page = json!({"total_count": 31, "results": vec![single.clone(); 31]});
        assert_eq!(parse(&html(&oversized_page), 1), Err(Error::Unreadable));
        let oversized_details = json!({"response": {"publishedfiledetails": vec![single; MAX_DETAIL_ITEMS + 1]}});
        assert_eq!(parse_details(oversized_details.to_string().as_bytes()), Err(Error::Unreadable));
    }

    #[test]
    fn untrusted_preview_does_not_remove_other_workshop_metadata() {
        let mut bad = item("721000", "Lake", &["Video", "Everyone", "Nature"]);
        bad["preview_url"] = json!("https://evil.example/image");
        let page = parse(&html(&json!({"total_count": 1, "results": [bad]})), 1).expect("parsed");
        assert_eq!(page.entries[0].title, "Lake");
        assert_eq!(page.entries[0].preview, None);
    }
}
