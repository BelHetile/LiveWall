use std::fmt::Write;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::{APP, Error};

pub const DETAILS_URL: &str = "https://api.steampowered.com/ISteamRemoteStorage/GetPublishedFileDetails/v1/";
const BROWSE_URL: &str = "https://steamcommunity.com/workshop/browse/";
const PAGE_SIZE: u32 = 30;
const DATA_MARK: &str = "id=\"valve-ssr-data\"";
const BROWSE_KEY: &str = "workshop_browse";
const EVERYONE: &str = "Everyone";
const PREVIEW_WIDTH: u32 = 480;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    #[default]
    Any,
    Scene,
    Video,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Sort {
    #[default]
    Relevance,
    Trending,
    Popular,
    Newest,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Query {
    pub text: String,
    pub kind: Kind,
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
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Page {
    pub entries: Vec<Entry>,
    pub page: u32,
    pub pages: u32,
    pub total: u64,
}

impl Kind {
    fn from_tags(tags: &[String]) -> Option<Self> {
        let has = |name: &str| tags.iter().any(|tag| tag == name);
        if has("Web") || has("Application") {
            return None;
        }
        return Some(match (has("Scene"), has("Video")) {
            (true, _) => Self::Scene,
            (false, true) => Self::Video,
            (false, false) => Self::Any,
        });
    }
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
    pub fn url(&self) -> String {
        let text = self.text.trim();
        let sort = match self.sort {
            Sort::Relevance if !text.is_empty() => "textsearch",
            Sort::Relevance | Sort::Trending => "trend",
            Sort::Popular => "totaluniquesubscribers",
            Sort::Newest => "mostrecent",
        };
        let mut tags = String::new();
        match self.kind {
            Kind::Any => tags.push_str("&excludedtags%5B%5D=Web&excludedtags%5B%5D=Application"),
            Kind::Scene => tags.push_str("&requiredtags%5B%5D=Scene"),
            Kind::Video => tags.push_str("&requiredtags%5B%5D=Video"),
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
}

impl Listed {
    fn entry(self) -> Option<Entry> {
        let tags: Vec<String> = self.tags.into_iter().map(|tag| tag.tag).collect();
        let title = self.title.trim();
        return Some(Entry {
            id: Some(self.publishedfileid).filter(|id| *id > 0)?,
            kind: Kind::from_tags(&tags)?,
            title: if title.is_empty() { self.publishedfileid.to_string() } else { title.to_string() },
            preview: Some(self.preview_url).filter(|url| url.starts_with("https://")),
            bytes: self.file_size,
            subscriptions: self.subscriptions,
            mature: tags.iter().any(|tag| tag == "Mature" || tag == "Questionable"),
        });
    }
}

#[derive(Debug, Deserialize)]
struct Found {
    #[serde(default)]
    total_count: u64,
    #[serde(default)]
    total_pages: u32,
    #[serde(default)]
    results: Vec<Listed>,
}

fn embedded(html: &str) -> Option<Value> {
    let start = html.find(DATA_MARK)?;
    let start = start + html[start..].find('>')? + 1;
    let end = start + html[start..].find("</script>")?;
    let data: Value = serde_json::from_str(&html[start..end]).ok()?;
    let queries: Value = serde_json::from_str(data.pointer("/renderContext/queryData")?.as_str()?).ok()?;
    let browse =
        |query: &&Value| query.pointer("/queryKey/0").and_then(Value::as_str).is_some_and(|key| key == BROWSE_KEY);
    return queries.get("queries")?.as_array()?.iter().find(browse)?.pointer("/state/data").cloned();
}

pub fn parse(html: &str, page: u32) -> Result<Page, Error> {
    let data = embedded(html).ok_or(Error::Unreadable)?;
    let found: Found = serde_json::from_value(data).map_err(|_| Error::Unreadable)?;
    return Ok(Page {
        entries: found.results.into_iter().filter_map(Listed::entry).collect(),
        page: page.max(1),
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
    let list = root.pointer("/response/publishedfiledetails").and_then(Value::as_array).ok_or(Error::Unreadable)?;
    let ours = |item: &&Value| item.get("consumer_app_id").and_then(Value::as_u64) == Some(u64::from(APP));
    let listed = list.iter().filter(ours).filter_map(|item| serde_json::from_value::<Listed>(item.clone()).ok());
    return Ok(listed.filter_map(Listed::entry).collect());
}

pub fn small_preview(url: &str) -> String {
    if !url.contains("steamusercontent.com") {
        return url.to_string();
    }
    let gap = if url.contains('?') { '&' } else { '?' };
    return format!("{url}{gap}imw={PREVIEW_WIDTH}&ima=fit&impolicy=Letterbox&letterbox=false");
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
            item("3", "Site", &["Web"]),
            item("4", "", &["Scene"]),
        ] });
        let page = parse(&html(&data), 2).expect("page");
        assert_eq!((page.page, page.pages, page.total, page.entries.len()), (2, 13, 382, 3));
        let rain = &page.entries[0];
        assert_eq!((rain.id, rain.title.as_str(), rain.kind), (3_263_183_365, "Rain", Kind::Scene));
        assert_eq!((rain.bytes, rain.subscriptions, rain.mature), (14_892_923, 7, false));
        assert_eq!((page.entries[1].kind, page.entries[1].mature), (Kind::Video, true));
        assert_eq!(page.entries[2].title, "4", "an unnamed item shows its number");
        assert_eq!(parse(&html(&json!({ "total_count": 0 })), 1), Ok(Page { page: 1, ..Page::default() }));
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
        assert!(all.contains("excludedtags%5B%5D=Web") && !all.contains("Everyone"), "{all}");
        assert!(all.contains("browsesort=totaluniquesubscribers") && all.contains("&p=1&"), "{all}");
        assert!(Query::default().url().contains("browsesort=trend"), "nothing to match without words");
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
    fn previews_are_asked_for_in_a_small_size() {
        assert!(small_preview("https://images.steamusercontent.com/ugc/1/").contains("?imw=480&"));
        assert!(small_preview("https://images.steamusercontent.com/ugc/1/?a=b").contains("?a=b&imw=480&"));
        assert_eq!(small_preview("https://example.com/a.png"), "https://example.com/a.png");
    }
}
