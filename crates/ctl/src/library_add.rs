use std::os::unix::net::UnixStream;

use proto::{Request, RequestEnvelope, Response};
use serde_json::{Value, json};

use crate::EXIT_USAGE;
use crate::client;

fn library_add_requests(
    paths: Vec<String>,
    folder: Option<String>,
) -> Result<Vec<Request>, String> {
    let base = proto::encode(&RequestEnvelope::new(Request::LibraryAdd {
        paths: Vec::new(),
        folder: folder.clone(),
    }))
    .len();
    if base > proto::MAX_LINE {
        return Err(format!(
            "library add request exceeds the {}-byte limit",
            proto::MAX_LINE
        ));
    }
    let mut requests = Vec::new();
    let mut batch = Vec::new();
    let mut size = base;
    for path in paths {
        let token = serde_json::to_string(&path)
            .map_err(|error| error.to_string())?
            .len();
        if base + token > proto::MAX_LINE {
            return Err(format!(
                "path does not fit in a {}-byte request: {path}",
                proto::MAX_LINE
            ));
        }
        let contribution = token + usize::from(!batch.is_empty());
        if size + contribution > proto::MAX_LINE {
            requests.push(Request::LibraryAdd {
                paths: std::mem::take(&mut batch),
                folder: folder.clone(),
            });
            size = base + token;
        } else {
            size += contribution;
        }
        batch.push(path);
    }
    if !batch.is_empty() || requests.is_empty() {
        requests.push(Request::LibraryAdd {
            paths: batch,
            folder,
        });
    }
    return Ok(requests);
}

#[derive(Default)]
struct AddMerge {
    added: u64,
    skipped: u64,
    results: Vec<Value>,
}

impl AddMerge {
    fn absorb(&mut self, data: &Value) -> Result<(), String> {
        let added = data
            .get("added")
            .and_then(Value::as_u64)
            .ok_or("malformed library add response: missing added")?;
        let skipped = data
            .get("skipped")
            .and_then(Value::as_u64)
            .ok_or("malformed library add response: missing skipped")?;
        let Some(Value::Array(results)) = data.get("results") else {
            return Err("malformed library add response: missing results".into());
        };
        self.added += added;
        self.skipped += skipped;
        self.results.extend(results.iter().cloned());
        return Ok(());
    }

    fn into_value(self) -> Value {
        return json!({
            "added": self.added,
            "skipped": self.skipped,
            "results": self.results,
        });
    }
}

fn send_batch(
    stream: &mut UnixStream,
    request: Request,
    totals: &mut AddMerge,
) -> Result<(), String> {
    let (response, _raw) = client::exchange(stream, request)?;
    let data = client::ok_data(&response)?;
    return totals.absorb(data);
}

fn print_report(totals: AddMerge, json: bool) -> u8 {
    let response = Response::ok(totals.into_value());
    let raw = String::from_utf8_lossy(&proto::encode(&response))
        .trim_end()
        .to_string();
    return client::print_response(&response, &raw, json);
}

pub(super) fn run(
    stream: &mut UnixStream,
    paths: Vec<String>,
    folder: Option<String>,
    json: bool,
) -> u8 {
    let mut requests = match library_add_requests(paths, folder) {
        Ok(requests) => requests,
        Err(message) => {
            eprintln!("lwctl: {message}");
            return EXIT_USAGE;
        }
    };
    if requests.len() == 1
        && let Some(request) = requests.pop()
    {
        return client::send(stream, request, json);
    }
    let mut totals = AddMerge::default();
    let mut failure = None;
    for request in requests {
        if let Err(error) = send_batch(stream, request, &mut totals) {
            failure = Some(error);
            break;
        }
    }
    if let Some(error) = failure {
        if !totals.results.is_empty() {
            let _ = print_report(totals, json);
        }
        return client::fail(&error);
    }
    return print_report(totals, json);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_add_splits_requests_under_the_line_limit() {
        let paths: Vec<String> = (0..900)
            .map(|index| {
                format!(
                    "/Users/kirill/Movies/Wallpapers Collection/Nature Documentaries/clip-{index:04}.mp4"
                )
            })
            .collect();
        let batch = paths.clone();
        let requests = library_add_requests(paths.clone(), Some("Favorites".into()))
            .expect("split library add");
        assert!(requests.len() > 1);
        let mut joined = Vec::new();
        for request in &requests {
            let Request::LibraryAdd {
                paths: chunk,
                folder,
            } = request
            else {
                panic!("expected library add");
            };
            assert_eq!(folder.as_deref(), Some("Favorites"));
            let frame = proto::encode(&RequestEnvelope::new(request.clone()));
            assert!(frame.len() <= proto::MAX_LINE, "{}", frame.len());
            joined.extend(chunk.iter().cloned());
        }
        assert_eq!(joined, batch);
    }

    #[test]
    fn library_add_measures_escaped_paths_and_preserves_single_request() {
        let paths = vec![
            "/Users/kirill/Movies/\"quoted\" \\ slash.mp4".to_string(),
            "/Users/kirill/Movies/caf\u{00e9} \u{4e16}\u{754c}.mp4".to_string(),
        ];
        let requests = library_add_requests(paths.clone(), None).expect("single");
        assert_eq!(requests.len(), 1);
        let expected = Request::LibraryAdd {
            paths,
            folder: None,
        };
        assert_eq!(requests[0], expected);
        assert_eq!(
            proto::encode(&RequestEnvelope::new(requests[0].clone())),
            proto::encode(&RequestEnvelope::new(expected))
        );

        let escaped: Vec<String> = (0..900)
            .map(|index| format!("/Users/kirill/{}\"{index:04}.mp4", "\"".repeat(60)))
            .collect();
        let requests = library_add_requests(escaped.clone(), None).expect("split escaped");
        let mut joined = Vec::new();
        for request in &requests {
            let Request::LibraryAdd { paths, .. } = request else {
                panic!("expected library add");
            };
            let frame = proto::encode(&RequestEnvelope::new(request.clone()));
            assert!(frame.len() <= proto::MAX_LINE, "{}", frame.len());
            joined.extend(paths.iter().cloned());
        }
        assert!(requests.len() > 1);
        assert_eq!(joined, escaped);
    }

    #[test]
    fn library_add_rejects_a_single_oversized_path() {
        let path = "/".to_string() + &"a".repeat(proto::MAX_LINE);
        let error = library_add_requests(vec![path.clone()], None).expect_err("too long");
        assert!(error.contains("does not fit"), "{error}");
        assert!(error.contains(&path), "{error}");
    }

    #[test]
    fn add_merge_sums_counts_and_concatenates_results() {
        let mut totals = AddMerge::default();
        totals
            .absorb(&json!({
                "added": 2,
                "skipped": 1,
                "results": [{"path": "a", "status": "imported"}, {"path": "b", "status": "rejected"}],
            }))
            .expect("first");
        totals
            .absorb(&json!({
                "added": 3,
                "skipped": 2,
                "results": [{"path": "c", "status": "imported"}],
            }))
            .expect("second");
        assert_eq!(
            totals.into_value(),
            json!({
                "added": 5,
                "skipped": 3,
                "results": [
                    {"path": "a", "status": "imported"},
                    {"path": "b", "status": "rejected"},
                    {"path": "c", "status": "imported"},
                ],
            })
        );
    }

    #[test]
    fn add_merge_rejects_malformed_reports() {
        let mut totals = AddMerge::default();
        assert!(totals.absorb(&json!({"added": 1, "skipped": 0})).is_err());
        assert!(totals.absorb(&json!([])).is_err());
    }
}
