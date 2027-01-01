use proto::{ErrorCode, Response, WorkshopQuery};
use tokio::sync::oneshot;

use crate::app::{App, route};
use crate::download::{JobReport, Phase};
use crate::i18n;
use crate::ui::workshop::{Command, DownloadChange, Event, Failure, JobSnapshot};

const INVALID_WORKSHOP_ID: &str = i18n::key("invalid Workshop item or link");

fn item_number(text: &str) -> Option<u64> {
    let text = text.trim();
    return text.parse().ok().or_else(|| {
        let (_, query) = text.split_once('?')?;
        return query
            .split(['&', '#'])
            .find_map(|part| part.strip_prefix("id="))?
            .parse()
            .ok();
    });
}

fn refusal(failure: &Failure) -> Response {
    let code = match failure {
        Failure::NotFound => ErrorCode::NotFound,
        _ => ErrorCode::Internal,
    };
    return Response::err(code, failure.text());
}

#[allow(clippy::cast_precision_loss)]
fn report(job: JobSnapshot) -> JobReport {
    let id = job.id.to_string();
    return match job.change {
        DownloadChange::Queued => JobReport::new(&id, Phase::Queued, 0.0),
        DownloadChange::Running { done, total } => {
            let progress = if total == 0 {
                0.0
            } else {
                done as f64 / total as f64
            };
            JobReport::new(&id, Phase::Downloading, progress)
        }
        DownloadChange::Importing | DownloadChange::Done => {
            JobReport::new(&id, Phase::Importing, 1.0)
        }
        DownloadChange::Failed(failure) => JobReport {
            reason: Some(failure.text()),
            ..JobReport::new(&id, Phase::Failed, 0.0)
        },
        DownloadChange::Cancelled => JobReport::new(&id, Phase::Cancelled, 0.0),
    };
}

impl App {
    pub(crate) fn steam_account(&self) -> Option<&str> {
        return self.shop.account.as_deref();
    }

    pub(in crate::app) fn workshop_event(&mut self, event: Event) {
        match &event {
            Event::Search { ticket, result } => {
                if let Some(reply) = self.shop.replies.remove(ticket) {
                    let _ = reply.send(match result {
                        Ok(page) => route::ok(page),
                        Err(failure) => refusal(failure),
                    });
                    return;
                }
            }
            Event::Account(account) => self.shop.account.clone_from(account),
            Event::SignedIn(account) => self.shop.account = Some(account.clone()),
            _ => {}
        }
        crate::ui::settings::shop_changed(&event);
        crate::ui::workshop::on_event(event);
    }

    pub(in crate::app) fn workshop_remote_search(
        &mut self,
        query: WorkshopQuery,
        reply: oneshot::Sender<Response>,
    ) {
        self.shop.replies.retain(|_, reply| !reply.is_closed());
        self.shop.tickets += 1;
        let ticket = u64::MAX - self.shop.tickets;
        self.shop.replies.insert(ticket, reply);
        self.workshop_command(Command::Search { ticket, query });
    }

    pub(in crate::app) fn workshop_remote_download(&mut self, item: &str) -> Response {
        let Some(id) = item_number(item) else {
            return Response::err(ErrorCode::Invalid, INVALID_WORKSHOP_ID);
        };
        self.workshop_command(Command::Download { id });
        return self.workshop_report(id).map_or_else(
            || Response::err(ErrorCode::Internal, i18n::key("no such download job")),
            |job| route::ok(&job),
        );
    }

    pub(in crate::app) fn workshop_reports(&self) -> Vec<JobReport> {
        return self.workshop_snapshot().0.into_iter().map(report).collect();
    }

    pub(in crate::app) fn workshop_report(&self, id: u64) -> Option<JobReport> {
        let running = self
            .workshop_snapshot()
            .0
            .into_iter()
            .find(|job| job.id == id);
        if let Some(job) = running {
            return Some(report(job));
        }
        let item = self
            .library
            .items
            .iter()
            .find(|item| item.workshop == Some(id))
            .filter(|item| self.unlocked || !self.library.is_private(item))?;
        return Some(JobReport {
            item: Some(item.id.to_string()),
            path: Some(item.path.clone()),
            ..JobReport::new(&id.to_string(), Phase::Done, 1.0)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn items_are_numbers_or_links() {
        assert_eq!(item_number(" 3213064684 "), Some(3_213_064_684));
        for link in [
            "https://steamcommunity.com/sharedfiles/filedetails/?id=3213064684",
            "https://steamcommunity.com/workshop/filedetails/?l=english&id=3213064684&searchtext=",
            "steam://url/x?id=3213064684#comments",
        ] {
            assert_eq!(item_number(link), Some(3_213_064_684), "{link}");
        }
        for text in ["", "lake", "https://steamcommunity.com/id/321", "?id=x"] {
            assert_eq!(item_number(text), None, "{text}");
        }
    }

    #[test]
    fn a_finished_transfer_counts_as_importing_until_it_is_in_the_library() {
        let job = |change| {
            return report(JobSnapshot {
                id: 7,
                title: String::new(),
                change,
            });
        };
        assert_eq!(job(DownloadChange::Done).state, Phase::Importing);
        let half = job(DownloadChange::Running { done: 1, total: 2 });
        assert!((half.progress - 0.5).abs() < f64::EPSILON);
        let failed = job(DownloadChange::Failed(Failure::SignInRequired));
        assert_eq!(failed.reason, Some(Failure::SignInRequired.text()));
    }
}
