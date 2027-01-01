use crate::browse::{Kind, is_asset, json_string, json_u64, kind_from_tags};
use crate::error::{Error, Result};
use crate::html::{strip_tags, unescape};
use crate::http::{Http, ITEM_PAGE_BODY_LIMIT};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

pub const DETAILS_URL: &str =
    "https://api.steampowered.com/ISteamRemoteStorage/GetPublishedFileDetails/v1/";
pub const ITEM_PAGE_URL: &str = "https://steamcommunity.com/sharedfiles/filedetails/?id=";
pub const COMMENT_URL: &str = "https://steamcommunity.com/comment/PublishedFile_Public/render/";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Details {
    pub id: u64,
    pub title: String,
    pub description: String,
    pub creator_id: String,
    pub creator_name: Option<String>,
    pub preview_url: String,
    pub size: u64,
    pub subscriptions: u64,
    pub favorited: u64,
    pub views: u64,
    pub time_created: i64,
    pub time_updated: i64,
    pub tags: Vec<String>,
    pub kind: Option<Kind>,
    pub rating_stars: Option<u8>,
    pub ratings_count: Option<u64>,
    pub required_items: Vec<u64>,
    pub filename: String,
    pub content_manifest: u64,
    pub consumer_app_id: u32,
}

impl Details {
    pub fn is_asset(&self) -> bool {
        return is_asset(&self.tags);
    }

    pub fn kind(&self) -> Option<Kind> {
        return kind_from_tags(&self.tags);
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ItemPage {
    pub rating_stars: Option<u8>,
    pub ratings_count: Option<u64>,
    pub required_items: Vec<u64>,
    pub creator_name: Option<String>,
}

pub fn details_form(id: u64) -> Vec<(String, String)> {
    return vec![
        ("itemcount".to_string(), "1".to_string()),
        ("publishedfileids[0]".to_string(), id.to_string()),
    ];
}

pub async fn published_details(http: &Http, id: u64) -> Result<Details> {
    let text = http.post_form(DETAILS_URL, &details_form(id)).await?;
    return parse_published_details(&text, id);
}

pub fn details_form_many(ids: &[u64]) -> Vec<(String, String)> {
    let mut form = vec![("itemcount".to_string(), ids.len().to_string())];
    for (index, id) in ids.iter().enumerate() {
        form.push((format!("publishedfileids[{index}]"), id.to_string()));
    }
    return form;
}

pub async fn published_details_many(http: &Http, ids: &[u64]) -> Result<Vec<Details>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut result = Vec::with_capacity(ids.len());
    for batch in ids.chunks(100) {
        let text = http
            .post_form(DETAILS_URL, &details_form_many(batch))
            .await?;
        let root: serde_json::Value = serde_json::from_str(&text)?;
        let list = root
            .get("response")
            .and_then(|value| value.get("publishedfiledetails"))
            .and_then(|value| value.as_array())
            .ok_or_else(|| Error::Parse("publishedfiledetails missing".to_string()))?;
        for entry in list {
            if let Some(details) = parse_detail_entry(entry) {
                result.push(details);
            }
        }
    }
    return Ok(result);
}

fn parse_detail_entry(entry: &serde_json::Value) -> Option<Details> {
    let id = json_u64(entry.get("publishedfileid"))?;
    let result = json_u64(entry.get("result")).unwrap_or(0);
    if result != 1 {
        return None;
    }
    let consumer_app_id =
        u32::try_from(json_u64(entry.get("consumer_app_id")).unwrap_or(431_960)).unwrap_or(0);
    if consumer_app_id != 431_960 {
        return None;
    }
    let tags: Vec<String> = entry
        .get("tags")
        .and_then(|value| value.as_array())
        .map(|tags| {
            tags.iter()
                .filter_map(|tag| match tag {
                    serde_json::Value::String(name) => Some(name.clone()),
                    other => other.get("tag").and_then(json_string),
                })
                .collect()
        })
        .unwrap_or_default();
    let kind = kind_from_tags(&tags);
    Some(Details {
        id,
        title: entry
            .get("title")
            .and_then(json_string)
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| id.to_string()),
        description: entry
            .get("description")
            .and_then(json_string)
            .unwrap_or_default(),
        creator_id: entry
            .get("creator")
            .and_then(json_string)
            .unwrap_or_default(),
        creator_name: None,
        preview_url: entry
            .get("preview_url")
            .and_then(json_string)
            .unwrap_or_default(),
        size: json_u64(entry.get("file_size")).unwrap_or(0),
        subscriptions: json_u64(entry.get("subscriptions")).unwrap_or(0),
        favorited: json_u64(entry.get("favorited")).unwrap_or(0),
        views: json_u64(entry.get("views")).unwrap_or(0),
        time_created: entry
            .get("time_created")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0),
        time_updated: entry
            .get("time_updated")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0),
        tags,
        kind,
        rating_stars: None,
        ratings_count: None,
        required_items: Vec::new(),
        filename: entry
            .get("filename")
            .and_then(json_string)
            .unwrap_or_default(),
        content_manifest: json_u64(entry.get("hcontent_file")).unwrap_or(0),
        consumer_app_id,
    })
}

pub fn parse_published_details(text: &str, wanted: u64) -> Result<Details> {
    let root: serde_json::Value = serde_json::from_str(text)?;
    let list = root
        .get("response")
        .and_then(|value| value.get("publishedfiledetails"))
        .and_then(|value| value.as_array())
        .ok_or_else(|| Error::Parse("publishedfiledetails missing".to_string()))?;
    let entry = list
        .iter()
        .find(|entry| json_u64(entry.get("publishedfileid")) == Some(wanted))
        .or_else(|| list.first())
        .ok_or(Error::NotFound(wanted))?;
    return parse_detail_entry(entry).ok_or(Error::NotFound(wanted));
}

pub async fn item_page(http: &Http, id: u64) -> Result<ItemPage> {
    let url = format!("{ITEM_PAGE_URL}{id}");
    let html = http.get_limited(&url, ITEM_PAGE_BODY_LIMIT).await?;
    return Ok(parse_item_page(&html));
}

pub fn parse_item_page(html: &str) -> ItemPage {
    let stars = stars_regex()
        .captures(html)
        .and_then(|captures| captures.get(1))
        .and_then(|value| value.as_str().parse::<u8>().ok());
    let ratings_count = num_ratings_regex().captures(html).and_then(|captures| {
        let text = captures.get(1)?.as_str();
        parse_ratings_text(text)
    });
    let mut required_items = Vec::new();
    if let Some(start) = html.find(r#"id="RequiredItems""#) {
        let rest = &html[start..];
        let end = rest
            .find("<!-- created by -->")
            .map_or_else(|| rest.len().min(4000), |value| value.min(4000));
        for captures in required_item_regex().captures_iter(&rest[..end]) {
            if let Some(value) = captures.get(1)
                && let Ok(id) = value.as_str().parse::<u64>()
                && !required_items.contains(&id)
            {
                required_items.push(id);
            }
        }
    }
    let creator_name = creator_regex().captures(html).and_then(|captures| {
        let text = strip_tags(captures.get(1)?.as_str());
        let line = text.lines().next().unwrap_or("").trim();
        (!line.is_empty()).then(|| line.to_string())
    });
    return ItemPage {
        rating_stars: stars,
        ratings_count,
        required_items,
        creator_name,
    };
}

fn parse_ratings_text(text: &str) -> Option<u64> {
    let digits: String = text.chars().filter(char::is_ascii_digit).collect();
    if !digits.is_empty() {
        return digits.parse::<u64>().ok();
    }
    if text.to_ascii_lowercase().contains("not enough") {
        return Some(0);
    }
    return None;
}

pub async fn details(http: &Http, id: u64) -> Result<Details> {
    let mut details = published_details(http, id).await?;
    if let Ok(page) = item_page(http, id).await {
        details.rating_stars = page.rating_stars;
        details.ratings_count = page.ratings_count;
        details.required_items = page.required_items;
        details.creator_name = page.creator_name;
    }
    if details.creator_name.is_none() && !details.creator_id.is_empty() {
        details.creator_name = creator_name(http, &details.creator_id).await.ok();
    }
    return Ok(details);
}

pub async fn creator_name(http: &Http, creator_id: &str) -> Result<String> {
    if creator_id.is_empty() || !creator_id.chars().all(|c| c.is_ascii_digit()) {
        return Err(Error::InvalidInput(
            "creator id must be numeric".to_string(),
        ));
    }
    let url = format!("https://steamcommunity.com/profiles/{creator_id}/?xml=1");
    let xml = http.get_limited(&url, 512 * 1024).await?;
    let captures = profile_name_regex()
        .captures(&xml)
        .ok_or_else(|| Error::Parse("steamID missing from profile xml".to_string()))?;
    let raw = captures
        .get(1)
        .map(|value| value.as_str())
        .ok_or_else(|| Error::Parse("steamID missing from profile xml".to_string()))?;
    let name = raw
        .trim()
        .strip_prefix("<![CDATA[")
        .and_then(|value| value.strip_suffix("]]>"))
        .unwrap_or(raw.trim());
    return Ok(unescape(name).trim().to_string());
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Comment {
    pub id: String,
    pub author: String,
    pub author_id: String,
    pub timestamp: i64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommentPage {
    pub total: u64,
    pub start: u32,
    pub comments: Vec<Comment>,
}

pub fn comment_url(creator_id: &str, item_id: u64, start: u32, count: u32) -> Result<String> {
    if creator_id.is_empty() || !creator_id.chars().all(|c| c.is_ascii_digit()) {
        return Err(Error::InvalidInput(
            "creator id must be numeric".to_string(),
        ));
    }
    let count = count.clamp(1, 50);
    return Ok(format!(
        "{COMMENT_URL}{creator_id}/{item_id}/?start={start}&count={count}"
    ));
}

pub async fn comments(
    http: &Http,
    creator_id: &str,
    item_id: u64,
    start: u32,
    count: u32,
) -> Result<CommentPage> {
    let url = comment_url(creator_id, item_id, start, count)?;
    let text = http.get(&url).await?;
    return parse_comments(&text);
}

pub fn parse_comments(text: &str) -> Result<CommentPage> {
    let root: serde_json::Value = serde_json::from_str(text)?;
    if root.get("success").and_then(serde_json::Value::as_bool) != Some(true) {
        return Err(Error::Parse("comment thread not successful".to_string()));
    }
    let total = json_u64(root.get("total_count")).unwrap_or(0);
    let start = u32::try_from(json_u64(root.get("start")).unwrap_or(0)).unwrap_or(0);
    let html = root
        .get("comments_html")
        .and_then(|value| value.as_str())
        .unwrap_or("");
    return Ok(CommentPage {
        total,
        start,
        comments: parse_comment_html(html),
    });
}

fn parse_comment_html(html: &str) -> Vec<Comment> {
    let id_matches: Vec<regex::Captures> = comment_id_regex().captures_iter(html).collect();
    let mut comments = Vec::new();
    for (index, captures) in id_matches.iter().enumerate() {
        let Some(whole) = captures.get(0) else {
            continue;
        };
        let Some(id_match) = captures.get(1) else {
            continue;
        };
        let block_start = whole.start();
        let block_end = id_matches
            .get(index + 1)
            .and_then(|next| next.get(0))
            .map_or(html.len(), |next| next.start());
        let block = &html[block_start..block_end];
        let author = author_regex()
            .captures(block)
            .and_then(|cap| cap.get(1))
            .map(|value| strip_tags(value.as_str()))
            .unwrap_or_default();
        let author_id = author_id_regex()
            .captures(block)
            .and_then(|cap| cap.get(1))
            .map(|value| value.as_str().to_string())
            .unwrap_or_default();
        let timestamp = timestamp_regex()
            .captures(block)
            .and_then(|cap| cap.get(1))
            .and_then(|value| value.as_str().parse::<i64>().ok())
            .unwrap_or(0);
        let text = comment_text_regex()
            .captures(block)
            .and_then(|cap| cap.get(1))
            .map(|value| strip_tags(value.as_str()))
            .unwrap_or_default();
        comments.push(Comment {
            id: id_match.as_str().to_string(),
            author,
            author_id,
            timestamp,
            text,
        });
    }
    return comments;
}

fn stars_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    return RE.get_or_init(|| {
        Regex::new(r#"fileRatingDetails"><img src="[^"]*/([1-5])-star_large\.png"#)
            .expect("stars regex")
    });
}

fn num_ratings_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    return RE
        .get_or_init(|| Regex::new("class=\"numRatings\">([^<]*)<").expect("num ratings regex"));
}

fn required_item_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    return RE.get_or_init(|| {
        Regex::new(
            r#"href="https://steamcommunity\.com/(?:workshop|sharedfiles)/filedetails/\?id=(\d+)"#,
        )
        .expect("required item regex")
    });
}

fn creator_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    return RE.get_or_init(|| {
        Regex::new(r#"(?s)class="friendBlockContent">(.*?)<"#).expect("creator regex")
    });
}

fn profile_name_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    return RE
        .get_or_init(|| Regex::new(r"(?s)<steamID>(.*?)</steamID>").expect("profile name regex"));
}

fn comment_id_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    return RE.get_or_init(|| Regex::new("id=\"comment_(\\d+)\"").expect("comment id regex"));
}

fn author_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    return RE.get_or_init(|| {
        Regex::new(r"(?s)commentthread_author_link[^>]*>(.*?)</a>").expect("author regex")
    });
}

fn author_id_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    return RE.get_or_init(|| {
        Regex::new(
            r#"commentthread_author_link"[^>]*href="https://steamcommunity\.com/profiles/(\d+)"#,
        )
        .expect("author id regex")
    });
}

fn timestamp_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    return RE.get_or_init(|| {
        Regex::new(r#"commentthread_comment_timestamp"[^>]*data-timestamp="(\d+)""#)
            .expect("timestamp regex")
    });
}

fn comment_text_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    return RE.get_or_init(|| {
        Regex::new(r#"(?s)class="commentthread_comment_text"[^>]*>(.*?)</div>"#)
            .expect("comment text regex")
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn details_form_has_itemcount_and_id() {
        assert_eq!(
            details_form(884_307_090),
            vec![
                ("itemcount".to_string(), "1".to_string()),
                ("publishedfileids[0]".to_string(), "884307090".to_string())
            ]
        );
    }

    #[test]
    fn published_details_parses_tags_description_and_size() {
        let text = r#"{"response":{"result":1,"resultcount":1,"publishedfiledetails":[
            {"publishedfileid":"3866330784","result":1,"creator":"76561199664720330","consumer_app_id":431960,"file_size":"1919999","hcontent_file":"123456","preview_url":"https://images.example/p.gif","title":"Starcraft","description":"line1\nline2","time_created":10,"time_updated":20,"subscriptions":5,"favorited":2,"views":9,"tags":["Animal","Scene","Preset"]}
        ]}}"#;
        let details = parse_published_details(text, 3_866_330_784).expect("details");
        assert_eq!(details.title, "Starcraft");
        assert_eq!(details.description, "line1\nline2");
        assert_eq!(details.size, 1_919_999);
        assert_eq!(details.content_manifest, 123_456);
        assert_eq!(details.kind(), Some(Kind::Preset));
        assert_eq!(details.creator_id, "76561199664720330");
    }

    #[test]
    fn published_details_missing_result_is_not_found() {
        let text = r#"{"response":{"result":1,"resultcount":1,"publishedfiledetails":[{"publishedfileid":"999","result":9}]}}"#;
        assert!(matches!(
            parse_published_details(text, 999),
            Err(Error::NotFound(999))
        ));
    }

    #[test]
    fn item_page_parses_stars_ratings_creator_and_required_items() {
        let html = r#"
            <div class="fileRatingDetails"><img src="https://x/5-star_large.png?v=2" /></div>
            <div class="numRatings">128,174 ratings</div>
            <div class="friendBlockContent">
                Player One<br>
                <span class="friendSmallText">In-Game</span>
            </div>
            <div class="requiredItemsContainer" id="RequiredItems">
                <a href="https://steamcommunity.com/workshop/filedetails/?id=3122339805" target="_blank"><div class="requiredItem">Pixels</div></a>
                <a href="https://steamcommunity.com/workshop/filedetails/?id=3122339805" target="_blank"><div class="requiredItem">Pixels</div></a>
            </div>
            <!-- created by -->
            <a href="https://steamcommunity.com/workshop/filedetails/?id=42">not required</a>
        "#;
        let page = parse_item_page(html);
        assert_eq!(page.rating_stars, Some(5));
        assert_eq!(page.ratings_count, Some(128_174));
        assert_eq!(page.creator_name.as_deref(), Some("Player One"));
        assert_eq!(page.required_items, vec![3_122_339_805]);
    }

    #[test]
    fn unrated_item_page() {
        let html = r#"<div class="fileRatingDetails"><img src="https://x/not-yet_large.png?v=2" /></div>
            <div class="numRatings">Not enough ratings</div>"#;
        let page = parse_item_page(html);
        assert_eq!(page.rating_stars, None);
        assert_eq!(page.ratings_count, Some(0));
        assert!(page.required_items.is_empty());
    }

    #[test]
    fn comment_url_clamps_count_and_checks_creator() {
        assert_eq!(
            comment_url("76561198091998981", 884_307_090, 20, 999).expect("url"),
            "https://steamcommunity.com/comment/PublishedFile_Public/render/76561198091998981/884307090/?start=20&count=50"
        );
        assert!(matches!(
            comment_url("abc", 1, 0, 1),
            Err(Error::InvalidInput(_))
        ));
    }

    #[test]
    fn comments_parse_blocks() {
        let html = r#"{"success":true,"start":0,"total_count":2,"comments_html":"<div class=\"commentthread_comment \" id=\"comment_101\"><a class=\"hoverunderline commentthread_author_link\" href=\"https://steamcommunity.com/profiles/76561198000000001\"><bdi>Alice</bdi></a><div class=\"commentthread_comment_timestamp\" data-timestamp=\"1797701354\">19 Dec</div><div class=\"commentthread_comment_text\" id=\"comment_content_101\">Hello &amp; <b>welcome</b><br>line two</div></div><div class=\"commentthread_comment \" id=\"comment_102\"><a class=\"hoverunderline commentthread_author_link\" href=\"https://steamcommunity.com/profiles/76561198000000002\"><bdi>Bob</bdi></a><div class=\"commentthread_comment_timestamp\" data-timestamp=\"1797701400\">19 Dec</div><div class=\"commentthread_comment_text\" id=\"comment_content_102\">Second</div></div>"}"#;
        let page = parse_comments(html).expect("comments");
        assert_eq!(page.total, 2);
        assert_eq!(page.start, 0);
        assert_eq!(page.comments.len(), 2);
        assert_eq!(page.comments[0].id, "101");
        assert_eq!(page.comments[0].author, "Alice");
        assert_eq!(page.comments[0].author_id, "76561198000000001");
        assert_eq!(page.comments[0].timestamp, 1_797_701_354);
        assert_eq!(page.comments[0].text, "Hello & welcome\nline two");
        assert_eq!(page.comments[1].author, "Bob");
        assert_eq!(page.comments[1].text, "Second");
    }

    #[test]
    fn failed_comment_thread_is_an_error() {
        assert!(matches!(
            parse_comments(r#"{"success":false}"#),
            Err(Error::Parse(_))
        ));
    }
}
