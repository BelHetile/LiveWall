use std::cell::Cell;

use block2::RcBlock;
use objc2_foundation::{
    NSData, NSError, NSHTTPURLResponse, NSMutableURLRequest, NSString, NSURL, NSURLResponse, NSURLSession,
};
use tokio::sync::oneshot;

const TIMEOUT: f64 = 60.0;
const AGENT: &str = concat!("LiveWall/", env!("CARGO_PKG_VERSION"));
const FORM: &str = "application/x-www-form-urlencoded";

type Answer = Result<Vec<u8>, String>;

pub async fn get(url: &str) -> Answer {
    return settle(start(url, None)).await;
}

pub async fn post(url: &str, form: &str) -> Answer {
    return settle(start(url, Some(form))).await;
}

async fn settle(started: Result<oneshot::Receiver<Answer>, String>) -> Answer {
    return started?.await.unwrap_or_else(|_| Err("the connection was dropped".to_string()));
}

fn start(url: &str, form: Option<&str>) -> Result<oneshot::Receiver<Answer>, String> {
    let address = NSURL::URLWithString(&NSString::from_str(url)).ok_or("invalid address")?;
    let request = NSMutableURLRequest::requestWithURL(&address);
    request.setTimeoutInterval(TIMEOUT);
    let header = |name: &str, value: &str| {
        request.setValue_forHTTPHeaderField(Some(&NSString::from_str(value)), &NSString::from_str(name));
    };
    header("User-Agent", AGENT);
    if let Some(form) = form {
        header("Content-Type", FORM);
        request.setHTTPMethod(&NSString::from_str("POST"));
        request.setHTTPBody(Some(&NSData::with_bytes(form.as_bytes())));
    }
    let (sender, receiver) = oneshot::channel();
    let sender = Cell::new(Some(sender));
    let done = RcBlock::new(move |data: *mut NSData, response: *mut NSURLResponse, error: *mut NSError| {
        if let Some(sender) = sender.take() {
            let _ = sender.send(unsafe { answer(data.as_ref(), response.as_ref(), error.as_ref()) });
        }
    });
    let task = unsafe { NSURLSession::sharedSession().dataTaskWithRequest_completionHandler(&request, &done) };
    task.resume();
    return Ok(receiver);
}

fn answer(data: Option<&NSData>, response: Option<&NSURLResponse>, error: Option<&NSError>) -> Answer {
    if let Some(error) = error {
        return Err(error.localizedDescription().to_string());
    }
    let status =
        response.and_then(|response| response.downcast_ref::<NSHTTPURLResponse>()).map(NSHTTPURLResponse::statusCode);
    if let Some(status) = status.filter(|status| !(200..300).contains(status)) {
        return Err(format!("the server answered with status {status}"));
    }
    return data.map(NSData::to_vec).ok_or_else(|| "the server sent nothing".to_string());
}
