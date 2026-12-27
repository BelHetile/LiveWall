//! Public contracts used by the Shop tab, the IPC server and older clients.
//! Synthetic Steam responses keep this suite deterministic, offline and account-free.
use proto::{Request, RequestEnvelope, Response, ResponseBody};
use serde_json::{Value, json};
use workshop::link;
use workshop::search::{Kind, Page, Query, Sort, parse, parse_details};

fn ssr(queries: &Value) -> String {
    let root = json!({"renderContext": {"queryData": json!({"queries": queries}).to_string()}});
    format!(r#"<script id="valve-ssr-data" type="application/json">{root}</script>"#)
}

#[test]
fn legacy_search_and_pages_still_decode() {
    let request = proto::decode::<RequestEnvelope>(br#"{"v":1,"cmd":"workshop-search","text":"rain"}"#)
        .expect("pre-category request");
    let Request::WorkshopSearch { text, kind, category, sort, mature, page } = request.request else {
        panic!("wrong verb")
    };
    assert_eq!(text, "rain");
    assert_eq!((kind, sort), (Kind::Any, Sort::Relevance));
    assert!(category.is_empty() && !mature);
    let query = Query { text, kind, category, sort, mature, page };
    assert!(query.url().contains("&p=1&"));
    let cached: Page = serde_json::from_value(json!({
        "page":1,"pages":1,"total":1,
        "entries":[{"id":42,"kind":"scene","title":"Rain","bytes":3,"preview":null,"subscriptions":7,"mature":false}]
    }))
    .expect("old page without new metadata");
    let first = &cached.entries[0];
    assert_eq!((first.author_id, first.created_at, first.updated_at), (None, None, None));
    assert!(first.author.is_none() && first.description.is_none() && first.tags.is_empty());
    assert_eq!((first.favorites, first.views), (0, 0));
}

#[test]
fn all_search_controls_compose_without_leaking_into_other_parameters() {
    let kinds = [
        (Kind::Any, "excludedtags%5B%5D=Application"),
        (Kind::Scene, "requiredtags%5B%5D=Scene"),
        (Kind::Video, "requiredtags%5B%5D=Video"),
        (Kind::Web, "requiredtags%5B%5D=Web"),
    ];
    let sorts = [
        (Sort::Relevance, "textsearch"),
        (Sort::Trending, "trend"),
        (Sort::Popular, "totaluniquesubscribers"),
        (Sort::Newest, "mostrecent"),
        (Sort::Updated, "lastupdated"),
    ];
    for (kind, kind_param) in kinds {
        for (sort, steam_sort) in sorts {
            for mature in [false, true] {
                let query =
                    Query { text: " a&b ".into(), category: " Music & Audio ".into(), page: 7, kind, sort, mature };
                let url = query.url();
                let (_, query_string) = url.split_once('?').expect("query");
                let params: Vec<_> = query_string.split('&').collect();
                for expected in
                    [kind_param, "requiredtags%5B%5D=Music%20%26%20Audio", "appid=431960", "p=7", "searchtext=a%26b"]
                {
                    assert!(params.contains(&expected), "{url}");
                }
                assert!(params.contains(&format!("browsesort={steam_sort}").as_str()), "{url}");
                assert_eq!(params.contains(&"requiredtags%5B%5D=Everyone"), !mature);
            }
        }
    }
}

#[test]
fn author_and_metadata_survive_a_browse_to_preview_ipc_round_trip() {
    // Authors are independent SSR queries, not adjacent to their works.
    let browsed = ssr(&json!([
        {"queryKey":["PlayerLinkDetails"],"state":{"data":{"public_data":{"steamid":"189","persona_name":"Other"}}}},
        {"queryKey":["workshop_browse"],"state":{"data":{
            "current_page":2,"total_pages":8,"total_count":220,"results":[
                {"publishedfileid":"3263183365","creator":"76561199000000001","title":"Alpine Lake",
                 "time_created":100,"time_updated":"120","favorited":"23","views":80,"file_size":"128",
                 "subscriptions":12,"description":"  First light  ","tags":[{"tag":"Scene"},{"tag":"Nature"}]},
                {"publishedfileid":"3263183366","creator":777,"title":"Unnamed author","tags":[{"tag":"Web"}]}
            ]
        }}},
        {"queryKey":["PlayerLinkDetails"],"state":{"data":{"public_data":{"steamid":"76561199000000001","persona_name":"Aster"}}}}
    ]));
    let backend = parse(&browsed, 99).expect("search page");
    let response = Response::ok(serde_json::to_value(&backend).expect("encode search page"));
    let ResponseBody::Ok { data } = proto::decode_response(&proto::encode(&response)).expect("IPC").body else {
        panic!("wrong response")
    };
    let ui: Page = serde_json::from_value(data).expect("UI response");
    assert_eq!((ui.page, ui.pages, ui.total, ui.entries.len()), (2, 8, 220, 2));
    let first = &ui.entries[0];
    assert_eq!((first.id, first.kind), (3_263_183_365, Kind::Scene));
    assert_eq!(first.author.as_deref(), Some("Aster"));
    assert_eq!(first.author_id, Some(76_561_199_000_000_001));
    assert_eq!((first.created_at, first.updated_at), (Some(100), Some(120)));
    assert_eq!((first.views, first.favorites, first.bytes, first.subscriptions), (80, 23, 128, 12));
    assert_eq!(first.description.as_deref(), Some("First light"));
    assert!(first.tags.iter().any(|tag| tag == "Nature"));
    assert_eq!((ui.entries[1].author.as_deref(), ui.entries[1].author_id), (None, Some(777)));
    assert_eq!(link::identifier(&link::page(first.id)), Some(first.id));
}

#[test]
fn detailed_preview_ignores_unavailable_foreign_and_non_wallpaper_items() {
    let description = "\u{1f3d4}".repeat(3000);
    let details = json!({"response":{"publishedfiledetails":[
        {"publishedfileid":"12","consumer_app_id":"431960","result":"1","creator":"41","time_updated":0,
         "tags":[{"tag":"Video"}],"description":description},
        {"publishedfileid":"13","consumer_app_id":431_960,"result":9},
        {"publishedfileid":"14","consumer_app_id":3,"result":1},
        {"publishedfileid":"15","consumer_app_id":431_960,"result":1,"tags":[{"tag":"Application"}]}
    ]}});
    let parsed = parse_details(&serde_json::to_vec(&details).unwrap()).expect("detail page");
    assert_eq!(parsed.len(), 1);
    let item = &parsed[0];
    assert_eq!((item.id, item.kind, item.author_id, item.updated_at), (12, Kind::Video, Some(41), None));
    let preview = item.description.as_deref().expect("excerpt");
    assert!(preview.starts_with('\u{1f3d4}') && preview.chars().count() <= 2049);
}
