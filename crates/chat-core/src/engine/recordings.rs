//! Recordings of conference calls, made on this device (never on the server).
//!
//! The UI records (the computer's webview mixes the call's audio and video) and hands the data
//! over in small pieces as it is produced, so nothing of it waits unencrypted in a browser
//! cache: each piece is written at once to its own file, encrypted like every media file
//! (engine/media.rs, with the key from the password-locked database). When the recording stops
//! the pieces become one encrypted file. A recording interrupted by a crash is put together at
//! the next start from the pieces that made it to disk.
//!
//! Recording is accepted only while this device is in the call and has told the others that it
//! records (`group_call_recording`, engine/group_calls.rs).
//!
//! A finished recording stays here until the user deletes it; it can be sent to the
//! conference's chat as an ordinary (end-to-end encrypted) attachment, so one part is at most
//! [`MAX_RECORDING`] bytes (the attachment limit is 100 MB): the UI starts a new part before
//! that. Recordings follow the media retention period like other media (engine/retention.rs)
//! and go away with their conversation.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::Inner;
use crate::crypto::unb64;
use crate::error::{CoreError, ErrorCode, Result};
use crate::model::Message;
use crate::util::{new_id, now_ms};

/// One part of a recording (below the 100 MB attachment limit, with room for the envelope).
pub const MAX_RECORDING: u64 = 95 * 1024 * 1024;
const MAX_PIECE: usize = 8 * 1024 * 1024;
const KV: &str = "recordings";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Recording {
    pub id: String,
    pub conversation_id: String,
    /// Name of the conference when it was recorded.
    pub title: String,
    pub mime: String,
    pub video: bool,
    pub started_at: i64,
    pub duration_ms: i64,
    pub size: u64,
    /// "recording" | "ready"
    pub state: String,
    /// The encrypted file, once ready (read it through the media commands).
    pub path: Option<String>,
    pub file_name: String,
    /// Sent to the conference's chat from this device.
    #[serde(default)]
    pub sent: bool,
    #[serde(default)]
    pieces: u32,
}

#[derive(Debug, Deserialize)]
pub struct RecordingBeginRequest {
    pub conversation_id: String,
    pub mime: String,
    #[serde(default)]
    pub video: bool,
}

#[derive(Debug, Deserialize)]
pub struct RecordingAppendRequest {
    pub id: String,
    pub data_base64: String,
}

#[derive(Debug, Deserialize)]
pub struct RecordingFinishRequest {
    pub id: String,
    #[serde(default)]
    pub duration_ms: i64,
}

/// File extension and clean MIME type for what a recorder says it produces.
fn container(mime: &str, video: bool) -> (&'static str, &'static str) {
    let m = mime.to_ascii_lowercase();
    match (m.contains("mp4"), m.contains("ogg"), video) {
        (true, _, true) => ("mp4", "video/mp4"),
        (true, _, false) => ("m4a", "audio/mp4"),
        (_, true, false) => ("ogg", "audio/ogg"),
        (_, _, true) => ("webm", "video/webm"),
        (_, _, false) => ("webm", "audio/webm"),
    }
}

impl Inner {
    pub fn recordings_dir(&self) -> PathBuf {
        self.data_dir.join("recordings")
    }

    fn load_recordings(&self) -> Result<Vec<Recording>> {
        Ok(self.db.borrow().kv_get_json(KV)?.unwrap_or_default())
    }

    fn store_recordings(&self, list: &[Recording]) -> Result<()> {
        self.db.borrow().kv_set_json(KV, &list)
    }

    fn piece_path(&self, id: &str, n: u32) -> PathBuf {
        self.recordings_dir().join(format!("{id}.{n}"))
    }

    fn update_recording(&self, id: &str, f: impl FnOnce(&mut Recording)) -> Result<Recording> {
        let mut list = self.load_recordings()?;
        let r = list.iter_mut().find(|r| r.id == id).ok_or_else(|| CoreError::not_found("recording"))?;
        f(r);
        let out = r.clone();
        self.store_recordings(&list)?;
        Ok(out)
    }

    /// Starts a recording of the call this device is in (and has announced it records).
    pub fn recording_begin(&self, req: RecordingBeginRequest) -> Result<Recording> {
        let gid = self.require_group_conv(&req.conversation_id)?;
        if !self.may_record_in(&gid) {
            return Err(CoreError::new(ErrorCode::RecordingNotAllowed, "recording is not allowed in this call"));
        }
        if !self.recording_announced(&gid) {
            return Err(CoreError::new(ErrorCode::Forbidden, "tell the call that you record first"));
        }
        if self.temporary_mode() {
            return Err(CoreError::new(ErrorCode::Forbidden, "nothing is kept in temporary mode"));
        }
        crate::platform::fs::create_dir_all(self.recordings_dir())?;
        let (ext, mime) = container(&req.mime, req.video);
        let id = new_id();
        let title = self.group_row(&gid)?.map(|g| g.name).unwrap_or_default();
        let rec = Recording {
            file_name: format!("conference-{}.{ext}", chrono_stamp(now_ms())),
            id,
            conversation_id: req.conversation_id,
            title,
            mime: mime.to_string(),
            video: req.video,
            started_at: now_ms(),
            duration_ms: 0,
            size: 0,
            state: "recording".into(),
            path: None,
            sent: false,
            pieces: 0,
        };
        let mut list = self.load_recordings()?;
        list.push(rec.clone());
        self.store_recordings(&list)?;
        Ok(rec)
    }

    /// The next piece of a recording in progress.
    pub async fn recording_append(&self, req: RecordingAppendRequest) -> Result<Recording> {
        let data = unb64(&req.data_base64)?;
        if data.is_empty() {
            return Err(CoreError::invalid("empty piece"));
        }
        if data.len() > MAX_PIECE {
            return Err(CoreError::new(ErrorCode::PayloadTooLarge, "piece too large"));
        }
        let rec = self.load_recordings()?.into_iter().find(|r| r.id == req.id).ok_or_else(|| CoreError::not_found("recording"))?;
        if rec.state != "recording" {
            return Err(CoreError::invalid("this recording is finished"));
        }
        if rec.size + data.len() as u64 > MAX_RECORDING {
            return Err(CoreError::new(ErrorCode::PayloadTooLarge, "this part of the recording is full"));
        }
        let len = data.len() as u64;
        self.write_media_file(&self.piece_path(&rec.id, rec.pieces), data).await?;
        self.update_recording(&req.id, |r| {
            r.pieces += 1;
            r.size += len;
            r.duration_ms = (now_ms() - r.started_at).max(0);
        })
    }

    /// Puts the pieces together into the recording's file.
    pub async fn recording_finish(&self, req: RecordingFinishRequest) -> Result<Recording> {
        let rec = self.load_recordings()?.into_iter().find(|r| r.id == req.id).ok_or_else(|| CoreError::not_found("recording"))?;
        if rec.state == "ready" {
            return Ok(rec);
        }
        if rec.pieces == 0 {
            self.recording_delete(&rec.id)?;
            return Err(CoreError::invalid("nothing was recorded"));
        }
        let mut all = Vec::with_capacity(rec.size as usize);
        for n in 0..rec.pieces {
            all.extend(self.read_media_file(&self.piece_path(&rec.id, n)).await?);
        }
        let ext = rec.file_name.rsplit('.').next().unwrap_or("webm");
        let path = self.recordings_dir().join(format!("{}.{ext}", rec.id));
        let size = all.len() as u64;
        self.write_media_file(&path, all).await?;
        for n in 0..rec.pieces {
            super::view_once::secure_remove(&self.piece_path(&rec.id, n));
        }
        self.update_recording(&req.id, |r| {
            r.state = "ready".into();
            r.path = Some(path.to_string_lossy().into_owned());
            r.size = size;
            r.pieces = 0;
            if req.duration_ms > 0 {
                r.duration_ms = req.duration_ms;
            }
        })
    }

    /// The recordings kept on this device (of one conversation, or all), newest first.
    pub fn recordings_list(&self, conversation_id: Option<&str>) -> Result<Vec<Recording>> {
        let mut list: Vec<Recording> =
            self.load_recordings()?.into_iter().filter(|r| conversation_id.is_none_or(|c| r.conversation_id == c)).collect();
        list.sort_by_key(|r| std::cmp::Reverse(r.started_at));
        Ok(list)
    }

    fn remove_recording_files(&self, rec: &Recording) {
        if let Some(p) = &rec.path {
            super::view_once::secure_remove(std::path::Path::new(p));
        }
        for n in 0..rec.pieces {
            super::view_once::secure_remove(&self.piece_path(&rec.id, n));
        }
    }

    pub fn recording_delete(&self, id: &str) -> Result<()> {
        let mut list = self.load_recordings()?;
        let Some(pos) = list.iter().position(|r| r.id == id) else { return Ok(()) };
        let rec = list.remove(pos);
        self.store_recordings(&list)?;
        self.remove_recording_files(&rec);
        Ok(())
    }

    /// Sends a finished recording to its conference's chat, as an attachment.
    pub async fn recording_send(self: &std::rc::Rc<Self>, id: &str) -> Result<Message> {
        let rec = self.load_recordings()?.into_iter().find(|r| r.id == id).ok_or_else(|| CoreError::not_found("recording"))?;
        let path = rec.path.clone().filter(|_| rec.state == "ready").ok_or_else(|| CoreError::invalid("this recording is not finished"))?;
        let req: crate::model::SendMessageRequest = serde_json::from_value(json!({
            "conversation_id": rec.conversation_id,
            "attachments": [{
                "path": path,
                "file_name": rec.file_name,
                "mime": rec.mime,
                "kind": if rec.video { "video" } else { "file" },
                "duration_ms": rec.duration_ms,
            }],
        }))?;
        let msg = self.send_message(req).await?;
        self.update_recording(id, |r| r.sent = true)?;
        Ok(msg)
    }

    /// Writes a decrypted copy where the user chose to save it.
    pub async fn recording_export(&self, id: &str, dest_path: &str) -> Result<()> {
        let rec = self.load_recordings()?.into_iter().find(|r| r.id == id).ok_or_else(|| CoreError::not_found("recording"))?;
        let path = rec.path.filter(|_| rec.state == "ready").ok_or_else(|| CoreError::invalid("this recording is not finished"))?;
        self.export_media_file(std::path::Path::new(&path), std::path::Path::new(dest_path)).await
    }

    /// At start and from time to time: finishes recordings a crash interrupted, drops those
    /// whose conversation is gone or that are past the media retention period, and removes
    /// files in the directory that belong to no recording.
    pub(super) async fn tidy_recordings(&self) -> Result<()> {
        let list = self.load_recordings()?;
        let cutoff = now_ms() - self.media_retention_limit_ms();
        for rec in &list {
            let gone = self.conversation_row(&rec.conversation_id).is_err();
            if gone || rec.started_at <= cutoff {
                self.recording_delete(&rec.id)?;
            } else if rec.state == "recording" && now_ms() - rec.started_at - rec.duration_ms > 120_000 {
                // No piece for two minutes: the recorder is gone.
                if let Err(e) = self.recording_finish(RecordingFinishRequest { id: rec.id.clone(), duration_ms: 0 }).await {
                    log::warn!("recording {}: {e}", rec.id);
                }
            }
        }
        let known: std::collections::HashSet<String> = self.load_recordings()?.into_iter().map(|r| r.id).collect();
        if let Ok(entries) = crate::platform::fs::read_dir(self.recordings_dir()) {
            for e in entries.flatten() {
                let p = e.path();
                let id = p.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_string();
                let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|d| d >= super::media::SWEEP_MIN_AGE);
                if crate::platform::fs::is_file(&p) && old && !known.contains(&id) {
                    super::view_once::secure_remove(&p);
                }
            }
        }
        Ok(())
    }
}

/// "20261129-1530" (UTC) for file names.
fn chrono_stamp(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}{m:02}{d:02}-{:02}{:02}", rem / 3600, rem % 3600 / 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn containers() {
        assert_eq!(container("video/webm;codecs=vp8,opus", true), ("webm", "video/webm"));
        assert_eq!(container("audio/webm;codecs=opus", false), ("webm", "audio/webm"));
        assert_eq!(container("video/mp4", true), ("mp4", "video/mp4"));
        assert_eq!(container("audio/mp4", false), ("m4a", "audio/mp4"));
        assert_eq!(container("", false), ("webm", "audio/webm"));
    }

    #[test]
    fn stamps() {
        assert_eq!(chrono_stamp(0), "19700101-0000");
        // 2026-11-29 15:30:00 UTC
        assert_eq!(chrono_stamp(1_795_966_200_000), "20261129-1530");
        assert_eq!(chrono_stamp(951_782_400_000), "20000229-0000");
    }
}
