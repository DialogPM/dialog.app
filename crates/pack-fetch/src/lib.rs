//! Gets the files of language packs onto the device: speech recognition (crates/voice-text) and
//! translation (crates/translate-text). A download that was broken off goes on from where it
//! stopped, and no file counts before its SHA-256 is the expected one.
//!
//! Errors are strings of the form "<code>: <message>", like those of the core.

use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

pub type Result<T> = std::result::Result<T, String>;

fn err<T>(code: &str, message: impl std::fmt::Display) -> Result<T> {
    Err(format!("{code}: {message}"))
}

/// Deletes a file; one that is not there is fine.
pub fn remove(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => storage(e),
        _ => Ok(()),
    }
}

/// "no_space" when the disk is full, else "storage".
pub fn storage<T>(e: std::io::Error) -> Result<T> {
    err(if e.kind() == std::io::ErrorKind::StorageFull { "no_space" } else { "storage" }, e)
}

/// The SHA-256 of a file, in lower case hex.
pub fn sha256(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path).or_else(storage)?;
    let mut hash = Sha256::new();
    let mut buf = vec![0; 256 * 1024];
    loop {
        match file.read(&mut buf).or_else(storage)? {
            0 => break,
            n => hash.update(&buf[..n]),
        }
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Longest wait for the next piece of a file.
const STALLED: Duration = Duration::from_secs(30);
const PROGRESS_EVERY: Duration = Duration::from_millis(200);

/// Gets what is missing of the file at `url`, of `size` bytes, into `path`; what is already there
/// stays. `progress` gets the bytes there are. Dropping the future stops it, and the next call goes
/// on from there. The result still has to be checked ([`sha256`]).
pub async fn fetch(client: &reqwest::Client, url: &str, path: &Path, size: u64, progress: impl Fn(u64)) -> Result<()> {
    let mut have = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if have > size {
        remove(path)?;
        have = 0;
    }
    progress(have);
    if have == size {
        return Ok(());
    }
    let mut resp = request(client, url, have).await?;
    // A server that does not take up where it stopped sends everything again.
    let go_on = have > 0 && resp.status() == reqwest::StatusCode::PARTIAL_CONTENT;
    if !go_on {
        have = 0;
    }
    // Written in place, not by a background task: a download that is stopped leaves nothing being
    // written behind the back of the next one.
    let mut file = fs::OpenOptions::new().create(true).append(true).open(path).or_else(storage)?;
    if !go_on {
        file.set_len(0).or_else(storage)?;
    }
    let mut told = Instant::now();
    loop {
        let piece = match tokio::time::timeout(STALLED, resp.chunk()).await {
            Ok(Ok(Some(b))) => b,
            Ok(Ok(None)) => break,
            Ok(Err(e)) => return network(e),
            Err(_) => return network("no answer"),
        };
        have += piece.len() as u64;
        if have > size {
            drop(file);
            remove(path)?;
            return err("damaged", "the file is larger than it should be");
        }
        file.write_all(&piece).or_else(storage)?;
        if told.elapsed() >= PROGRESS_EVERY {
            told = Instant::now();
            progress(have);
        }
    }
    file.sync_all().or_else(storage)?;
    if have < size {
        return network("the connection was closed early");
    }
    progress(have);
    Ok(())
}

fn network<T>(e: impl std::fmt::Display) -> Result<T> {
    err("network", e)
}

/// Asks for a file from byte `from` on. The app's HTTP client follows no redirects by itself; here
/// they are followed (file hosts use them), but never from https to anything else.
async fn request(client: &reqwest::Client, url: &str, from: u64) -> Result<reqwest::Response> {
    let mut url = reqwest::Url::parse(url).or_else(network)?;
    for _ in 0..5 {
        let mut req = client.get(url.clone());
        if from > 0 {
            req = req.header(reqwest::header::RANGE, format!("bytes={from}-"));
        }
        let resp = match tokio::time::timeout(STALLED, req.send()).await {
            Ok(r) => r.or_else(network)?,
            Err(_) => return network("no answer"),
        };
        let status = resp.status();
        if status.is_success() {
            return Ok(resp);
        }
        let next = resp.headers().get(reqwest::header::LOCATION).and_then(|v| v.to_str().ok()).and_then(|v| url.join(v).ok());
        match next {
            Some(next) if status.is_redirection() && may_follow(&url, &next) => url = next,
            _ => return network(status),
        }
    }
    network("too many redirects")
}

fn may_follow(from: &reqwest::Url, to: &reqwest::Url) -> bool {
    to.scheme() == "https" || (from.scheme() == "http" && to.scheme() == "http")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn https_is_never_left() {
        let u = |s: &str| reqwest::Url::parse(s).unwrap();
        assert!(may_follow(&u("https://a/x"), &u("https://b/y")));
        assert!(!may_follow(&u("https://a/x"), &u("http://a/x")));
        assert!(!may_follow(&u("https://a/x"), &u("file:///x")));
    }
}
