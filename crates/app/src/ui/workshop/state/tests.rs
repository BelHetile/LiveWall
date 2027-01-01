use super::*;

use proto::{WorkshopRating, WorkshopSort, WorkshopSpan, WorkshopType, WorkshopView};
use workshop::catalog::RESOLUTIONS;
use workshop::{Change, Guard, Standing};

use crate::model::ItemId;

use super::super::bridge::{
    Command, DownloadChange, Failure, JobSnapshot, LibraryEntry, Secret, SignInEvent, UpdateInfo,
};
use super::filters::RESOLUTION_SECTIONS;

#[test]
fn default_filters_match_the_mockup() {
    let filters = Filters::default();
    assert_eq!(filters.view, WorkshopView::All);
    assert_eq!(filters.sort, WorkshopSort::Popular);
    assert_eq!(filters.span, WorkshopSpan::Week);
    assert_eq!(filters.ratings, vec![WorkshopRating::Everyone]);
    assert!(!filters.changed(Facet::Rating));
    assert!(!filters.any_changed());
    let query = filters.query(1);
    assert_eq!(query.ratings, vec![WorkshopRating::Everyone]);
    assert_eq!(query.page, 1);
}

#[test]
fn resolution_sections_list_every_value_once() {
    let mut seen: Vec<&str> = RESOLUTION_SECTIONS
        .iter()
        .flat_map(|section| section.options.iter().copied())
        .collect();
    seen.sort_unstable();
    let mut expected = RESOLUTIONS.to_vec();
    expected.sort_unstable();
    assert_eq!(seen, expected);
    assert_eq!(seen.len(), RESOLUTIONS.len());
}

#[test]
fn query_carries_every_filter() {
    let filters = Filters {
        types: vec![WorkshopType::Scene, WorkshopType::Preset],
        genres: vec!["Anime".to_string()],
        resolutions: vec!["3840 x 2160".to_string()],
        ratings: vec![WorkshopRating::Everyone, WorkshopRating::Questionable],
        features: vec!["Approved".to_string()],
        text: "night".to_string(),
        sort: WorkshopSort::Updated,
        span: WorkshopSpan::Year,
        ..Filters::default()
    };
    let query = filters.query(3);
    assert_eq!(query.types, [WorkshopType::Scene, WorkshopType::Preset]);
    assert_eq!(query.genres, ["Anime"]);
    assert_eq!(query.resolutions, ["3840 x 2160"]);
    assert_eq!(
        query.ratings,
        [WorkshopRating::Everyone, WorkshopRating::Questionable]
    );
    assert_eq!(query.features, ["Approved"]);
    assert_eq!(query.text, "night");
    assert_eq!(query.sort, WorkshopSort::Updated);
    assert_eq!(query.span, WorkshopSpan::Year);
    assert_eq!(query.page, 3);
}

#[test]
fn tags_and_authors_narrow_the_search() {
    let mut state = State::new();
    let commands = state.apply_tag("Anime");
    assert_eq!(commands.len(), 1);
    assert_eq!(state.filters.genres, ["Anime"]);
    assert_eq!(state.filters.types, []);
    let commands = state.apply_tag("Approved");
    assert_eq!(commands.len(), 1);
    assert_eq!(state.filters.features, ["Approved"]);
    let commands = state.apply_tag("Puppet Warp");
    assert!(commands.is_empty());
    let _commands = state.apply_tag("Web");
    assert_eq!(state.filters.types, [WorkshopType::Web]);
    let before = state.filters.genres.clone();
    assert_eq!(before, ["Anime"]);
    let commands = state.apply_author("-夜莺Night");
    assert_eq!(commands.len(), 1);
    assert_eq!(state.filters.text, "-夜莺Night");
}

#[test]
fn clear_resets_facets_query_and_view() {
    let mut state = State::new();
    state.filters.genres = vec!["Anime".to_string()];
    state.filters.text = "x".to_string();
    state.filters.ratings = vec![WorkshopRating::Mature];
    let commands = state.clear_all();
    assert_eq!(commands.len(), 1);
    assert!(!state.filters.narrowed());
    assert_eq!(state.filters.ratings, vec![WorkshopRating::Everyone]);
    assert_eq!(state.filters.view, WorkshopView::All);
    assert!(state.filters.text.is_empty());
}

#[test]
fn account_views_wait_for_the_sign_in() {
    let mut state = State::new();
    state.apply(Event::Account(None));
    let commands = state.set_view(WorkshopView::Favorites);
    assert!(matches!(commands[..], [Command::QrBegin { .. }]));
    assert_eq!(state.filters.view, WorkshopView::All);
    let commands = state.apply(Event::SignedIn("me".to_string()));
    assert!(matches!(commands[..], [Command::Search { .. }]));
    assert_eq!(state.filters.view, WorkshopView::Favorites);
    let commands = state.sign_out();
    assert!(matches!(
        commands[..],
        [Command::SignOut, Command::Search { .. }]
    ));
    assert_eq!(state.filters.view, WorkshopView::All);
}

#[test]
fn a_refused_change_asks_steam_again() {
    let mut state = State::new();
    state.apply(Event::Account(Some("me".to_string())));
    let change = Change::Favorite(true);
    assert!(state.change(7, change).is_empty());
    state.apply(Event::Standing {
        id: 7,
        result: Ok(Standing::default()),
    });
    assert_eq!(state.change(7, change), [Command::Change { id: 7, change }]);
    assert!(state.standing(7).favorite);
    assert!(state.change(7, change).is_empty());
    let commands = state.apply(Event::Changed {
        id: 7,
        result: Err(Failure::Offline),
    });
    assert_eq!(commands, [Command::Standing { id: 7 }]);
    assert!(!state.standing(7).favorite);
}

#[test]
fn view_titles_name_the_account_lists() {
    assert_eq!(view_title(WorkshopView::Following), "Creators I Follow");
    assert_eq!(view_title(WorkshopView::Friends), "Friends’ Favorites");
}

fn signed_in() -> State {
    let mut state = State::new();
    state.apply(Event::Account(Some("player".to_string())));
    assert_eq!(state.account, Account::SignedIn);
    assert_eq!(state.account_name, "player");
    return state;
}

fn library_entry(workshop: u64, item: ItemId) -> LibraryEntry {
    return LibraryEntry {
        workshop,
        item,
        title: "Installed".to_string(),
        thumb: None,
    };
}

#[test]
fn signed_out_download_asks_for_sign_in_and_resumes() {
    let mut state = State::new();
    state.account = Account::SignedOut;
    let commands = state.download(42);
    let ticket = state.signin.as_ref().expect("sign-in").ticket;
    assert_eq!(
        state.signin.as_ref().and_then(|signin| signin.pending),
        Some(42)
    );
    assert!(matches!(commands.as_slice(), [Command::QrBegin { ticket: t }] if *t == ticket));
    assert!(state.downloads.rows.is_empty());
    let commands = state.apply(Event::SignedIn("player".to_string()));
    assert_eq!(state.account, Account::SignedIn);
    assert!(state.signin.is_none());
    assert_eq!(commands, vec![Command::Download { id: 42 }]);
    assert_eq!(state.downloads.rows.len(), 1);
    assert_eq!(state.downloads.rows[0].stage, DownloadChange::Queued);
}

#[test]
fn download_progress_retry_and_cancel_update_badges() {
    let mut state = signed_in();
    let commands = state.download(42);
    assert_eq!(commands, vec![Command::Download { id: 42 }]);
    assert_eq!(state.badge(42), Badge::Progress(0));
    assert_eq!(state.primary(42), Primary::Downloading(0));
    state.apply(Event::Download {
        id: 42,
        change: DownloadChange::Running {
            done: 50,
            total: 100,
        },
    });
    assert_eq!(state.badge(42), Badge::Progress(50));
    assert_eq!(state.primary(42), Primary::Downloading(50));
    assert_eq!(state.popover_rows().len(), 1);
    state.apply(Event::Download {
        id: 42,
        change: DownloadChange::Failed(Failure::Message("boom".to_string())),
    });
    assert!(state.busy_row(42).is_none());
    let row = state.downloads.row(42).expect("failed row");
    assert_eq!(
        row.stage,
        DownloadChange::Failed(Failure::Message("boom".to_string()))
    );
    let row_view = &state.popover_rows()[0];
    assert!(matches!(
        row_view.kind,
        PopoverKind::Job {
            stage: DownloadChange::Failed(_),
            ..
        }
    ));
    let commands = state.retry_download(42);
    assert_eq!(commands, vec![Command::Download { id: 42 }]);
    assert_eq!(
        state.downloads.row(42).map(|row| &row.stage),
        Some(&DownloadChange::Queued)
    );
    state.apply(Event::Download {
        id: 42,
        change: DownloadChange::Running {
            done: 100,
            total: 100,
        },
    });
    state.apply(Event::Download {
        id: 42,
        change: DownloadChange::Importing,
    });
    assert_eq!(
        state.downloads.row(42).map(|row| row.stage.percent()),
        Some(100)
    );
    state.apply(Event::Download {
        id: 42,
        change: DownloadChange::Done,
    });
    assert_eq!(
        state.downloads.row(42).map(|row| &row.stage),
        Some(&DownloadChange::Done)
    );
    assert!(!state.downloads.row(42).is_some_and(DownloadRow::busy));
    assert_eq!(
        State::cancel_download(42),
        vec![Command::CancelDownload { id: 42 }]
    );
    state.apply(Event::Download {
        id: 42,
        change: DownloadChange::Cancelled,
    });
    assert!(state.downloads.rows.is_empty());
}

#[test]
fn failed_sign_in_download_retries_through_the_sheet() {
    let mut state = State::new();
    state.apply(Event::Download {
        id: 7,
        change: DownloadChange::Failed(Failure::SignInRequired),
    });
    assert_eq!(state.popover_rows().len(), 1);
    let commands = state.retry_download(7);
    assert!(matches!(commands.as_slice(), [Command::QrBegin { .. }]));
    assert_eq!(state.pending_download, None);
    assert_eq!(
        state.signin.as_ref().and_then(|signin| signin.pending),
        Some(7)
    );
}

#[test]
fn library_updates_flip_the_badge_and_primary_action() {
    let mut state = signed_in();
    let item = ItemId::nil();
    state.apply(Event::Library(vec![library_entry(42, item)]));
    assert!(state.in_library(42));
    assert_eq!(state.badge(42), Badge::InLibrary);
    assert_eq!(state.primary(42), Primary::SetWallpaper(item));
    assert!(state.downloads.can_check(1));
    let commands = state.check_updates();
    let (ticket, ids) = match commands.as_slice() {
        [Command::CheckUpdates { ticket, ids }] => (*ticket, ids.clone()),
        other => panic!("unexpected commands: {other:?}"),
    };
    assert_eq!(ids, vec![42]);
    assert!(!state.downloads.can_check(1));
    state.apply(Event::Updates {
        ticket,
        result: Ok(vec![UpdateInfo {
            id: 42,
            latest_updated: 200,
        }]),
    });
    assert!(state.has_update(42));
    assert_eq!(state.badge(42), Badge::Update);
    assert_eq!(state.primary(42), Primary::Update);
    assert_eq!(state.popover_rows().len(), 1);
    let commands = state.download(42);
    assert_eq!(commands, vec![Command::Download { id: 42 }]);
    assert_eq!(state.badge(42), Badge::Progress(0));
}

#[test]
fn downloads_popover_lists_jobs_assets_and_installed_items() {
    let mut state = signed_in();
    let item = ItemId::nil();
    state.apply(Event::Library(vec![library_entry(42, item)]));
    state.download(99);
    state.apply(Event::Download {
        id: 99,
        change: DownloadChange::Running {
            done: 10,
            total: 100,
        },
    });
    let commands = state.retry_assets();
    assert!(matches!(commands.as_slice(), [Command::DownloadAssets]));
    state.apply(Event::Assets {
        change: DownloadChange::Running { done: 1, total: 2 },
    });
    assert_eq!(State::cancel_assets(), vec![Command::CancelAssets]);
    let rows = state.popover_rows();
    assert_eq!(rows.len(), 3);
    assert!(matches!(
        rows[0].kind,
        PopoverKind::Job {
            stage: DownloadChange::Running { .. },
            ..
        }
    ));
    assert!(matches!(
        rows[1].kind,
        PopoverKind::Assets(DownloadChange::Running { .. })
    ));
    assert!(matches!(
        rows[2].kind,
        PopoverKind::Installed { update: false }
    ));
    state.apply(Event::Assets {
        change: DownloadChange::Cancelled,
    });
    assert_eq!(state.popover_rows().len(), 2);
    state.downloads.rows.clear();
    state.apply(Event::Download {
        id: 99,
        change: DownloadChange::Done,
    });
    assert!(state.popover_rows().iter().any(|row| matches!(
        row.kind,
        PopoverKind::Job {
            stage: DownloadChange::Done,
            ..
        }
    )));
}

#[test]
fn qr_sign_in_rotates_url_and_finishes() {
    let mut state = State::new();
    let commands = state.open_signin();
    let ticket = state.signin.as_ref().expect("sign-in").ticket;
    assert!(matches!(commands.as_slice(), [Command::QrBegin { ticket: t }] if *t == ticket));
    assert!(matches!(
        state.signin.as_ref().map(|signin| &signin.step),
        Some(SignInStep::Qr {
            url: None,
            scanned: false
        })
    ));
    state.apply(Event::SignIn {
        ticket,
        event: SignInEvent::QrUrl("https://s.team/q/1".to_string()),
    });
    assert!(matches!(
        state.signin.as_ref().map(|signin| &signin.step),
        Some(SignInStep::Qr {
            url: Some(_),
            scanned: false
        })
    ));
    state.apply(Event::SignIn {
        ticket,
        event: SignInEvent::QrUrl("https://s.team/q/2".to_string()),
    });
    state.apply(Event::SignIn {
        ticket,
        event: SignInEvent::QrScanned,
    });
    assert!(matches!(
        state.signin.as_ref().map(|signin| &signin.step),
        Some(SignInStep::Qr { url: Some(url), scanned: true }) if url.ends_with("/2")
    ));
    let again = state.qr_again();
    assert!(matches!(again.as_slice(), [Command::QrBegin { ticket: t }] if *t == ticket));
    assert!(matches!(
        state.signin.as_ref().map(|signin| &signin.step),
        Some(SignInStep::Qr {
            url: None,
            scanned: false
        })
    ));
    let commands = state.close_signin();
    assert_eq!(commands, vec![Command::SignInCancel]);
    assert!(state.signin.is_none());
}

#[test]
fn password_and_guard_steps_report_errors() {
    let mut state = State::new();
    state.open_signin();
    let ticket = state.signin.as_ref().expect("sign-in").ticket;
    state.switch_method(SignInMethod::Password);
    state.apply(Event::SignIn {
        ticket,
        event: SignInEvent::QrUrl("https://s.team/q/late".to_string()),
    });
    assert!(
        state
            .signin
            .as_ref()
            .is_some_and(|signin| signin.method == SignInMethod::Password)
    );
    assert!(matches!(
        state.signin.as_ref().map(|signin| &signin.step),
        Some(SignInStep::Password {
            error: None,
            busy: false
        })
    ));
    assert!(state.submit_password("", "").is_empty());
    assert!(matches!(
        state.signin.as_ref().map(|signin| &signin.step),
        Some(SignInStep::Password {
            error: Some(_),
            busy: false
        })
    ));
    let commands = state.submit_password(" player ", "secret");
    assert_eq!(
        commands,
        vec![Command::Password {
            ticket,
            account: "player".to_string(),
            password: Secret::new("secret"),
        }]
    );
    assert!(matches!(
        state.signin.as_ref().map(|signin| &signin.step),
        Some(SignInStep::Password {
            error: None,
            busy: true
        })
    ));
    state.apply(Event::SignInFailed {
        ticket,
        failure: Failure::Message("bad password".to_string()),
    });
    assert!(matches!(
        state.signin.as_ref().map(|signin| &signin.step),
        Some(SignInStep::Password { error: Some(message), busy: false }) if message == "bad password"
    ));
    state.apply(Event::SignIn {
        ticket,
        event: SignInEvent::Guard {
            accepts_code: true,
            accepts_confirmation: false,
            preferred: Some(Guard::DeviceCode),
        },
    });
    assert!(matches!(
        state.signin.as_ref().map(|signin| &signin.step),
        Some(SignInStep::Guard {
            accepts_code: true,
            busy: false,
            error: None,
            ..
        })
    ));
    assert!(state.submit_guard("  ").is_empty());
    let commands = state.submit_guard("12345");
    assert_eq!(
        commands,
        vec![Command::GuardCode {
            code: "12345".to_string(),
        }]
    );
    state.apply(Event::SignIn {
        ticket,
        event: SignInEvent::WrongCode,
    });
    assert!(matches!(
        state.signin.as_ref().map(|signin| &signin.step),
        Some(SignInStep::Guard {
            error: Some(_),
            busy: false,
            ..
        })
    ));
    state.apply(Event::SignedIn("player".to_string()));
    assert_eq!(state.account, Account::SignedIn);
    assert!(state.signin.is_none());
}

#[test]
fn signing_out_clears_the_account_header() {
    let mut state = signed_in();
    let commands = state.sign_out();
    assert_eq!(commands, vec![Command::SignOut]);
    assert_eq!(state.account, Account::SignedOut);
    assert!(state.account_name.is_empty());
    let commands = State::set_wallpaper(ItemId::nil());
    assert_eq!(
        commands,
        vec![Command::SetWallpaper {
            item: ItemId::nil()
        }]
    );
}

#[test]
fn search_results_page_and_keep_selection() {
    let mut state = State::new();
    let commands = state.open();
    let account = commands
        .iter()
        .find(|command| matches!(command, Command::Account));
    assert!(account.is_some());
    let Some(ticket) = commands.iter().find_map(|command| match command {
        Command::Search { ticket, .. } => Some(*ticket),
        _ => None,
    }) else {
        panic!("no search command");
    };
    let page = workshop::SearchPage {
        items: Vec::new(),
        page: 1,
        pages: 3,
        total: 30,
    };
    state.apply(Event::Search {
        ticket,
        result: Ok(page),
    });
    assert_eq!(state.results.phase, Phase::Ready);
    assert!(state.results.has_more());
    let commands = state.load_more();
    assert!(matches!(commands.as_slice(), [Command::Search { .. }]));
    assert_eq!(state.results.phase, Phase::LoadingMore);
    state.apply(Event::Search {
        ticket,
        result: Err(Failure::Offline),
    });
    assert_eq!(state.results.phase, Phase::MoreFailed(Failure::Offline));
    let commands = state.retry_more();
    assert!(matches!(commands.as_slice(), [Command::Search { .. }]));
    let retry = state.retry_details(5);
    assert!(matches!(retry.as_slice(), [Command::Details { id: 5, .. }]));
    state.select(5);
    assert_eq!(state.selected, Some(5));
    assert_eq!(state.selected, Some(5));
    state.close_details();
    assert_eq!(state.selected, None);
}

#[test]
fn retry_details_requests_a_failed_item_again() {
    let mut state = State::new();
    let commands = state.select(5);
    let ticket = match commands.as_slice() {
        [Command::Details { ticket, id: 5 }] => *ticket,
        other => panic!("unexpected commands: {other:?}"),
    };
    state.apply(Event::Details {
        ticket,
        id: 5,
        result: Err(Failure::Offline),
    });
    let retry = state.retry_details(5);
    assert!(
        matches!(retry.as_slice(), [Command::Details { id: 5, ticket: next }] if *next != ticket),
        "retry must send a fresh details request, got {retry:?}"
    );
}

#[test]
fn finishing_an_update_returns_the_card_to_the_library() {
    let mut state = signed_in();
    let item = ItemId::nil();
    state.apply(Event::Library(vec![library_entry(42, item)]));
    let commands = state.check_updates();
    let ticket = match commands.as_slice() {
        [Command::CheckUpdates { ticket, .. }] => *ticket,
        other => panic!("unexpected commands: {other:?}"),
    };
    state.apply(Event::Updates {
        ticket,
        result: Ok(vec![UpdateInfo {
            id: 42,
            latest_updated: 200,
        }]),
    });
    assert_eq!(state.badge(42), Badge::Update);
    state.download(42);
    state.apply(Event::Download {
        id: 42,
        change: DownloadChange::Done,
    });
    assert_eq!(state.badge(42), Badge::InLibrary);
    assert_eq!(state.primary(42), Primary::SetWallpaper(item));
    assert!(!state.has_update(42));
}

#[test]
fn footer_stays_quiet_until_the_first_update_check() {
    let state = State::new();
    assert_eq!(state.downloads.footer(), "");
    let mut state = State::new();
    let ticket = 1;
    state.downloads.updates_ticket = ticket;
    state.apply(Event::Updates {
        ticket,
        result: Ok(Vec::new()),
    });
    assert_eq!(state.downloads.footer(), "All wallpapers are up to date");
}

#[test]
fn restoring_jobs_keeps_progress_failures_and_assets() {
    let mut state = State::new();
    state.apply(Event::Account(Some("player".to_string())));
    let jobs = vec![
        JobSnapshot {
            id: 5,
            title: "Running wallpaper".to_string(),
            change: DownloadChange::Running {
                done: 40,
                total: 100,
            },
        },
        JobSnapshot {
            id: 6,
            title: "Queued wallpaper".to_string(),
            change: DownloadChange::Queued,
        },
        JobSnapshot {
            id: 7,
            title: "Broken wallpaper".to_string(),
            change: DownloadChange::Failed(Failure::Offline),
        },
    ];
    let commands = state.restore_jobs(
        jobs,
        Some(DownloadChange::Running {
            done: 10,
            total: 100,
        }),
    );
    let running = state.downloads.row(5).expect("running row");
    assert_eq!(
        running.stage,
        DownloadChange::Running {
            done: 40,
            total: 100
        }
    );
    assert_eq!(running.title, "Running wallpaper");
    assert_eq!(state.badge(5), Badge::Progress(40));
    let queued = state.downloads.row(6).expect("queued row");
    assert_eq!(queued.stage, DownloadChange::Queued);
    assert_eq!(queued.title, "Queued wallpaper");
    let failed = state.downloads.row(7).expect("failed row");
    assert_eq!(failed.stage, DownloadChange::Failed(Failure::Offline));
    assert_eq!(
        state.downloads.assets,
        Some(DownloadChange::Running {
            done: 10,
            total: 100
        })
    );
    assert_eq!(
        commands
            .iter()
            .filter(|command| matches!(command, Command::Details { .. }))
            .count(),
        3
    );
}
