//! Media settings (per account, the same on all our devices):
//!
//! * `high_quality` (default off): photos are sent at up to `sanitize::MAX_IMAGE_DIM_HIGH`
//!   pixels with a higher JPEG quality instead of the standard `sanitize::MAX_IMAGE_DIM`.
//!   One attachment can ask for the other quality (`OutgoingAttachment::hd`, the HD button of
//!   the send screen). Metadata (EXIF, GPS, ...) is removed in both qualities. The apps that
//!   can shrink videos (iOS) send them at 720p in standard quality and as they are in high.
//! * `auto_download`: which received media are downloaded without asking, per kind (photos,
//!   videos, voice messages, files), on an unmetered network (Wi-Fi, cable: `wifi`) and on
//!   mobile data (`cellular`). Computers are always on the unmetered side. The defaults are
//!   what the apps did before: photos and voice messages always, videos and files never.
//!   Message requests, view-once media and the size limits stay as they were (engine/receive.rs).
//!
//! Like do not disturb (engine/dnd.rs), the settings reach our other devices through the vault
//! settings record (engine/vault.rs); the newest change wins. Whether this device is on mobile
//! data is local (`set_network_metered`, told by the app) and never synced.

use serde::{Deserialize, Serialize};

use super::Inner;
use crate::model::StoredAttachment;
use crate::error::Result;
use crate::util::now_ms;

const KV_KEY: &str = "media_settings";
const KV_METERED: &str = "network_metered";

/// Photos and voice messages up to this size are downloaded without asking.
pub(super) const AUTO_DOWNLOAD_MAX: i64 = 16 * 1024 * 1024;
/// Videos and files up to this size (when their rule allows it).
pub(super) const AUTO_DOWNLOAD_LARGE_MAX: i64 = 64 * 1024 * 1024;

/// When one kind of media is downloaded by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoRule {
    /// On Wi-Fi or any unmetered network (always, on a computer).
    #[serde(default)]
    pub wifi: bool,
    /// On mobile data.
    #[serde(default)]
    pub cellular: bool,
}

impl AutoRule {
    const ALWAYS: AutoRule = AutoRule { wifi: true, cellular: true };
    const NEVER: AutoRule = AutoRule { wifi: false, cellular: false };
}

fn always() -> AutoRule {
    AutoRule::ALWAYS
}

fn never() -> AutoRule {
    AutoRule::NEVER
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoDownload {
    #[serde(default = "always")]
    pub photos: AutoRule,
    #[serde(default = "never")]
    pub videos: AutoRule,
    #[serde(default = "always")]
    pub voice: AutoRule,
    #[serde(default = "never")]
    pub files: AutoRule,
}

impl Default for AutoDownload {
    fn default() -> Self {
        AutoDownload { photos: AutoRule::ALWAYS, videos: AutoRule::NEVER, voice: AutoRule::ALWAYS, files: AutoRule::NEVER }
    }
}

impl AutoDownload {
    /// The rule of an attachment kind ("image", "video", "voice", "file"); None for others.
    fn rule(&self, kind: &str) -> Option<AutoRule> {
        match kind {
            "image" => Some(self.photos),
            "video" => Some(self.videos),
            "voice" => Some(self.voice),
            "file" => Some(self.files),
            _ => None,
        }
    }
}

/// Stored setting (also the vault copy).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct MediaSettingsRecord {
    #[serde(default)]
    pub high_quality: bool,
    #[serde(default)]
    pub auto_download: AutoDownload,
    /// When it was changed (ms), to keep the newest change across devices; 0 = never set.
    #[serde(default)]
    pub updated_at: i64,
}

/// Payload of `get_media_settings` / `set_media_settings` and of the `media_settings_changed`
/// event.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct MediaSettings {
    pub high_quality: bool,
    pub auto_download: AutoDownload,
    /// This device is on mobile data (told by the app; always false on computers).
    pub metered: bool,
}

/// `set_media_settings`: absent fields stay as they are.
#[derive(Debug, Default, Deserialize)]
pub struct MediaSettingsPatch {
    pub high_quality: Option<bool>,
    pub auto_download: Option<AutoDownloadPatch>,
}

#[derive(Debug, Default, Deserialize)]
pub struct AutoDownloadPatch {
    pub photos: Option<AutoRulePatch>,
    pub videos: Option<AutoRulePatch>,
    pub voice: Option<AutoRulePatch>,
    pub files: Option<AutoRulePatch>,
}

#[derive(Debug, Default, Deserialize)]
pub struct AutoRulePatch {
    pub wifi: Option<bool>,
    pub cellular: Option<bool>,
}

fn patch_rule(cur: AutoRule, p: Option<AutoRulePatch>) -> AutoRule {
    match p {
        Some(p) => AutoRule { wifi: p.wifi.unwrap_or(cur.wifi), cellular: p.cellular.unwrap_or(cur.cellular) },
        None => cur,
    }
}

#[derive(Debug, Deserialize)]
pub struct MeteredReq {
    pub metered: bool,
}

impl Inner {
    pub(super) fn media_settings_record(&self) -> MediaSettingsRecord {
        self.db.borrow().kv_get_json(KV_KEY).ok().flatten().unwrap_or_default()
    }

    fn network_metered(&self) -> bool {
        self.db.borrow().kv_get_json(KV_METERED).ok().flatten().unwrap_or(false)
    }

    pub fn get_media_settings(&self) -> MediaSettings {
        let r = self.media_settings_record();
        MediaSettings { high_quality: r.high_quality, auto_download: r.auto_download, metered: self.network_metered() }
    }

    /// Photos are sent in high quality unless the attachment asks otherwise.
    pub(super) fn send_high_quality(&self) -> bool {
        self.media_settings_record().high_quality
    }

    /// The rules allow downloading this attachment without asking, on the current network.
    /// (Message requests and view-once media are decided by the callers.)
    pub(super) fn auto_download_allowed(&self, kind: &str, size: i64) -> bool {
        let Some(rule) = self.media_settings_record().auto_download.rule(kind) else { return false };
        let on = if self.network_metered() { rule.cellular } else { rule.wifi };
        let max = if kind == "image" || kind == "voice" { AUTO_DOWNLOAD_MAX } else { AUTO_DOWNLOAD_LARGE_MAX };
        on && size <= max
    }

    /// Attachments of accepted conversations that the rules download now (engine/requests.rs).
    pub(super) fn auto_downloadable(&self, a: &StoredAttachment) -> bool {
        self.auto_download_allowed(&a.kind, a.size)
    }

    pub async fn set_media_settings(&self, patch: MediaSettingsPatch) -> Result<MediaSettings> {
        let cur = self.media_settings_record();
        let auto = match patch.auto_download {
            Some(p) => AutoDownload {
                photos: patch_rule(cur.auto_download.photos, p.photos),
                videos: patch_rule(cur.auto_download.videos, p.videos),
                voice: patch_rule(cur.auto_download.voice, p.voice),
                files: patch_rule(cur.auto_download.files, p.files),
            },
            None => cur.auto_download,
        };
        let r = MediaSettingsRecord {
            high_quality: patch.high_quality.unwrap_or(cur.high_quality),
            auto_download: auto,
            updated_at: now_ms().max(cur.updated_at + 1),
        };
        self.db.borrow().kv_set_json(KV_KEY, &r)?;
        self.vault_put_settings().await;
        let state = self.get_media_settings();
        self.emit("media_settings_changed", &state);
        Ok(state)
    }

    /// The app tells whether this device is on mobile data now (never synced).
    pub fn set_network_metered(&self, metered: bool) -> Result<MediaSettings> {
        if metered != self.network_metered() {
            self.db.borrow().kv_set_json(KV_METERED, &metered)?;
        }
        Ok(self.get_media_settings())
    }

    /// The settings from another of our devices (vault settings record): newest change wins.
    pub(super) fn apply_synced_media_settings(&self, remote: MediaSettingsRecord) -> Result<()> {
        if remote.updated_at <= self.media_settings_record().updated_at {
            return Ok(());
        }
        let before = self.get_media_settings();
        self.db.borrow().kv_set_json(KV_KEY, &remote)?;
        let after = self.get_media_settings();
        if after != before {
            self.emit("media_settings_changed", &after);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Core, CoreConfig, EventSink};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Events(Mutex<Vec<(String, serde_json::Value)>>);
    impl EventSink for Events {
        fn emit(&self, e: &str, v: serde_json::Value) {
            self.0.lock().unwrap().push((e.to_string(), v));
        }
    }

    #[test]
    fn defaults_and_old_records() {
        let d = MediaSettingsRecord::default();
        assert!(!d.high_quality && d.updated_at == 0);
        assert_eq!(d.auto_download.photos, AutoRule::ALWAYS);
        assert_eq!(d.auto_download.voice, AutoRule::ALWAYS);
        assert_eq!(d.auto_download.videos, AutoRule::NEVER);
        assert_eq!(d.auto_download.files, AutoRule::NEVER);
        // Missing fields (a record from a future or partial writer) keep the defaults.
        let r: MediaSettingsRecord = serde_json::from_str(r#"{"auto_download":{"videos":{"wifi":true}},"updated_at":5}"#).unwrap();
        assert_eq!(r.auto_download.videos, AutoRule { wifi: true, cellular: false });
        assert_eq!(r.auto_download.photos, AutoRule::ALWAYS);
        assert!(!r.high_quality);
    }

    #[tokio::test]
    async fn set_sync_and_rules() {
        let dir = tempfile::tempdir().unwrap();
        let events = Arc::new(Events::default());
        let core = Core::start(CoreConfig {
            data_dir: dir.path().to_path_buf(),
            db_key: [7u8; 32],
            default_server_url: String::new(),
            platform: "test".into(),
            events: events.clone(),
        })
        .unwrap();
        core.run(|i| async move {
            let st = i.get_media_settings();
            assert!(!st.high_quality && !st.metered);
            // The defaults are the old behaviour.
            assert!(i.auto_download_allowed("image", 1000) && i.auto_download_allowed("voice", 1000));
            assert!(!i.auto_download_allowed("video", 1000) && !i.auto_download_allowed("file", 1000));
            assert!(!i.auto_download_allowed("image", AUTO_DOWNLOAD_MAX + 1));
            assert!(!i.auto_download_allowed("sticker", 10));

            let p: MediaSettingsPatch =
                serde_json::from_value(serde_json::json!({"auto_download": {"videos": {"wifi": true}, "photos": {"cellular": false}}})).unwrap();
            let st = i.set_media_settings(p).await?;
            assert_eq!(st.auto_download.videos, AutoRule { wifi: true, cellular: false });
            assert_eq!(st.auto_download.photos, AutoRule { wifi: true, cellular: false }, "a patch keeps the other field");
            assert!(i.auto_download_allowed("video", AUTO_DOWNLOAD_MAX + 1) && !i.auto_download_allowed("video", AUTO_DOWNLOAD_LARGE_MAX + 1));
            // On mobile data the cellular rules apply.
            assert!(i.set_network_metered(true)?.metered);
            assert!(!i.auto_download_allowed("video", 1000) && !i.auto_download_allowed("image", 1000));
            assert!(i.auto_download_allowed("voice", 1000));
            i.set_network_metered(false)?;

            let st = i.set_media_settings(MediaSettingsPatch { high_quality: Some(true), auto_download: None }).await?;
            assert!(st.high_quality && i.send_high_quality());
            assert_eq!(st.auto_download.videos, AutoRule { wifi: true, cellular: false });

            // An older change from another device loses; a newer one wins.
            let local = i.media_settings_record();
            i.apply_synced_media_settings(MediaSettingsRecord { updated_at: local.updated_at - 1, ..Default::default() })?;
            assert!(i.send_high_quality());
            i.apply_synced_media_settings(MediaSettingsRecord { updated_at: local.updated_at + 1, ..Default::default() })?;
            assert!(!i.send_high_quality() && !i.auto_download_allowed("video", 1000));
            Ok(())
        })
        .await
        .unwrap();
        let changes = events.0.lock().unwrap().iter().filter(|(e, _)| e == "media_settings_changed").count();
        assert_eq!(changes, 3, "every set, and the synced change that changed something");
    }
}
