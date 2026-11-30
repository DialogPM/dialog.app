//! The assistant's global settings and the pure rules built on them: when it may answer
//! (working hours in device local time, "late"), which assistant answers which peer, and the
//! reply limits. Kept free of the engine so every rule is unit-tested on its own.

use serde::{Deserialize, Serialize};

/// `assistant_get_settings` / `assistant_set_settings` and the `assistant_settings` event.
/// Unknown or missing fields take their defaults; [`AssistantSettings::normalized`] clamps
/// whatever the UI sends.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AssistantSettings {
    pub enabled: bool,
    /// "always" | "off_hours" | "late".
    pub when: String,
    /// For "late": answer only when the user has not replied within this many minutes.
    pub late_minutes: i64,
    /// The user's WORKING hours (device local time).
    pub schedule: Schedule,
    /// "friendly" | "formal" | "short".
    pub tone: String,
    pub escalate: EscalateRules,
    /// Answer message requests (strangers) too.
    pub answer_unknown: bool,
    /// After the user wrote in a chat themself, the assistant comes back after this many
    /// minutes without another message of theirs; 0 = only when handed back.
    pub handback_minutes: i64,
    pub limit_per_hour: i64,
    pub limit_per_conversation_hour: i64,
    /// Text of the notice sent before the first reply in a chat (the UI sets it in the
    /// user's language).
    pub notice_text: String,
    /// Sent (labelled as a reply) when the person asks for a human and the chat is handed to
    /// the user; empty: nothing is sent. The UI sets it in the user's language.
    pub handoff_text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Schedule {
    /// Seven days, Monday first.
    pub days: Vec<bool>,
    /// "HH:MM".
    pub start: String,
    pub end: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EscalateRules {
    /// The person asks for a human (also the "I want to talk to a human" button).
    pub ask: bool,
    /// Payments, money, prices.
    pub pay: bool,
    /// Complaints, anger.
    pub complaint: bool,
    /// The model is not sure of the answer.
    pub unsure: bool,
}

impl Default for EscalateRules {
    fn default() -> Self {
        Self { ask: true, pay: true, complaint: true, unsure: true }
    }
}

impl Default for Schedule {
    fn default() -> Self {
        Self { days: vec![true, true, true, true, true, false, false], start: "08:00".into(), end: "20:00".into() }
    }
}

impl Default for AssistantSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            when: "off_hours".into(),
            late_minutes: 5,
            schedule: Schedule::default(),
            tone: "friendly".into(),
            escalate: EscalateRules::default(),
            answer_unknown: false,
            handback_minutes: 60,
            limit_per_hour: 30,
            limit_per_conversation_hour: 10,
            notice_text: String::new(),
            handoff_text: String::new(),
        }
    }
}

/// Used when the UI never set a notice text (the notice cannot be turned off).
pub const DEFAULT_NOTICE: &str =
    "This is an automatic assistant answering for the person you wrote to. They can read this conversation and may answer themselves.";
const MAX_NOTICE: usize = 1000;

impl AssistantSettings {
    /// Clamps every field to something the runner can use.
    pub fn normalized(mut self) -> Self {
        let d = Self::default();
        if !matches!(self.when.as_str(), "always" | "off_hours" | "late") {
            self.when = d.when;
        }
        self.late_minutes = self.late_minutes.clamp(1, 24 * 60);
        self.schedule.days.resize(7, false);
        if parse_hhmm(&self.schedule.start).is_none() {
            self.schedule.start = d.schedule.start.clone();
        }
        if parse_hhmm(&self.schedule.end).is_none() {
            self.schedule.end = d.schedule.end;
        }
        if !matches!(self.tone.as_str(), "friendly" | "formal" | "short") {
            self.tone = d.tone;
        }
        self.handback_minutes = self.handback_minutes.clamp(0, 7 * 24 * 60);
        self.limit_per_hour = self.limit_per_hour.clamp(1, 1000);
        self.limit_per_conversation_hour = self.limit_per_conversation_hour.clamp(1, 1000);
        self.notice_text = self.notice_text.trim().chars().take(MAX_NOTICE).collect();
        self.handoff_text = self.handoff_text.trim().chars().take(MAX_NOTICE).collect();
        self
    }

    pub fn notice(&self) -> &str {
        if self.notice_text.trim().is_empty() {
            DEFAULT_NOTICE
        } else {
            &self.notice_text
        }
    }
}

/// "HH:MM" (also "H:MM", "24:00") to minutes after midnight.
pub fn parse_hhmm(s: &str) -> Option<u32> {
    let (h, m) = s.trim().split_once(':')?;
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    if m >= 60 || h > 24 || (h == 24 && m != 0) {
        return None;
    }
    Some(h * 60 + m)
}

/// Whether `minute` (after local midnight) of `weekday` (0 = Monday) is inside the working
/// hours. An interval whose end is before its start runs past midnight: the hours after
/// midnight belong to the day it started on. Start equal to end: the whole day.
pub fn in_working_hours(s: &Schedule, weekday: u32, minute: u32) -> bool {
    let day = |d: u32| s.days.get((d % 7) as usize).copied().unwrap_or(false);
    let (Some(start), Some(end)) = (parse_hhmm(&s.start), parse_hhmm(&s.end)) else { return false };
    if start == end {
        return day(weekday);
    }
    if start < end {
        day(weekday) && minute >= start && minute < end
    } else {
        (day(weekday) && minute >= start) || (day(weekday + 6) && minute < end)
    }
}

/// The local weekday (0 = Monday) and minute of the day right now.
pub fn local_now() -> (u32, u32) {
    use chrono::{Datelike, Timelike};
    let now = chrono::Local::now();
    (now.weekday().num_days_from_monday(), now.hour() * 60 + now.minute())
}

/// The time part of the `when` rule: "off_hours" answers only outside the working hours.
/// ("late" waits instead, see [`late_due`].)
pub fn when_allows(settings: &AssistantSettings, weekday: u32, minute: u32) -> bool {
    match settings.when.as_str() {
        "off_hours" => !in_working_hours(&settings.schedule, weekday, minute),
        _ => true,
    }
}

/// "late": the oldest unanswered message (received at `since`) waited long enough.
pub fn late_due(since: i64, now: i64, late_minutes: i64) -> bool {
    now.saturating_sub(since) >= late_minutes.saturating_mul(60_000)
}

/// Whether an assistant's scope covers the peer.
pub fn scope_matches(scope: &str, ids: &[String], peer: &str) -> bool {
    match scope {
        "only" => ids.iter().any(|i| i == peer),
        "except" => !ids.iter().any(|i| i == peer),
        _ => true,
    }
}

/// Whether one more reply fits the limits (`total` / `in_conv`: replies in the last hour).
pub fn within_limits(settings: &AssistantSettings, total: i64, in_conv: i64) -> bool {
    total < settings.limit_per_hour && in_conv < settings.limit_per_conversation_hour
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sched(days: [bool; 7], start: &str, end: &str) -> Schedule {
        Schedule { days: days.to_vec(), start: start.into(), end: end.into() }
    }

    const H: u32 = 60;

    #[test]
    fn working_hours_on_each_weekday() {
        let s = Schedule::default(); // Mon–Fri 08:00–20:00
        for day in 0..7 {
            let working_day = day < 5;
            assert_eq!(in_working_hours(&s, day, 8 * H), working_day, "day {day} 08:00");
            assert_eq!(in_working_hours(&s, day, 19 * H + 59), working_day, "day {day} 19:59");
            assert!(!in_working_hours(&s, day, 20 * H), "day {day} 20:00 is after work");
            assert!(!in_working_hours(&s, day, 7 * H + 59), "day {day} 07:59");
        }
    }

    #[test]
    fn working_hours_across_midnight() {
        // Night shift Friday and Saturday, 22:00–06:00.
        let s = sched([false, false, false, false, true, true, false], "22:00", "06:00");
        assert!(in_working_hours(&s, 4, 23 * H), "Friday 23:00");
        assert!(in_working_hours(&s, 5, 3 * H), "Saturday 03:00 belongs to Friday's shift");
        assert!(in_working_hours(&s, 5, 22 * H + 30), "Saturday 22:30");
        assert!(in_working_hours(&s, 6, 5 * H + 59), "Sunday 05:59 belongs to Saturday's shift");
        assert!(!in_working_hours(&s, 6, 6 * H), "Sunday 06:00");
        assert!(!in_working_hours(&s, 4, 3 * H), "Friday 03:00: Thursday had no shift");
        assert!(!in_working_hours(&s, 0, 2 * H), "Monday 02:00: Sunday had no shift");
        assert!(!in_working_hours(&s, 4, 12 * H));
        // Sunday's shift runs into Monday (weekday wraps).
        let s = sched([false, false, false, false, false, false, true], "20:00", "02:00");
        assert!(in_working_hours(&s, 0, H), "Monday 01:00 belongs to Sunday");
    }

    #[test]
    fn whole_day_and_bad_times() {
        let s = sched([true, false, false, false, false, false, false], "00:00", "00:00");
        assert!(in_working_hours(&s, 0, 0) && in_working_hours(&s, 0, 23 * H + 59));
        assert!(!in_working_hours(&s, 1, 12 * H));
        assert_eq!(parse_hhmm("24:00"), Some(1440));
        assert_eq!(parse_hhmm("7:05"), Some(425));
        for bad in ["", "25:00", "12:60", "x:10", "12"] {
            assert_eq!(parse_hhmm(bad), None, "{bad}");
        }
        let s = sched([true; 7], "09:00", "24:00");
        assert!(in_working_hours(&s, 2, 23 * H + 59));
    }

    #[test]
    fn when_rules() {
        let mut st = AssistantSettings { enabled: true, ..Default::default() };
        assert!(!when_allows(&st, 0, 10 * H), "off_hours: not during work");
        assert!(when_allows(&st, 0, 21 * H));
        assert!(when_allows(&st, 6, 10 * H), "Sunday is off");
        st.when = "always".into();
        assert!(when_allows(&st, 0, 10 * H));
        st.when = "late".into();
        assert!(when_allows(&st, 0, 10 * H), "late waits, it does not look at the clock");
        assert!(!late_due(1_000, 1_000 + 4 * 60_000, 5));
        assert!(late_due(1_000, 1_000 + 5 * 60_000, 5));
    }

    #[test]
    fn scope_and_limits() {
        let ids = vec!["a".to_string(), "b".to_string()];
        assert!(scope_matches("all", &ids, "z"));
        assert!(scope_matches("only", &ids, "a") && !scope_matches("only", &ids, "z"));
        assert!(!scope_matches("except", &ids, "b") && scope_matches("except", &ids, "z"));
        assert!(!scope_matches("only", &[], "a"), "only nobody");
        let st = AssistantSettings { limit_per_hour: 3, limit_per_conversation_hour: 2, ..Default::default() };
        assert!(within_limits(&st, 0, 0) && within_limits(&st, 2, 1));
        assert!(!within_limits(&st, 2, 2), "the conversation's limit");
        assert!(!within_limits(&st, 3, 0), "the total limit");
    }

    #[test]
    fn normalized_clamps() {
        let s: AssistantSettings = serde_json::from_value(serde_json::json!({
            "enabled": true, "when": "sometimes", "late_minutes": 0, "schedule": {"days": [true], "start": "99:00", "end": "18:30"},
            "tone": "rude", "limit_per_hour": -4, "limit_per_conversation_hour": 100000, "handback_minutes": -1,
            "notice_text": "  hi  "
        }))
        .unwrap();
        let s = s.normalized();
        assert_eq!((s.when.as_str(), s.late_minutes, s.tone.as_str()), ("off_hours", 1, "friendly"));
        assert_eq!(s.schedule.days, vec![true, false, false, false, false, false, false]);
        assert_eq!((s.schedule.start.as_str(), s.schedule.end.as_str()), ("08:00", "18:30"));
        assert_eq!((s.limit_per_hour, s.limit_per_conversation_hour, s.handback_minutes), (1, 1000, 0));
        assert_eq!(s.notice(), "hi");
        assert!(s.escalate.ask && s.escalate.unsure, "missing rules default to on");
        assert_eq!(AssistantSettings::default().notice(), DEFAULT_NOTICE);
    }
}
