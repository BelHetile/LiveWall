use crate::browse::{SearchItem, SearchPage, browse_params, is_asset};
use crate::catalog::{ITEM_PAGE_SIZE, MAX_PAGE};
use crate::error::{Error, Result};
use crate::login::SteamSession;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use prost::Message;
use proto::{WorkshopQuery, WorkshopView};
use serde::Deserialize;
use std::time::Duration;
use steamroom::generated::{
    CPublishedFileAreFilesInSubscriptionListRequest,
    CPublishedFileAreFilesInSubscriptionListResponse, CPublishedFileGetUserFilesRequest,
    CPublishedFileGetUserFilesResponse, CPublishedFileGetUserVoteSummaryRequest,
    CPublishedFileGetUserVoteSummaryResponse, CPublishedFileQueryFilesRequest,
    CPublishedFileQueryFilesResponse, CPublishedFileSubscribeRequest,
    CPublishedFileSubscribeResponse, CPublishedFileUnsubscribeRequest,
    CPublishedFileUnsubscribeResponse, CPublishedFileVoteRequest, CPublishedFileVoteResponse,
    PublishedFileDetails,
};

const APP_ID: u32 = 431_960;
const SUBSCRIBED: u32 = 1;
const FAVORITES: u32 = 2;
const FRIENDS_FAVORITES: u32 = 4;
const FOLLOWED_CREATORS: u32 = 7;
const CALL_TIMEOUT: Duration = Duration::from_secs(20);
const SCAN_PAGE: u32 = 100;
const SCAN_PAGES: u32 = 20;
const RESULT_OK: u32 = 1;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Standing {
    pub subscribed: bool,
    pub favorite: bool,
    pub vote: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Subscribe(bool),
    Favorite(bool),
    Vote(bool),
}

impl Standing {
    #[must_use]
    pub fn with(mut self, change: Change) -> Self {
        match change {
            Change::Subscribe(on) => self.subscribed = on,
            Change::Favorite(on) => self.favorite = on,
            Change::Vote(up) => self.vote = Some(up),
        }
        return self;
    }
}

#[derive(Deserialize)]
struct Claims {
    sub: String,
}

pub(crate) fn steam_id(token: &str) -> Result<u64> {
    let payload = token
        .split('.')
        .nth(1)
        .and_then(|part| URL_SAFE_NO_PAD.decode(part).ok())
        .ok_or_else(|| Error::Parse("unreadable Steam token".to_string()))?;
    let claims: Claims = serde_json::from_slice(&payload)?;
    return claims
        .sub
        .parse()
        .map_err(|_| Error::Parse("no Steam ID in the token".to_string()));
}

async fn call<Reply: Message + Default>(
    session: &SteamSession,
    method: &str,
    request: impl Message,
) -> Result<Reply> {
    let body = request.encode_to_vec();
    let reply = tokio::time::timeout(
        CALL_TIMEOUT,
        session.client().call_service_method(method, &body),
    )
    .await
    .map_err(|_| Error::Timeout("Steam"))??;
    return Ok(Reply::decode(&*reply.body)?);
}

async fn listed(session: &SteamSession, id: u64, list: u32) -> Result<bool> {
    let reply: CPublishedFileAreFilesInSubscriptionListResponse = call(
        session,
        "PublishedFile.AreFilesInSubscriptionList#1",
        CPublishedFileAreFilesInSubscriptionListRequest {
            appid: Some(APP_ID),
            publishedfileids: vec![id],
            listtype: Some(list),
            ..Default::default()
        },
    )
    .await?;
    return Ok(reply.files.iter().any(|file| file.inlist == Some(true)));
}

async fn vote(session: &SteamSession, id: u64) -> Result<Option<bool>> {
    let reply: CPublishedFileGetUserVoteSummaryResponse = call(
        session,
        "PublishedFile.GetUserVoteSummary#1",
        CPublishedFileGetUserVoteSummaryRequest {
            publishedfileids: vec![id],
        },
    )
    .await?;
    return Ok(reply.summaries.first().and_then(|summary| {
        if summary.vote_for == Some(true) {
            return Some(true);
        }
        return (summary.vote_against == Some(true)).then_some(false);
    }));
}

pub async fn standing(session: &SteamSession, id: u64) -> Result<Standing> {
    let (subscribed, favorite, vote) = tokio::try_join!(
        listed(session, id, SUBSCRIBED),
        listed(session, id, FAVORITES),
        vote(session, id),
    )?;
    return Ok(Standing {
        subscribed,
        favorite,
        vote,
    });
}

async fn set_listed(session: &SteamSession, id: u64, list: u32, on: bool) -> Result<()> {
    let appid = i32::try_from(APP_ID).ok();
    if on {
        let _reply: CPublishedFileSubscribeResponse = call(
            session,
            "PublishedFile.Subscribe#1",
            CPublishedFileSubscribeRequest {
                publishedfileid: Some(id),
                list_type: Some(list),
                appid,
                notify_client: Some(true),
                ..Default::default()
            },
        )
        .await?;
        return Ok(());
    }
    let _reply: CPublishedFileUnsubscribeResponse = call(
        session,
        "PublishedFile.Unsubscribe#1",
        CPublishedFileUnsubscribeRequest {
            publishedfileid: Some(id),
            list_type: Some(list),
            appid,
            notify_client: Some(true),
        },
    )
    .await?;
    return Ok(());
}

pub async fn change(session: &SteamSession, id: u64, change: Change) -> Result<()> {
    match change {
        Change::Subscribe(on) => return set_listed(session, id, SUBSCRIBED, on).await,
        Change::Favorite(on) => return set_listed(session, id, FAVORITES, on).await,
        Change::Vote(up) => {
            let _reply: CPublishedFileVoteResponse = call(
                session,
                "PublishedFile.Vote#1",
                CPublishedFileVoteRequest {
                    publishedfileid: Some(id),
                    vote_up: Some(up),
                },
            )
            .await?;
            return Ok(());
        }
    }
}

struct Tags {
    required: Vec<String>,
    excluded: Vec<String>,
}

fn tags(query: &WorkshopQuery) -> Result<Tags> {
    let params = browse_params(&WorkshopQuery {
        view: WorkshopView::All,
        ..query.clone()
    })?;
    let pick = |wanted: &str| {
        return params
            .iter()
            .filter(|(key, _)| key == wanted)
            .map(|(_, value)| value.clone())
            .collect();
    };
    return Ok(Tags {
        required: pick("requiredtags[]"),
        excluded: pick("excludedtags[]"),
    });
}

fn item(detail: PublishedFileDetails) -> Option<SearchItem> {
    let id = detail.publishedfileid?;
    if detail.result.is_some_and(|result| result != RESULT_OK) || detail.banned == Some(true) {
        return None;
    }
    let tags: Vec<String> = detail.tags.into_iter().filter_map(|tag| tag.tag).collect();
    if is_asset(&tags) {
        return None;
    }
    let preview_url = detail
        .preview_url
        .filter(|url| url.starts_with("https://"))?;
    return Some(SearchItem {
        id,
        title: detail
            .title
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| id.to_string()),
        preview_url,
        short_description: detail.short_description.unwrap_or_default(),
        creator_id: detail.creator.unwrap_or(0).to_string(),
        creator_name: None,
        size: detail.file_size.unwrap_or(0),
        tags,
        subscriptions: detail.subscriptions.unwrap_or(0).into(),
        favorited: detail.favorited.unwrap_or(0).into(),
        views: detail.views.unwrap_or(0).into(),
        star_rating: -1,
        total_votes: detail.vote_data.map_or(0, |votes| {
            u64::from(votes.votes_up.unwrap_or(0)) + u64::from(votes.votes_down.unwrap_or(0))
        }),
        comments: detail
            .num_comments_public
            .and_then(|count| u64::try_from(count).ok())
            .unwrap_or(0),
        time_created: detail.time_created.unwrap_or(0).into(),
        time_updated: detail.time_updated.unwrap_or(0).into(),
    });
}

fn page_of(details: Vec<PublishedFileDetails>, page: u32, size: u32, total: u32) -> SearchPage {
    return SearchPage {
        items: details.into_iter().filter_map(item).collect(),
        page,
        pages: total.div_ceil(size).min(MAX_PAGE),
        total: total.into(),
    };
}

async fn own_files(
    session: &SteamSession,
    favorites: bool,
    tags: &Tags,
    page: u32,
    size: u32,
) -> Result<SearchPage> {
    let (kind, sort) = if favorites {
        ("myfavorites", "favoritedate")
    } else {
        ("mysubscriptions", "subscriptiondate")
    };
    let reply: CPublishedFileGetUserFilesResponse = call(
        session,
        "PublishedFile.GetUserFiles#1",
        CPublishedFileGetUserFilesRequest {
            steamid: Some(session.steam_id()?),
            appid: Some(APP_ID),
            page: Some(page),
            numperpage: Some(size),
            r#type: Some(kind.to_string()),
            sortmethod: Some(sort.to_string()),
            requiredtags: tags.required.clone(),
            excludedtags: tags.excluded.clone(),
            return_vote_data: Some(true),
            return_tags: Some(true),
            return_previews: Some(true),
            return_short_description: Some(true),
            ..Default::default()
        },
    )
    .await?;
    return Ok(page_of(
        reply.publishedfiledetails,
        page,
        size,
        reply.total.unwrap_or(0),
    ));
}

async fn others_files(
    session: &SteamSession,
    kind: u32,
    text: &str,
    tags: &Tags,
    page: u32,
) -> Result<SearchPage> {
    let size = ITEM_PAGE_SIZE;
    let reply: CPublishedFileQueryFilesResponse = call(
        session,
        "PublishedFile.QueryFiles#1",
        CPublishedFileQueryFilesRequest {
            query_type: Some(kind),
            page: Some(page),
            numperpage: Some(size),
            creator_appid: Some(APP_ID),
            appid: Some(APP_ID),
            requiredtags: tags.required.clone(),
            excludedtags: tags.excluded.clone(),
            search_text: (!text.is_empty()).then(|| text.to_string()),
            filetype: Some(0),
            return_vote_data: Some(true),
            return_tags: Some(true),
            return_previews: Some(true),
            return_short_description: Some(true),
            return_details: Some(true),
            ..Default::default()
        },
    )
    .await?;
    return Ok(page_of(
        reply.publishedfiledetails,
        page,
        size,
        reply.total.unwrap_or(0),
    ));
}

async fn find_own(
    session: &SteamSession,
    favorites: bool,
    text: &str,
    tags: &Tags,
) -> Result<SearchPage> {
    let needle = text.to_lowercase();
    let mut items = Vec::new();
    for page in 1..=SCAN_PAGES {
        let found = own_files(session, favorites, tags, page, SCAN_PAGE).await?;
        items.extend(
            found
                .items
                .into_iter()
                .filter(|item| item.title.to_lowercase().contains(&needle)),
        );
        if page >= found.pages {
            break;
        }
    }
    return Ok(SearchPage {
        page: 1,
        pages: 1,
        total: items.len() as u64,
        items,
    });
}

pub async fn search(session: &SteamSession, query: &WorkshopQuery) -> Result<SearchPage> {
    let tags = tags(query)?;
    let text = query.text.trim();
    let page = query.page.clamp(1, MAX_PAGE);
    let favorites = query.view == WorkshopView::Favorites;
    return match query.view {
        WorkshopView::All => Err(Error::InvalidInput("not an account view".to_string())),
        WorkshopView::Subscribed | WorkshopView::Favorites if text.is_empty() => {
            own_files(session, favorites, &tags, page, ITEM_PAGE_SIZE).await
        }
        WorkshopView::Subscribed | WorkshopView::Favorites => {
            find_own(session, favorites, text, &tags).await
        }
        WorkshopView::Following => {
            others_files(session, FOLLOWED_CREATORS, text, &tags, page).await
        }
        WorkshopView::Friends => others_files(session, FRIENDS_FAVORITES, text, &tags, page).await,
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steam_id_comes_from_the_token() {
        let payload = URL_SAFE_NO_PAD.encode(r#"{"iss":"steam","sub":"76561197960287930"}"#);
        let token = format!("header.{payload}.signature");
        assert_eq!(steam_id(&token).expect("id"), 76_561_197_960_287_930);
        assert!(steam_id("nonsense").is_err());
    }

    #[test]
    fn account_views_use_the_same_tag_filters() {
        let query = WorkshopQuery {
            view: WorkshopView::Favorites,
            features: vec!["Approved".to_string()],
            ..WorkshopQuery::default()
        };
        let tags = tags(&query).expect("tags");
        assert_eq!(tags.required, ["Approved"]);
        assert_eq!(
            tags.excluded,
            ["Application", "Asset", "Questionable", "Mature"]
        );
    }

    #[test]
    fn a_change_touches_only_its_own_part() {
        let standing = Standing::default()
            .with(Change::Favorite(true))
            .with(Change::Vote(false));
        assert!(standing.favorite);
        assert!(!standing.subscribed);
        assert_eq!(standing.vote, Some(false));
    }
}
