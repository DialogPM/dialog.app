//! What the operator set for calls (`call_rules` of `/v1/info`): how the apps set them up, and
//! what phones of some models leave out. Read each time the connection comes up and while it
//! stays up (engine/net.rs), kept for the time without one, and handed to the UIs with the call
//! settings (engine/call_settings.rs), which apply all of it except `consent_seconds`
//! (engine/group_calls.rs).
//!
//! A server that does not say (an older one, or someone else's) means the defaults, which are
//! what the apps do by themselves; so does each value that makes no sense, on its own.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// More than the server takes: nothing beyond is kept.
const MAX_MODELS: usize = 200;
const MAX_PATTERN: usize = 64;
const CONSENT_SECONDS: (i64, i64) = (10, 120);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CallRules {
    /// A device that is called gets its connection ready while it rings.
    pub prepare_ringing: bool,
    /// The caller's candidates go out while the other side rings (accepted chats only).
    pub early_candidates: bool,
    /// Phones that send video with restrictions, by model.
    pub video_models: Vec<VideoModel>,
    /// Phones that take the echo out in software, by model.
    pub echo_models: Vec<String>,
    /// Calls without captures are offered. Off, a request of someone else still counts.
    pub no_capture: bool,
    /// How long someone in a conference has to agree to a recording before their device leaves.
    pub consent_seconds: i64,
}

/// A model ("SM-A125F", "iPhone12,1") or its beginning followed by `*`, and what it may not do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoModel {
    pub model: String,
    #[serde(default)]
    pub no_vp9: bool,
    /// The largest picture its camera is opened at: "720", "480" or "360"; null: as the app says.
    #[serde(default)]
    pub start: Option<String>,
}

impl Default for CallRules {
    fn default() -> Self {
        CallRules { prepare_ringing: true, early_candidates: true, video_models: Vec::new(), echo_models: Vec::new(), no_capture: true, consent_seconds: 30 }
    }
}

fn pattern(v: &Value) -> Option<String> {
    v.as_str().map(str::trim).filter(|s| !s.is_empty() && s.len() <= MAX_PATTERN).map(str::to_string)
}

impl CallRules {
    pub(super) fn read(v: Option<&Value>) -> CallRules {
        let d = CallRules::default();
        let Some(v) = v else { return d };
        let on = |key: &str, default: bool| v[key].as_bool().unwrap_or(default);
        let list = |key: &str| v[key].as_array().map(Vec::as_slice).unwrap_or_default().iter().take(MAX_MODELS);
        CallRules {
            prepare_ringing: on("prepare_ringing", d.prepare_ringing),
            early_candidates: on("early_candidates", d.early_candidates),
            video_models: list("video_models")
                .filter_map(|e| {
                    Some(VideoModel {
                        model: pattern(&e["model"])?,
                        no_vp9: e["no_vp9"] == true,
                        start: e["start"].as_str().filter(|s| ["720", "480", "360"].contains(s)).map(str::to_string),
                    })
                })
                .collect(),
            echo_models: list("echo_models").filter_map(pattern).collect(),
            no_capture: on("no_capture", d.no_capture),
            consent_seconds: v["consent_seconds"].as_i64().unwrap_or(d.consent_seconds).clamp(CONSENT_SECONDS.0, CONSENT_SECONDS.1),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn missing_or_wrong_values_are_the_defaults() {
        let d = CallRules::default();
        for v in [json!(null), json!({}), json!([]), json!("x"), json!(7)] {
            assert_eq!(CallRules::read(Some(&v)), d, "{v}");
        }
        assert_eq!(CallRules::read(None), d);
        let wrong = json!({"prepare_ringing": 0, "early_candidates": "no", "video_models": {}, "echo_models": "x", "no_capture": null, "consent_seconds": "60"});
        assert_eq!(CallRules::read(Some(&wrong)), d);
        // One wrong value does not take the others with it.
        let some = CallRules::read(Some(&json!({"prepare_ringing": false, "no_capture": 3, "later": {"x": 1}})));
        assert_eq!(some, CallRules { prepare_ringing: false, ..d });
    }

    #[test]
    fn what_the_server_says() {
        let r = CallRules::read(Some(&json!({
            "prepare_ringing": false, "early_candidates": false, "no_capture": false, "consent_seconds": 45,
            "video_models": [
                {"model": "SM-A12*", "no_vp9": true, "start": "480"},
                {"model": " iPhone12,1 ", "start": "1080"},
                {"no_vp9": true}, "x", {"model": ""},
            ],
            "echo_models": ["Pixel 8", 3, "", "x".repeat(65)],
        })));
        assert!(!r.prepare_ringing && !r.early_candidates && !r.no_capture);
        assert_eq!(r.consent_seconds, 45);
        assert_eq!(
            r.video_models,
            [
                VideoModel { model: "SM-A12*".into(), no_vp9: true, start: Some("480".into()) },
                VideoModel { model: "iPhone12,1".into(), no_vp9: false, start: None },
            ]
        );
        assert_eq!(r.echo_models, ["Pixel 8"]);
        let kept: CallRules = serde_json::from_value(serde_json::to_value(&r).unwrap()).unwrap();
        assert_eq!(kept, r);
        for (said, used) in [(0, 10), (10, 10), (120, 120), (9999, 120), (-5, 10)] {
            assert_eq!(CallRules::read(Some(&json!({"consent_seconds": said}))).consent_seconds, used);
        }
        assert_eq!(CallRules::read(Some(&json!({"echo_models": vec!["x"; 500]}))).echo_models.len(), MAX_MODELS);
    }
}
