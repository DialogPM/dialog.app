//! Notification profiles: named sets of rules ("Work", "Sleep") that, while one is on, keep
//! every chat quiet except the chats and people it allows. A profile has a name and an emoji,
//! the chats it allows ("peer:<account id>" / "group:<group id>", like engine/chat_folders.rs),
//! whether calls from everyone still ring, whether @mentions still notify, and an optional
//! weekly schedule (days, start and end in local time; an end before the start runs past
//! midnight) that turns it on by itself.
//!
//! At most one profile is on at a time. The user's own choice (on until turned off, for an
//! hour, until the end of its schedule, or off until a time) wins over the schedules; when it
//! runs out, the schedules decide again. Do not disturb (engine/dnd.rs) keeps working beside
//! the profiles and stays the stronger rule: while it is on nothing rings at all.
//!
//! Here the core decides which calls ring (engine/calls.rs, engine/group_calls.rs); the apps
//! decide which messages notify with the same rules (app/src/lib/notificationProfiles.ts,
//! mobile/lib/state/notification_profiles.dart), from the state given here.
//!
//! The list and the user's choice reach our other devices through the vault settings record
//! (engine/vault.rs), each part with its own time: the newest change wins, like engine/dnd.rs.

use std::collections::BTreeMap;

use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime, TimeZone};
use serde::{Deserialize, Serialize};

use super::chat_folders::valid_chat_ref;
use super::Inner;
use crate::error::{CoreError, Result};
use crate::util::now_ms;

/// The most profiles an account can have.
pub const MAX_PROFILES: usize = 10;
/// Longest profile name (characters).
pub const MAX_NAME_CHARS: usize = 32;
const MAX_EMOJI_BYTES: usize = 32;
/// The most chats a profile can allow.
pub const MAX_ALLOWED: usize = 500;
/// `until` of "until I turn it off" (the same value as engine/dnd.rs).
pub const PROFILE_FOREVER: i64 = i64::MAX;
/// Requested ends at or beyond this mean "until I turn it off" (as engine/dnd.rs).
const FOREVER_FROM: i64 = 1_000_000_000_000_000;
/// Requested end meaning "until the end of its schedule".
pub const UNTIL_SCHEDULE_END: i64 = -1;
const KV_KEY: &str = "notification_profiles";
/// How often the schedules are looked at (a change is announced within this time).
const CHECK_EVERY: std::time::Duration = std::time::Duration::from_secs(20);

fn yes() -> bool {
    true
}

/// When a profile turns on by itself. Days: 0 = Monday … 6 = Sunday. Minutes of the day
/// (0..1440), local time; an end before the start runs past midnight (into the next day); the
/// same start and end mean the whole day.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProfileSchedule {
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub days: Vec<u8>,
    #[serde(default)]
    pub start: u16,
    #[serde(default)]
    pub end: u16,
}

/// One profile (as stored, synced and given to the apps).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NotificationProfile {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emoji: Option<String>,
    /// Chats whose messages and calls still notify ("peer:<account id>" / "group:<group id>").
    #[serde(default)]
    pub allowed: Vec<String>,
    /// Calls from anyone still ring (messages stay quiet).
    #[serde(default)]
    pub calls_from_everyone: bool,
    /// Messages that @mention us still notify.
    #[serde(default = "yes")]
    pub mentions: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<ProfileSchedule>,
}

/// The user's own choice. `until` > now: `profile_id` is on (None: every profile is off, the
/// schedules too) until then; otherwise the schedules decide.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ManualChoice {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
    #[serde(default)]
    pub until: i64,
    #[serde(default)]
    pub updated_at: i64,
}

/// Stored state (also the vault copy).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NotificationProfilesRecord {
    #[serde(default)]
    pub profiles: Vec<NotificationProfile>,
    /// When the list was changed (ms); 0 = never.
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub manual: ManualChoice,
}

/// The profile on right now.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ActiveProfile {
    pub id: String,
    /// When it goes off by itself (ms); [`PROFILE_FOREVER`] = when the user turns it off.
    pub until: i64,
    /// Turned on by the user (false: by its schedule).
    pub manual: bool,
}

/// Payload of `get_notification_profiles` and the other calls, and of the
/// `notification_profiles_changed` event.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NotificationProfiles {
    pub profiles: Vec<NotificationProfile>,
    pub active: Option<ActiveProfile>,
    /// For each profile with a schedule, the end of its current or next window (ms): what
    /// "until the end of its schedule" would mean now.
    pub schedule_ends: BTreeMap<String, i64>,
    pub max: usize,
}

/// Tidies a profile (trimmed name and emoji, sorted days, no repeated chats) and checks it.
fn clean_profile(mut p: NotificationProfile) -> Result<NotificationProfile> {
    if !crate::util::is_id(&p.id) {
        return Err(CoreError::invalid("invalid profile id"));
    }
    p.name = p.name.trim().to_string();
    if p.name.is_empty() || p.name.chars().count() > MAX_NAME_CHARS || p.name.chars().any(char::is_control) {
        return Err(CoreError::invalid("invalid profile name"));
    }
    p.emoji = p.emoji.map(|e| e.trim().to_string()).filter(|e| !e.is_empty());
    if p.emoji.as_ref().is_some_and(|e| e.len() > MAX_EMOJI_BYTES || e.chars().any(|c| c.is_control() || c.is_whitespace())) {
        return Err(CoreError::invalid("invalid profile emoji"));
    }
    let mut seen = std::collections::HashSet::new();
    p.allowed.retain(|r| seen.insert(r.clone()));
    if p.allowed.len() > MAX_ALLOWED || !p.allowed.iter().all(|r| valid_chat_ref(r)) {
        return Err(CoreError::invalid("invalid profile chats"));
    }
    if let Some(s) = &mut p.schedule {
        s.days.sort_unstable();
        s.days.dedup();
        if s.days.iter().any(|d| *d > 6) || s.start >= 1440 || s.end >= 1440 {
            return Err(CoreError::invalid("invalid profile schedule"));
        }
    }
    Ok(p)
}

/// Checks a whole list (at most [`MAX_PROFILES`], ids not repeated).
pub fn clean_profiles(profiles: Vec<NotificationProfile>) -> Result<Vec<NotificationProfile>> {
    if profiles.len() > MAX_PROFILES {
        return Err(CoreError::invalid("too many profiles"));
    }
    let mut ids = std::collections::HashSet::new();
    let mut out = Vec::with_capacity(profiles.len());
    for p in profiles {
        if !ids.insert(p.id.clone()) {
            return Err(CoreError::invalid("repeated profile id"));
        }
        out.push(clean_profile(p)?);
    }
    Ok(out)
}

/// The windows of a schedule that touch the days from yesterday to a week ahead, as local
/// (start, end) times, in order.
fn windows(s: &ProfileSchedule, today: NaiveDate) -> Vec<(NaiveDateTime, NaiveDateTime)> {
    if !s.enabled || s.days.is_empty() {
        return Vec::new();
    }
    let at = |d: NaiveDate, m: u16| d.and_time(NaiveTime::from_hms_opt(u32::from(m) / 60, u32::from(m) % 60, 0).expect("minute of the day"));
    let mut out = Vec::new();
    for offset in -1..=7 {
        let d = today + Duration::days(offset);
        if !s.days.contains(&(d.weekday().num_days_from_monday() as u8)) {
            continue;
        }
        let start = at(d, s.start);
        let end = if s.start < s.end { at(d, s.end) } else { at(d + Duration::days(1), s.end) };
        out.push((start, end));
    }
    out
}

/// The window the schedule is in at `now` (local time): its end.
fn schedule_active_until(s: &ProfileSchedule, now: NaiveDateTime) -> Option<NaiveDateTime> {
    // Windows that touch (an every-day overnight or whole-day schedule) run together.
    let mut until: Option<NaiveDateTime> = None;
    for (start, end) in windows(s, now.date()) {
        match until {
            None if start <= now && now < end => until = Some(end),
            Some(u) if start <= u && end > u => until = Some(end),
            _ => {}
        }
    }
    until
}

/// The end of the current window or else of the next one (local time).
fn schedule_next_end(s: &ProfileSchedule, now: NaiveDateTime) -> Option<NaiveDateTime> {
    schedule_active_until(s, now).or_else(|| windows(s, now.date()).into_iter().find(|(start, _)| *start > now).map(|(start, end)| {
        // That window, run together with the ones right after it.
        let mut until = end;
        for (s2, e2) in windows(s, start.date()) {
            if s2 <= until && e2 > until {
                until = e2;
            }
        }
        until
    }))
}

/// Local time as ms (a time skipped by a clock change counts as the hour after).
fn local_ms(t: NaiveDateTime) -> i64 {
    match chrono::Local.from_local_datetime(&t) {
        chrono::LocalResult::Single(d) | chrono::LocalResult::Ambiguous(d, _) => d.timestamp_millis(),
        chrono::LocalResult::None => chrono::Local
            .from_local_datetime(&(t + Duration::hours(1)))
            .earliest()
            .map(|d| d.timestamp_millis())
            .unwrap_or(i64::MAX),
    }
}

fn local_now() -> NaiveDateTime {
    chrono::Local::now().naive_local()
}

/// Which profile is on, from the stored state, at `now` (ms) and `local` (the same moment in
/// local time); `to_ms` turns a local time into ms.
fn active_at(r: &NotificationProfilesRecord, now: i64, local: NaiveDateTime, to_ms: impl Fn(NaiveDateTime) -> i64) -> Option<ActiveProfile> {
    if r.manual.until > now {
        let id = r.manual.profile_id.as_ref()?;
        return r.profiles.iter().any(|p| p.id == *id).then(|| ActiveProfile { id: id.clone(), until: r.manual.until, manual: true });
    }
    r.profiles.iter().find_map(|p| {
        let end = schedule_active_until(p.schedule.as_ref()?, local)?;
        Some(ActiveProfile { id: p.id.clone(), until: to_ms(end), manual: false })
    })
}

/// Whether a chat is allowed by a profile (its messages and calls still notify).
pub fn allows_chat(p: &NotificationProfile, chat_ref: &str) -> bool {
    p.allowed.iter().any(|r| r == chat_ref)
}

impl Inner {
    pub(super) fn notification_profiles_record(&self) -> NotificationProfilesRecord {
        self.db.borrow().kv_get_json(KV_KEY).ok().flatten().unwrap_or_default()
    }

    fn state_from(&self, r: &NotificationProfilesRecord) -> NotificationProfiles {
        let (now, local) = (now_ms(), local_now());
        let profiles = clean_profiles(r.profiles.clone()).unwrap_or_default();
        let r = NotificationProfilesRecord { profiles, ..r.clone() };
        let schedule_ends = r
            .profiles
            .iter()
            .filter_map(|p| Some((p.id.clone(), local_ms(schedule_next_end(p.schedule.as_ref()?, local)?))))
            .collect();
        NotificationProfiles { active: active_at(&r, now, local, local_ms), profiles: r.profiles, schedule_ends, max: MAX_PROFILES }
    }

    pub fn get_notification_profiles(&self) -> NotificationProfiles {
        self.state_from(&self.notification_profiles_record())
    }

    /// The profile on right now, if any.
    pub(super) fn active_notification_profile(&self) -> Option<NotificationProfile> {
        let st = self.get_notification_profiles();
        let id = st.active?.id;
        st.profiles.into_iter().find(|p| p.id == id)
    }

    fn save_profiles(&self, r: &NotificationProfilesRecord) -> Result<()> {
        self.db.borrow().kv_set_json(KV_KEY, r)?;
        *self.profile_last_active.borrow_mut() = self.get_notification_profiles().active.map(|a| a.id);
        Ok(())
    }

    /// Replaces the list (in its order) on all our devices.
    pub async fn set_notification_profiles(&self, profiles: Vec<NotificationProfile>) -> Result<NotificationProfiles> {
        let profiles = clean_profiles(profiles)?;
        let cur = self.notification_profiles_record();
        let r = NotificationProfilesRecord { profiles, updated_at: now_ms().max(cur.updated_at + 1), manual: cur.manual };
        self.save_profiles(&r)?;
        self.vault_put_settings().await;
        let state = self.get_notification_profiles();
        self.emit("notification_profiles_changed", &state);
        Ok(state)
    }

    /// Turns a profile on (`profile_id`) until `until` (ms; [`PROFILE_FOREVER`] or beyond:
    /// until turned off; [`UNTIL_SCHEDULE_END`]: until the end of its schedule), or every
    /// profile off (`profile_id` None): a profile its schedule turned on stays off until that
    /// window ends, then the schedules decide again.
    pub async fn set_notification_profile_active(&self, profile_id: Option<String>, until: i64) -> Result<NotificationProfiles> {
        let mut r = self.notification_profiles_record();
        let now = now_ms();
        let manual_until = match &profile_id {
            Some(id) => {
                let p = r.profiles.iter().find(|p| p.id == *id).ok_or_else(|| CoreError::not_found("profile not found"))?;
                if until == UNTIL_SCHEDULE_END {
                    p.schedule.as_ref().and_then(|s| schedule_next_end(s, local_now())).map(local_ms).ok_or_else(|| CoreError::invalid("the profile has no schedule"))?
                } else if until >= FOREVER_FROM {
                    PROFILE_FOREVER
                } else if until <= now {
                    return Err(CoreError::invalid("the end is in the past"));
                } else {
                    until
                }
            }
            // Off: until the profile a schedule turns on now would go off by itself.
            None => {
                let schedules_only = NotificationProfilesRecord { manual: ManualChoice::default(), ..r.clone() };
                active_at(&schedules_only, now, local_now(), local_ms).map_or(0, |a| a.until)
            }
        };
        r.manual = ManualChoice {
            profile_id: profile_id.filter(|_| manual_until > now),
            until: manual_until,
            updated_at: now.max(r.manual.updated_at + 1),
        };
        self.save_profiles(&r)?;
        self.vault_put_settings().await;
        let state = self.get_notification_profiles();
        self.emit("notification_profiles_changed", &state);
        Ok(state)
    }

    /// The state from another of our devices (vault settings record): the newest list and the
    /// newest choice win, each on its own; a list that does not pass the checks is ignored.
    pub(super) fn apply_synced_notification_profiles(&self, remote: NotificationProfilesRecord) -> Result<()> {
        let mut r = self.notification_profiles_record();
        let mut changed = false;
        if remote.updated_at > r.updated_at {
            if let Ok(profiles) = clean_profiles(remote.profiles) {
                r.profiles = profiles;
                r.updated_at = remote.updated_at;
                changed = true;
            }
        }
        if remote.manual.updated_at > r.manual.updated_at {
            r.manual = remote.manual;
            changed = true;
        }
        if !changed {
            return Ok(());
        }
        let before = self.get_notification_profiles();
        self.save_profiles(&r)?;
        let after = self.get_notification_profiles();
        if after != before {
            self.emit("notification_profiles_changed", &after);
        }
        Ok(())
    }

    /// Announces a profile turned on or off by its schedule or by the end of the user's choice.
    pub(super) async fn notification_profile_loop(self: std::rc::Rc<Self>) {
        *self.profile_last_active.borrow_mut() = self.get_notification_profiles().active.map(|a| a.id);
        loop {
            crate::platform::rt::sleep(CHECK_EVERY).await;
            let st = self.get_notification_profiles();
            let id = st.active.as_ref().map(|a| a.id.clone());
            if *self.profile_last_active.borrow() != id {
                *self.profile_last_active.borrow_mut() = id;
                self.emit("notification_profiles_changed", &st);
            }
        }
    }

    /// What a chat is called in profiles (and chat folders).
    pub(super) fn chat_ref_of(&self, row: &super::conversations::ConversationRow) -> Option<String> {
        match (&row.peer_account_id, &row.group_id) {
            (Some(p), _) => Some(format!("peer:{p}")),
            (None, Some(g)) => Some(format!("group:{g}")),
            _ => None,
        }
    }

    /// Whether the profile on right now (if any) lets a call in this chat ring.
    pub(super) fn profile_allows_call(&self, row: Option<&super::conversations::ConversationRow>) -> bool {
        let Some(p) = self.active_notification_profile() else { return true };
        p.calls_from_everyone || row.and_then(|r| self.chat_ref_of(r)).is_some_and(|r| allows_chat(&p, &r))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dt(y: i32, m: u32, d: u32, h: u32, min: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(y, m, d).unwrap().and_hms_opt(h, min, 0).unwrap()
    }

    /// Ms as if local time were UTC.
    fn utc_ms(t: NaiveDateTime) -> i64 {
        t.and_utc().timestamp_millis()
    }

    fn profile(name: &str, schedule: Option<ProfileSchedule>) -> NotificationProfile {
        NotificationProfile {
            id: crate::util::new_id(),
            name: name.into(),
            emoji: None,
            allowed: Vec::new(),
            calls_from_everyone: false,
            mentions: true,
            schedule,
        }
    }

    // 2026-12-14 is a Monday.
    #[test]
    fn day_schedule() {
        let s = ProfileSchedule { enabled: true, days: vec![0, 1, 2, 3, 4], start: 9 * 60, end: 17 * 60 };
        assert_eq!(schedule_active_until(&s, dt(2026, 12, 14, 10, 0)), Some(dt(2026, 12, 14, 17, 0)));
        assert_eq!(schedule_active_until(&s, dt(2026, 12, 14, 17, 0)), None, "over at the end");
        assert_eq!(schedule_active_until(&s, dt(2026, 12, 14, 8, 59)), None);
        assert_eq!(schedule_active_until(&s, dt(2026, 12, 19, 10, 0)), None, "Saturday");
        // Friday evening: the next window ends Monday 17:00.
        assert_eq!(schedule_next_end(&s, dt(2026, 12, 18, 18, 0)), Some(dt(2026, 12, 21, 17, 0)));
        assert_eq!(schedule_active_until(&ProfileSchedule { enabled: false, ..s }, dt(2026, 12, 14, 10, 0)), None, "off");
    }

    #[test]
    fn overnight_schedule() {
        // Sleep: 22:00-07:00, Sunday to Thursday nights.
        let s = ProfileSchedule { enabled: true, days: vec![0, 1, 2, 3, 6], start: 22 * 60, end: 7 * 60 };
        assert_eq!(schedule_active_until(&s, dt(2026, 12, 14, 23, 0)), Some(dt(2026, 12, 15, 7, 0)), "Monday night");
        assert_eq!(schedule_active_until(&s, dt(2026, 12, 15, 6, 0)), Some(dt(2026, 12, 15, 7, 0)), "Tuesday morning");
        assert_eq!(schedule_active_until(&s, dt(2026, 12, 19, 6, 0)), None, "Saturday morning: Friday night is off");
        assert_eq!(schedule_active_until(&s, dt(2026, 12, 14, 3, 0)), Some(dt(2026, 12, 14, 7, 0)), "Sunday night into Monday");
        assert_eq!(schedule_active_until(&s, dt(2026, 12, 14, 12, 0)), None);
    }

    #[test]
    fn whole_days_run_together() {
        let s = ProfileSchedule { enabled: true, days: vec![5, 6], start: 0, end: 0 };
        // Saturday morning: the weekend ends Monday 00:00.
        assert_eq!(schedule_active_until(&s, dt(2026, 12, 19, 9, 0)), Some(dt(2026, 12, 21, 0, 0)));
        assert_eq!(schedule_active_until(&s, dt(2026, 12, 18, 9, 0)), None);
        assert_eq!(schedule_next_end(&s, dt(2026, 12, 18, 9, 0)), Some(dt(2026, 12, 21, 0, 0)));
    }

    #[test]
    fn manual_choice_wins() {
        let work = profile("Work", Some(ProfileSchedule { enabled: true, days: vec![0], start: 9 * 60, end: 17 * 60 }));
        let sleep = profile("Sleep", None);
        let local = dt(2026, 12, 14, 10, 0);
        let now = utc_ms(local);
        let mut r = NotificationProfilesRecord { profiles: vec![work.clone(), sleep.clone()], updated_at: 1, manual: ManualChoice::default() };
        let a = active_at(&r, now, local, utc_ms).unwrap();
        assert_eq!((a.id.as_str(), a.until, a.manual), (work.id.as_str(), utc_ms(dt(2026, 12, 14, 17, 0)), false));
        r.manual = ManualChoice { profile_id: Some(sleep.id.clone()), until: PROFILE_FOREVER, updated_at: 2 };
        assert_eq!(active_at(&r, now, local, utc_ms).unwrap().id, sleep.id);
        r.manual = ManualChoice { profile_id: None, until: now + 1000, updated_at: 3 };
        assert_eq!(active_at(&r, now, local, utc_ms), None, "turned off over the schedule");
        r.manual.until = now - 1;
        assert_eq!(active_at(&r, now, local, utc_ms).unwrap().id, work.id, "the choice ran out");
        r.manual = ManualChoice { profile_id: Some("gone".into()), until: PROFILE_FOREVER, updated_at: 4 };
        assert_eq!(active_at(&r, now, local, utc_ms), None, "a deleted profile is off");
    }

    #[test]
    fn profiles_are_checked() {
        let mut p = profile("  Work ", Some(ProfileSchedule { enabled: true, days: vec![3, 1, 1], start: 0, end: 60 }));
        p.allowed = vec!["peer:abc".into(), "peer:abc".into()];
        let p = clean_profile(p).unwrap();
        assert_eq!(p.name, "Work");
        assert_eq!(p.allowed.len(), 1);
        assert_eq!(p.schedule.unwrap().days, vec![1, 3]);
        assert!(clean_profile(profile("", None)).is_err());
        let mut bad = profile("x", Some(ProfileSchedule { enabled: true, days: vec![7], start: 0, end: 0 }));
        assert!(clean_profile(bad.clone()).is_err());
        bad.schedule = None;
        bad.allowed = vec!["chat:x".into()];
        assert!(clean_profile(bad).is_err());
        let same = profile("a", None);
        assert!(clean_profiles(vec![same.clone(), same]).is_err());
    }

    #[test]
    fn old_records_read() {
        let r: NotificationProfilesRecord = serde_json::from_str(r#"{"profiles":[{"id":"00000000-0000-4000-8000-000000000001","name":"A"}]}"#).unwrap();
        assert!(r.profiles[0].mentions && !r.profiles[0].calls_from_everyone && r.manual.until == 0);
    }
}
