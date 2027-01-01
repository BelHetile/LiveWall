use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use proto::{Request, RequestEnvelope, Response, ResponseBody};
use serde_json::Value;

use crate::{EXIT_ERROR, EXIT_NOT_RUNNING, EXIT_OK};

const POLL_INTERVAL: Duration = Duration::from_millis(500);
const TIMEOUT: Duration = Duration::from_mins(1);

pub(super) fn connect() -> Result<UnixStream, u8> {
    let path = proto::socket_path();
    let stream = match UnixStream::connect(&path) {
        Ok(stream) => stream,
        Err(error) => match error.kind() {
            ErrorKind::NotFound | ErrorKind::ConnectionRefused => {
                return Err(report("LiveWall is not running", EXIT_NOT_RUNNING));
            }
            _ => {
                return Err(report(
                    &format!("cannot connect to {}: {error}", path.display()),
                    EXIT_NOT_RUNNING,
                ));
            }
        },
    };
    if stream.set_read_timeout(Some(TIMEOUT)).is_err()
        || stream.set_write_timeout(Some(TIMEOUT)).is_err()
    {
        return Err(report("cannot configure socket timeouts", EXIT_NOT_RUNNING));
    }
    return Ok(stream);
}

pub(super) fn send(stream: &mut UnixStream, request: Request, json: bool) -> u8 {
    return match exchange(stream, request) {
        Ok((response, raw)) => print_response(&response, &raw, json),
        Err(error) => fail(&error),
    };
}

pub(super) fn exchange(
    stream: &mut UnixStream,
    request: Request,
) -> Result<(Response, String), String> {
    let frame = proto::encode(&RequestEnvelope::new(request));
    stream
        .write_all(&frame)
        .map_err(|error| error.to_string())?;
    stream.flush().map_err(|error| error.to_string())?;
    let (response, raw) = read_response(stream)?;
    return Ok((response, raw));
}

fn read_response(stream: &mut UnixStream) -> Result<(Response, String), String> {
    let mut reader = BufReader::new(stream.try_clone().map_err(|error| error.to_string())?);
    let mut line = Vec::new();
    reader
        .read_until(b'\n', &mut line)
        .map_err(|error| error.to_string())?;
    if line.is_empty() {
        return Err("app closed the connection".into());
    }
    let raw = String::from_utf8_lossy(&line).trim_end().to_string();
    let response = proto::decode_response(&line).map_err(|error| error.to_string())?;
    return Ok((response, raw));
}

fn report(message: &str, code: u8) -> u8 {
    eprintln!("lwctl: {message}");
    return code;
}

pub(super) fn fail(message: &str) -> u8 {
    return report(message, EXIT_ERROR);
}

pub(super) fn ok_data(response: &Response) -> Result<&Value, String> {
    return match &response.body {
        ResponseBody::Ok { data } => Ok(data),
        ResponseBody::Err(body) => Err(format!("{:?}: {}", body.code, body.message)),
    };
}

pub(super) fn print_response(response: &Response, raw: &str, json: bool) -> u8 {
    return match ok_data(response) {
        Ok(data) => {
            if json {
                println!("{raw}");
            } else {
                match serde_json::to_string_pretty(data) {
                    Ok(text) => println!("{text}"),
                    Err(_) => println!("{data}"),
                }
            }
            EXIT_OK
        }
        Err(error) => fail(&error),
    };
}

pub(super) fn run_download(stream: &mut UnixStream, request: Request, json: bool) -> u8 {
    return match download(stream, request, json) {
        Ok(code) => code,
        Err(error) => fail(&error),
    };
}

fn download(stream: &mut UnixStream, request: Request, json: bool) -> Result<u8, String> {
    let (response, raw) = exchange(stream, request)?;
    let data = ok_data(&response)?;
    let Some(id) = data.get("id").and_then(Value::as_str) else {
        return Ok(print_response(&response, &raw, json));
    };
    let id = id.to_string();
    if is_terminal(data) {
        finish_download(data)?;
        return Ok(EXIT_OK);
    }
    loop {
        std::thread::sleep(POLL_INTERVAL);
        let (status, _raw) = exchange(stream, Request::DownloadStatus { id: id.clone() })?;
        let data = ok_data(&status)?;
        if let Some(progress) = data.get("progress").and_then(Value::as_f64) {
            eprintln!("{:.1}%", progress * 100.0);
        }
        if is_terminal(data) {
            finish_download(data)?;
            return Ok(EXIT_OK);
        }
    }
}

fn is_terminal(data: &Value) -> bool {
    return matches!(
        data.get("state").and_then(Value::as_str),
        Some("done" | "error" | "cancelled" | "canceled" | "failed")
    );
}

fn finish_download(data: &Value) -> Result<(), String> {
    return match data.get("state").and_then(Value::as_str) {
        Some("error" | "failed") => Err(data
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("download failed")
            .into()),
        Some("cancelled" | "canceled") => Err("download cancelled".into()),
        _ => {
            match data.get("path").and_then(Value::as_str) {
                Some(path) => println!("{path}"),
                None => println!("{data}"),
            }
            Ok(())
        }
    };
}
