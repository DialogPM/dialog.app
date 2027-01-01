//! The translation models: which there are, and getting them onto the device.
//!
//! A model translates one way between English and another language, and is a handful of files. Only
//! what a translation needs is downloaded. Models are Mozilla's (Firefox Translations, MPL-2.0);
//! models.rs is written by tools/models.py from their registry.
//!
//! A file counts as installed only under its final name, which it gets after the SHA-256 of what
//! was downloaded and of what came out of it were checked. The name holds a part of that hash, so
//! that a newer version of a model is another file.

mod models;

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use pack_fetch::{remove, storage};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub use models::MODELS;

use crate::{err, Result};

/// Where the files are downloaded from: this address + the path in the table.
/// TEMPORARY, TO BE REPLACED BY OUR OWN HOSTING before release: it is the publisher's file host,
/// which is there for its own browser. Our copy only has to hold the same files under the same
/// names; nothing else changes here.
pub const BASE_URL: &str = "https://firefox-settings-attachments.cdn.mozilla.net/main-workspace/translations-models-v2/";

/// The language every model has on one side.
pub const PIVOT: &str = "en";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Model,
    /// The pieces of words the model knows, for both languages or one of them.
    Vocab,
    SourceVocab,
    TargetVocab,
}

#[derive(Debug)]
pub struct File {
    pub kind: Kind,
    pub path: &'static str,
    /// What is downloaded, compressed.
    pub size: u64,
    pub sha256: &'static str,
    pub unpacked: u64,
    pub unpacked_sha256: &'static str,
}

#[derive(Debug)]
pub struct Model {
    pub from: &'static str,
    pub to: &'static str,
    pub files: &'static [File],
}

impl File {
    fn at(&self, dir: &Path) -> PathBuf {
        dir.join(&self.unpacked_sha256[..32])
    }

    fn part(&self, dir: &Path) -> PathBuf {
        self.at(dir).with_extension("part")
    }

    fn installed(&self, dir: &Path) -> bool {
        fs::metadata(self.at(dir)).is_ok_and(|m| m.is_file() && m.len() == self.unpacked)
    }
}

impl Model {
    pub fn installed(&self, dir: &Path) -> bool {
        self.files.iter().all(|f| f.installed(dir))
    }

    /// The files of an installed model: itself, the vocabulary of the source, that of the target.
    pub fn paths(&self, dir: &Path) -> [PathBuf; 3] {
        let of = |kinds: [Kind; 2]| self.files.iter().find(|f| kinds.contains(&f.kind)).expect("the table is complete").at(dir);
        [of([Kind::Model, Kind::Model]), of([Kind::Vocab, Kind::SourceVocab]), of([Kind::Vocab, Kind::TargetVocab])]
    }

    /// Reads the files again and compares them with the table. What the disk gave back wrong is
    /// deleted, to be downloaded again.
    pub fn verify(&self, dir: &Path) -> Result<()> {
        for f in self.files {
            if pack_fetch::sha256(&f.at(dir))? != f.unpacked_sha256 {
                remove(&f.at(dir))?;
                return err("damaged", "a file of the language is not the expected one");
            }
        }
        Ok(())
    }
}

fn model(from: &str, to: &str) -> Option<&'static Model> {
    MODELS.iter().find(|m| m.from == from && m.to == to)
}

/// The models a translation goes through, in order: one, or two with English in between. None when
/// there are none for it.
pub fn legs(from: &str, to: &str) -> Option<Vec<&'static Model>> {
    if from == to {
        None
    } else if from == PIVOT || to == PIVOT {
        Some(vec![model(from, to)?])
    } else {
        Some(vec![model(from, PIVOT)?, model(PIVOT, to)?])
    }
}

/// Languages with models, English included.
pub fn has(lang: &str) -> bool {
    lang == PIVOT || MODELS.iter().any(|m| m.from == lang)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Unavailable,
    NeedsDownload { bytes: u64 },
    Installed,
}

fn to_fetch(legs: &[&'static Model], dir: &Path) -> Vec<&'static File> {
    let mut files: Vec<&File> = legs.iter().flat_map(|m| m.files).filter(|f| !f.installed(dir)).collect();
    // The two ways of a language may have the same vocabulary.
    files.sort_by_key(|f| f.unpacked_sha256);
    files.dedup_by_key(|f| f.unpacked_sha256);
    files
}

/// Whether a language can be translated into another here and now. The bytes are what is left to
/// download, both models of a pair that goes through English included.
pub fn pair_status(dir: &Path, from: &str, to: &str) -> Status {
    let Some(legs) = legs(from, to) else { return Status::Unavailable };
    match to_fetch(&legs, dir).iter().map(|f| f.size).sum() {
        0 => Status::Installed,
        bytes => Status::NeedsDownload { bytes },
    }
}

fn of(lang: &str) -> impl Iterator<Item = &'static Model> + '_ {
    MODELS.iter().filter(move |m| m.from == lang || m.to == lang)
}

/// Every language there is, with the space it takes here: both its models, of which one may be
/// missing. English has none of its own.
pub fn catalog(dir: &Path) -> Value {
    let size = |lang: &str| {
        let files: HashMap<_, _> = of(lang).filter(|m| m.installed(dir)).flat_map(|m| m.files).map(|f| (f.unpacked_sha256, f.unpacked)).collect();
        files.values().sum::<u64>()
    };
    let langs: Vec<Value> = MODELS
        .iter()
        .filter(|m| m.to == PIVOT)
        .map(|m| json!({ "code": m.from, "on_disk": size(m.from) }))
        .chain([json!({ "code": PIVOT, "on_disk": 0 })])
        .collect();
    json!(langs)
}

/// Deletes a language, and what is left of a download that was not finished. Croatian and Serbian
/// have files in common and go together.
pub fn delete(dir: &Path, lang: &str) -> Result<()> {
    for f in of(lang).filter(|_| lang != PIVOT).flat_map(|m| m.files) {
        remove(&f.at(dir))?;
        remove(&f.part(dir))?;
    }
    Ok(())
}

/// Downloads what a translation still needs. `progress` gets the bytes received and the total.
/// Dropping the future stops it; what was received stays for the next time.
pub async fn download(client: &reqwest::Client, base: &str, dir: &Path, from: &str, to: &str, progress: impl Fn(u64, u64)) -> Result<()> {
    let Some(legs) = legs(from, to) else { return err("not_found", "there is no translation between these languages") };
    fetch_all(client, base, dir, &to_fetch(&legs, dir), progress).await
}

async fn fetch_all(client: &reqwest::Client, base: &str, dir: &Path, files: &[&'static File], progress: impl Fn(u64, u64)) -> Result<()> {
    fs::create_dir_all(dir).or_else(storage)?;
    let total = files.iter().map(|f| f.size).sum();
    let mut before = 0;
    for &f in files {
        pack_fetch::fetch(client, &format!("{base}{}", f.path), &f.part(dir), f.size, |n| progress(before + n, total)).await?;
        let dir = dir.to_path_buf();
        match tokio::task::spawn_blocking(move || check_and_unpack(f, &dir)).await {
            Ok(done) => done?,
            Err(e) => return err("internal", e),
        }
        before += f.size;
    }
    progress(total, total);
    Ok(())
}

/// Unpacks a downloaded file if it is the right one. A wrong one is deleted.
fn check_and_unpack(f: &File, dir: &Path) -> Result<()> {
    let (from, to) = (f.part(dir), f.at(dir));
    let wrong = || {
        remove(&from)?;
        err("damaged", "the file is not the expected one")
    };
    if pack_fetch::sha256(&from)? != f.sha256 {
        return wrong();
    }
    let tmp = to.with_extension("tmp");
    let unpack = || -> Result<bool> {
        let packed = std::io::BufReader::new(fs::File::open(&from).or_else(storage)?);
        let Ok(unpacked) = ruzstd::decoding::StreamingDecoder::new(packed) else { return Ok(false) };
        // One byte more than there should be shows a file that is too long.
        let mut unpacked = unpacked.take(f.unpacked + 1);
        let mut out = fs::File::create(&tmp).or_else(storage)?;
        let (mut hash, mut size, mut buf) = (Sha256::new(), 0, vec![0; 256 * 1024]);
        loop {
            match unpacked.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    hash.update(&buf[..n]);
                    size += n as u64;
                    out.write_all(&buf[..n]).or_else(storage)?;
                }
                Err(_) => return Ok(false),
            }
        }
        out.sync_all().or_else(storage)?;
        Ok(size == f.unpacked && hash.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>() == f.unpacked_sha256)
    };
    match unpack() {
        Ok(true) => {
            fs::rename(&tmp, &to).or_else(storage)?;
            remove(&from)
        }
        other => {
            let _ = fs::remove_file(&tmp);
            other.and_then(|_| wrong())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn sha(data: &[u8]) -> &'static str {
        let s: String = Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect();
        Box::leak(s.into_boxed_str())
    }

    fn packed(data: &[u8]) -> Vec<u8> {
        zstd::encode_all(data, 3).unwrap()
    }

    fn file(data: &[u8], body: &[u8]) -> &'static File {
        Box::leak(Box::new(File {
            kind: Kind::Model,
            path: "f.zst",
            size: body.len() as u64,
            sha256: sha(body),
            unpacked: data.len() as u64,
            unpacked_sha256: sha(data),
        }))
    }

    /// Answers every request with the same body.
    async fn serve(body: Vec<u8>) -> String {
        let at = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = at.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = at.accept().await {
                let mut buf = vec![0; 4096];
                let _ = s.read(&mut buf).await;
                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(head.as_bytes()).await;
                let _ = s.write_all(&body).await;
            }
        });
        format!("http://{addr}/")
    }

    #[test]
    fn the_table_is_complete() {
        assert_eq!(MODELS.len(), 82);
        for m in MODELS {
            assert!(m.from == PIVOT || m.to == PIVOT);
            assert!(model(m.to, m.from).is_some(), "{} has one direction only", m.from);
            m.paths(Path::new("/x"));
            for f in m.files {
                assert!(f.sha256.len() == 64 && f.unpacked_sha256.len() == 64 && f.size > 0 && f.unpacked > f.size);
                assert!(f.path.ends_with(".zst") && !f.path.contains(".."));
            }
        }
        // Languages that share a file come and go together: Croatian and Serbian only.
        let mut owner = HashMap::new();
        for m in MODELS {
            let lang = if m.from == PIVOT { m.to } else { m.from }.replace("sr-Latn", "hr");
            for f in m.files {
                assert_eq!(*owner.entry(f.unpacked_sha256).or_insert(lang.clone()), lang);
            }
        }
    }

    #[test]
    fn a_pair_without_english_takes_two_models() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = |from, to| match pair_status(dir.path(), from, to) {
            Status::NeedsDownload { bytes } => bytes,
            s => panic!("{from}-{to}: {s:?}"),
        };
        assert_eq!(bytes("de", "ro"), bytes("de", "en") + bytes("en", "ro"));
        for (from, to) in [("ro", "ro"), ("sw", "ro"), ("ro", "am"), ("xx", "en"), ("en", "en")] {
            assert_eq!(pair_status(dir.path(), from, to), Status::Unavailable);
        }
        // With one of the two on the device only the other one is left.
        let put = |from, to| {
            for f in model(from, to).unwrap().files {
                fs::File::create(f.at(dir.path())).unwrap().set_len(f.unpacked).unwrap();
            }
        };
        let second = bytes("en", "ro");
        put("de", "en");
        assert_eq!(bytes("de", "ro"), second);
        put("en", "ro");
        assert_eq!(pair_status(dir.path(), "de", "ro"), Status::Installed);
        // Romanian to English was never asked for.
        assert!(matches!(pair_status(dir.path(), "ro", "en"), Status::NeedsDownload { .. }));
        delete(dir.path(), "de").unwrap();
        assert!(matches!(pair_status(dir.path(), "de", "ro"), Status::NeedsDownload { .. }));
        assert_eq!(pair_status(dir.path(), "en", "ro"), Status::Installed);
    }

    #[tokio::test]
    async fn a_file_is_downloaded_checked_and_unpacked() {
        let (dir, data) = (tempfile::tempdir().unwrap(), vec![7u8; 300_000]);
        let body = packed(&data);
        let f = file(&data, &body);
        let base = serve(body).await;
        fetch_all(&reqwest::Client::new(), &base, dir.path(), &[f], |_, _| {}).await.unwrap();
        assert!(f.installed(dir.path()));
        assert_eq!(fs::read(f.at(dir.path())).unwrap(), data);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn a_file_with_another_hash_is_refused() {
        let (dir, data) = (tempfile::tempdir().unwrap(), vec![7u8; 1000]);
        let body = packed(&data);
        // What arrives is not what was announced; or it is, but something else comes out of it.
        let other = File { sha256: sha(b"other"), ..*file(&data, &body) };
        let inside = File { unpacked_sha256: sha(b"other"), ..*file(&data, &body) };
        let longer = File { unpacked: 999, ..*file(&data, &body) };
        let base = serve(body).await;
        for f in [other, inside, longer] {
            let f: &'static File = Box::leak(Box::new(f));
            let e = fetch_all(&reqwest::Client::new(), &base, dir.path(), &[f], |_, _| {}).await.unwrap_err();
            assert!(e.starts_with("damaged: "), "{e}");
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        }
    }

    #[test]
    fn a_file_that_changed_on_the_disk_is_found_and_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let f = file(b"good", b"good");
        let m = Model { from: "xx", to: "en", files: std::slice::from_ref(f) };
        fs::write(f.at(dir.path()), b"good").unwrap();
        m.verify(dir.path()).unwrap();
        fs::write(f.at(dir.path()), b"evil").unwrap();
        assert!(m.installed(dir.path()));
        assert!(m.verify(dir.path()).unwrap_err().starts_with("damaged: "));
        assert!(!m.installed(dir.path()));
    }
}
