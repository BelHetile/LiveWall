use crate::catalog::{
    FEATURES, GENRES, HIDDEN_TYPES, ITEM_PAGE_SIZE, MAX_PAGE, RATINGS, RESOLUTIONS, TYPES,
};
use crate::error::{Error, Result};
use crate::http::Http;
use proto::{WorkshopQuery, WorkshopSort, WorkshopSpan, WorkshopType, WorkshopView};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub const BROWSE_URL: &str = "https://steamcommunity.com/workshop/browse/";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Scene,
    Video,
    Web,
    Preset,
}

pub fn kind_from_tags(tags: &[String]) -> Option<Kind> {
    if tags.iter().any(|tag| tag == "Preset") {
        return Some(Kind::Preset);
    }
    if tags.iter().any(|tag| tag == "Scene") {
        return Some(Kind::Scene);
    }
    if tags.iter().any(|tag| tag == "Video") {
        return Some(Kind::Video);
    }
    if tags.iter().any(|tag| tag == "Web") {
        return Some(Kind::Web);
    }
    return None;
}

pub fn is_asset(tags: &[String]) -> bool {
    return tags.iter().any(|tag| tag == "Asset");
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchItem {
    pub id: u64,
    pub title: String,
    pub preview_url: String,
    pub short_description: String,
    pub creator_id: String,
    pub creator_name: Option<String>,
    pub size: u64,
    pub tags: Vec<String>,
    pub subscriptions: u64,
    pub favorited: u64,
    pub views: u64,
    pub star_rating: i32,
    pub total_votes: u64,
    pub comments: u64,
    pub time_created: i64,
    pub time_updated: i64,
}

impl SearchItem {
    pub fn kind(&self) -> Option<Kind> {
        return kind_from_tags(&self.tags);
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchPage {
    pub items: Vec<SearchItem>,
    pub page: u32,
    pub pages: u32,
    pub total: u64,
}

fn tag_for_type(value: WorkshopType) -> &'static str {
    match value {
        WorkshopType::Scene => "Scene",
        WorkshopType::Video => "Video",
        WorkshopType::Web => "Web",
        WorkshopType::Preset => "Preset",
    }
}

fn rating_tag(value: proto::WorkshopRating) -> &'static str {
    match value {
        proto::WorkshopRating::Everyone => "Everyone",
        proto::WorkshopRating::Questionable => "Questionable",
        proto::WorkshopRating::Mature => "Mature",
    }
}

pub fn browse_params(query: &WorkshopQuery) -> Result<Vec<(String, String)>> {
    if query.view != WorkshopView::All {
        return Err(Error::SignInRequired);
    }
    for genre in &query.genres {
        if !GENRES.contains(&genre.as_str()) {
            return Err(Error::InvalidInput(format!("unknown genre {genre}")));
        }
    }
    for resolution in &query.resolutions {
        if !RESOLUTIONS.contains(&resolution.as_str()) {
            return Err(Error::InvalidInput(format!(
                "unknown resolution {resolution}"
            )));
        }
    }
    for feature in &query.features {
        if !FEATURES.contains(&feature.as_str()) {
            return Err(Error::InvalidInput(format!("unknown feature {feature}")));
        }
    }
    let mut params: Vec<(String, String)> = Vec::new();
    let mut push = |key: &str, value: &str| {
        params.push((key.to_string(), value.to_string()));
    };
    push("appid", "431960");
    match query.sort {
        WorkshopSort::Popular => {
            push("browsesort", "trend");
            let days = match query.span {
                WorkshopSpan::Today => "1",
                WorkshopSpan::Week => "7",
                WorkshopSpan::Month => "30",
                WorkshopSpan::Year | WorkshopSpan::All => "365",
            };
            push("days", days);
        }
        WorkshopSort::TopRated => push("browsesort", "toprated"),
        WorkshopSort::Recent => push("browsesort", "mostrecent"),
        WorkshopSort::Updated => push("browsesort", "lastupdated"),
        WorkshopSort::Subscribed => push("browsesort", "totaluniquesubscribers"),
    }
    push("section", "readytouseitems");
    let page = query.page.clamp(1, MAX_PAGE);
    push("p", &page.to_string());
    push("numperpage", &ITEM_PAGE_SIZE.to_string());
    let text = query.text.trim();
    if !text.is_empty() {
        push("searchtext", text);
    }
    for hidden in HIDDEN_TYPES {
        push("excludedtags[]", hidden);
    }
    let picked_types: Vec<&str> = query
        .types
        .iter()
        .map(|value| tag_for_type(*value))
        .collect();
    if !picked_types.is_empty() {
        for kind in TYPES {
            if !picked_types.contains(&kind) {
                push("excludedtags[]", kind);
            }
        }
    }
    if !query.genres.is_empty() {
        for genre in GENRES {
            if !query.genres.iter().any(|value| value == genre) {
                push("excludedtags[]", genre);
            }
        }
    }
    if !query.resolutions.is_empty() {
        for resolution in RESOLUTIONS {
            if !query.resolutions.iter().any(|value| value == resolution) {
                push("excludedtags[]", resolution);
            }
        }
    }
    if !query.ratings.is_empty() {
        let picked: Vec<&str> = query
            .ratings
            .iter()
            .map(|value| rating_tag(*value))
            .collect();
        for rating in RATINGS {
            if !picked.contains(&rating) {
                push("excludedtags[]", rating);
            }
        }
    }
    for feature in &query.features {
        push("requiredtags[]", feature);
    }
    return Ok(params);
}

pub fn browse_url(query: &WorkshopQuery) -> Result<String> {
    let params = browse_params(query)?;
    let mut url =
        reqwest::Url::parse(BROWSE_URL).map_err(|error| Error::Parse(error.to_string()))?;
    {
        let mut pairs = url.query_pairs_mut();
        for (key, value) in &params {
            pairs.append_pair(key, value);
        }
    }
    return Ok(url.into());
}

pub async fn search(http: &Http, query: &WorkshopQuery) -> Result<SearchPage> {
    let url = browse_url(query)?;
    let html = http.get(&url).await?;
    return parse_browse(&html);
}

fn script_regex() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    return RE.get_or_init(|| {
        regex::Regex::new(r#"(?s)<script[^>]*id="valve-ssr-data"[^>]*>(.*?)</script>"#)
            .expect("ssr regex")
    });
}

pub fn parse_browse(html: &str) -> Result<SearchPage> {
    let Some(captures) = script_regex().captures(html) else {
        return Err(Error::Parse("valve-ssr-data script not found".to_string()));
    };
    let root: serde_json::Value = serde_json::from_str(&captures[1])?;
    let query_data_text = root
        .get("renderContext")
        .and_then(|value| value.get("queryData"))
        .and_then(|value| value.as_str())
        .ok_or_else(|| Error::Parse("renderContext.queryData missing".to_string()))?;
    let query_data: serde_json::Value = serde_json::from_str(query_data_text)?;
    let queries = query_data
        .get("queries")
        .and_then(|value| value.as_array())
        .ok_or_else(|| Error::Parse("queries missing".to_string()))?;
    let browse = queries
        .iter()
        .find(|query| {
            query
                .get("queryKey")
                .and_then(|key| key.get(0))
                .and_then(|name| name.as_str())
                == Some("workshop_browse")
        })
        .ok_or_else(|| Error::Parse("workshop_browse query missing".to_string()))?;
    let data = browse
        .get("state")
        .and_then(|state| state.get("data"))
        .ok_or_else(|| Error::Parse("workshop_browse data missing".to_string()))?;
    let page = u32::try_from(json_u64(data.get("current_page")).unwrap_or(1)).unwrap_or(u32::MAX);
    let pages = u32::try_from(json_u64(data.get("total_pages")).unwrap_or(0)).unwrap_or(u32::MAX);
    let total = json_u64(data.get("total_count")).unwrap_or(0);
    let mut creators: HashMap<String, String> = HashMap::new();
    if let Some(list) = data
        .get("creator_player_link_details")
        .and_then(|value| value.as_array())
    {
        for entry in list {
            let public = entry.get("public_data").unwrap_or(entry);
            let Some(steamid) = public.get("steamid").and_then(json_string) else {
                continue;
            };
            if let Some(name) = public.get("persona_name").and_then(json_string) {
                creators.insert(steamid, name);
            }
        }
    }
    let results = data
        .get("results")
        .and_then(|value| value.as_array())
        .ok_or_else(|| Error::Parse("results missing".to_string()))?;
    let mut items = Vec::with_capacity(results.len());
    for result in results {
        if let Some(item) = parse_result(result, &creators) {
            items.push(item);
        }
    }
    return Ok(SearchPage {
        items,
        page,
        pages,
        total,
    });
}

fn parse_result(
    result: &serde_json::Value,
    creators: &HashMap<String, String>,
) -> Option<SearchItem> {
    let id = json_u64(result.get("publishedfileid"))?;
    let consumer_app = json_u64(result.get("consumer_appid")).unwrap_or(431_960);
    if consumer_app != 431_960 {
        return None;
    }
    if result.get("banned").and_then(serde_json::Value::as_bool) == Some(true) {
        return None;
    }
    let tags: Vec<String> = result
        .get("tags")
        .and_then(|value| value.as_array())
        .map(|list| {
            list.iter()
                .filter_map(|tag| match tag {
                    serde_json::Value::String(name) => Some(name.clone()),
                    other => other.get("tag").and_then(json_string),
                })
                .collect()
        })
        .unwrap_or_default();
    if is_asset(&tags) {
        return None;
    }
    let creator_id = result
        .get("creator")
        .and_then(json_string)
        .unwrap_or_default();
    let creator_name = creators.get(&creator_id).cloned();
    let preview_url = result
        .get("preview_url")
        .and_then(json_string)
        .unwrap_or_default();
    if !preview_url.starts_with("https://") {
        return None;
    }
    let title = result
        .get("title")
        .and_then(json_string)
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| id.to_string());
    return Some(SearchItem {
        id,
        title,
        preview_url,
        short_description: result
            .get("short_description")
            .and_then(json_string)
            .unwrap_or_default(),
        creator_id,
        creator_name,
        size: json_u64(result.get("file_size")).unwrap_or(0),
        tags,
        subscriptions: json_u64(result.get("subscriptions")).unwrap_or(0),
        favorited: json_u64(result.get("favorited")).unwrap_or(0),
        views: json_u64(result.get("views")).unwrap_or(0),
        star_rating: result
            .get("star_rating")
            .and_then(serde_json::Value::as_i64)
            .map_or(-1, |value| i32::try_from(value).unwrap_or(-1)),
        total_votes: json_u64(result.get("total_votes")).unwrap_or(0),
        comments: json_u64(result.get("num_comments_public")).unwrap_or(0),
        time_created: result
            .get("time_created")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0),
        time_updated: result
            .get("time_updated")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0),
    });
}

pub fn json_u64(value: Option<&serde_json::Value>) -> Option<u64> {
    match value? {
        serde_json::Value::Number(number) => number
            .as_u64()
            .or_else(|| number.as_i64().and_then(|v| u64::try_from(v).ok())),
        serde_json::Value::String(text) => text.trim().parse::<u64>().ok(),
        _ => None,
    }
}

pub fn json_string(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::String(text) => Some(text.clone()),
        serde_json::Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query() -> WorkshopQuery {
        return WorkshopQuery::default();
    }

    fn pairs(query: &WorkshopQuery) -> HashMap<String, Vec<String>> {
        let mut map: HashMap<String, Vec<String>> = HashMap::new();
        for (key, value) in browse_params(query).expect("params") {
            map.entry(key).or_default().push(value);
        }
        return map;
    }

    #[test]
    fn default_query_is_popular_this_week_public_readytouseitems() {
        let map = pairs(&query());
        assert_eq!(map["appid"], ["431960"]);
        assert_eq!(map["browsesort"], ["trend"]);
        assert_eq!(map["days"], ["7"]);
        assert_eq!(map["section"], ["readytouseitems"]);
        assert_eq!(map["numperpage"], ["30"]);
        assert_eq!(map["p"], ["1"]);
        assert_eq!(
            map["excludedtags[]"],
            ["Application", "Asset", "Questionable", "Mature"]
        );
        assert!(!map.contains_key("requiredtags[]"));
        assert!(!map.contains_key("searchtext"));
    }

    #[test]
    fn every_sort_and_span_maps_to_steam_params() {
        let mut q = query();
        q.sort = WorkshopSort::TopRated;
        assert_eq!(pairs(&q)["browsesort"], ["toprated"]);
        assert!(!pairs(&q).contains_key("days"));
        q.sort = WorkshopSort::Recent;
        assert_eq!(pairs(&q)["browsesort"], ["mostrecent"]);
        q.sort = WorkshopSort::Updated;
        assert_eq!(pairs(&q)["browsesort"], ["lastupdated"]);
        q.sort = WorkshopSort::Subscribed;
        assert_eq!(pairs(&q)["browsesort"], ["totaluniquesubscribers"]);
        q.sort = WorkshopSort::Popular;
        for (span, days) in [
            (WorkshopSpan::Today, "1"),
            (WorkshopSpan::Week, "7"),
            (WorkshopSpan::Month, "30"),
            (WorkshopSpan::Year, "365"),
            (WorkshopSpan::All, "365"),
        ] {
            q.span = span;
            assert_eq!(pairs(&q)["days"], [days]);
        }
    }

    #[test]
    fn genres_match_any_by_excluding_the_rest() {
        let mut q = query();
        q.genres = vec!["Nature".to_string(), "Sci-Fi".to_string()];
        let map = pairs(&q);
        let excluded = &map["excludedtags[]"];
        assert!(!excluded.contains(&"Nature".to_string()));
        assert!(!excluded.contains(&"Sci-Fi".to_string()));
        for genre in GENRES {
            if genre != "Nature" && genre != "Sci-Fi" {
                assert!(
                    excluded.contains(&genre.to_string()),
                    "{genre} should be excluded"
                );
            }
        }
        assert!(!map.contains_key("requiredtags[]"));
    }

    #[test]
    fn all_genres_picked_excludes_none() {
        let mut q = query();
        q.genres = GENRES.iter().map(ToString::to_string).collect();
        let map = pairs(&q);
        for genre in GENRES {
            assert!(!map["excludedtags[]"].contains(&genre.to_string()));
        }
    }

    #[test]
    fn types_resolutions_ratings_and_features_build_tags() {
        let mut q = query();
        q.types = vec![WorkshopType::Scene, WorkshopType::Preset];
        q.resolutions = vec!["3840 x 2160".to_string()];
        q.ratings = vec![
            proto::WorkshopRating::Everyone,
            proto::WorkshopRating::Mature,
        ];
        q.features = vec!["Approved".to_string(), "Audio responsive".to_string()];
        q.text = "  anime  ".to_string();
        q.page = 3;
        let map = pairs(&q);
        assert_eq!(
            map["excludedtags[]"],
            [
                "Application",
                "Asset",
                "Video",
                "Web",
                "1920 x 1080",
                "2560 x 1440",
                "Ultrawide 2560 x 1080",
                "Ultrawide 3440 x 1440",
                "Dual 3840 x 1080",
                "Dual 5120 x 1440",
                "Dual 7680 x 2160",
                "Triple 5760 x 1080",
                "Triple 7680 x 1440",
                "Triple 11520 x 2160",
                "Portrait 1080 x 1920",
                "Portrait 1440 x 2560",
                "Portrait 2160 x 3840",
                "Dynamic resolution",
                "Other resolution",
                "Questionable",
            ]
        );
        assert_eq!(map["requiredtags[]"], ["Approved", "Audio responsive"]);
        assert_eq!(map["searchtext"], ["anime"]);
        assert_eq!(map["p"], ["3"]);
    }

    #[test]
    fn one_rating_only_excludes_the_other_two() {
        let map = pairs(&query());
        assert!(!map["excludedtags[]"].contains(&"Everyone".to_string()));
        let mut q = query();
        q.ratings.clear();
        let map = pairs(&q);
        for rating in RATINGS {
            assert!(!map["excludedtags[]"].contains(&rating.to_string()));
        }
    }

    #[test]
    fn views_other_than_all_need_a_web_session() {
        let mut q = query();
        q.view = WorkshopView::Subscribed;
        assert!(matches!(browse_params(&q), Err(Error::SignInRequired)));
    }

    #[test]
    fn unknown_filter_values_are_refused() {
        let mut q = query();
        q.genres = vec!["Nope".to_string()];
        assert!(matches!(browse_params(&q), Err(Error::InvalidInput(_))));
        let mut q = query();
        q.resolutions = vec!["800 x 600".to_string()];
        assert!(matches!(browse_params(&q), Err(Error::InvalidInput(_))));
    }

    #[test]
    fn kind_prefers_preset_then_scene_video_web() {
        let tags = |list: &[&str]| list.iter().map(ToString::to_string).collect::<Vec<_>>();
        assert_eq!(
            kind_from_tags(&tags(&["Animal", "Scene", "Preset"])),
            Some(Kind::Preset)
        );
        assert_eq!(
            kind_from_tags(&tags(&["Scene", "Anime"])),
            Some(Kind::Scene)
        );
        assert_eq!(kind_from_tags(&tags(&["Web", "Relaxing"])), Some(Kind::Web));
        assert_eq!(
            kind_from_tags(&tags(&["Video", "Scene"])),
            Some(Kind::Scene)
        );
        assert_eq!(kind_from_tags(&tags(&["Unspecified", "Asset"])), None);
    }

    #[test]
    fn parses_minimal_browse_page_and_drops_hidden_entries() {
        let query = r#"{"queries":[{"queryKey":["workshop_browse",{},1],"state":{"data":{"current_page":2,"total_pages":5,"total_count":140,"results":[
            {"publishedfileid":"10","consumer_appid":431960,"preview_url":"https://images.example/a.jpg","title":"","creator":"76561198000000001","file_size":"1234","tags":[{"tag":"Scene"},{"tag":"Anime"}],"subscriptions":7,"favorited":2,"views":9,"star_rating":-1,"total_votes":0,"num_comments_public":3,"time_created":100,"time_updated":200,"short_description":"hi"},
            {"publishedfileid":"11","consumer_appid":431960,"preview_url":"https://images.example/b.jpg","title":"Asset","creator":"1","tags":[{"tag":"Asset"}],"banned":false},
            {"publishedfileid":"12","consumer_appid":431960,"preview_url":"http://insecure/x.jpg","title":"bad url","creator":"1","tags":[]},
            {"publishedfileid":"13","consumer_appid":766,"preview_url":"https://images.example/c.jpg","title":"screenshot","creator":"1","tags":[]},
            {"publishedfileid":"14","consumer_appid":431960,"preview_url":"https://images.example/d.jpg","title":"banned","creator":"1","tags":[],"banned":true}
        ],"creator_player_link_details":[{"public_data":{"steamid":"76561198000000001","persona_name":"Crazy"}}]}}}]}"#;
        let root = serde_json::json!({
            "loaderData": [null, null, "{}", null],
            "renderContext": {"queryData": query}
        });
        let html = format!(
            r#"<html><script type="application/json" id="valve-ssr-data">{root}</script></html>"#
        );
        let page = parse_browse(&html).expect("page");
        assert_eq!(page.page, 2);
        assert_eq!(page.pages, 5);
        assert_eq!(page.total, 140);
        assert_eq!(page.items.len(), 1);
        let item = &page.items[0];
        assert_eq!(item.id, 10);
        assert_eq!(item.title, "10");
        assert_eq!(item.creator_name.as_deref(), Some("Crazy"));
        assert_eq!(item.size, 1234);
        assert_eq!(item.star_rating, -1);
        assert_eq!(item.comments, 3);
        assert_eq!(item.kind(), Some(Kind::Scene));
    }

    #[test]
    fn missing_ssr_data_is_an_error() {
        assert!(matches!(
            parse_browse("<html></html>"),
            Err(Error::Parse(_))
        ));
    }
}
