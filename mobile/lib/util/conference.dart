// Scheduled conferences: the pure logic behind the screens (state over time, texts, who records).
// Nothing here touches the core or the widgets, so it is all unit tested (test/conference_test.dart).

import '../core/backend.dart' show GroupCallParticipant;
import '../core/models.dart';
import '../l10n/i18n.dart';
import 'format.dart';

/// Durations offered when creating a conference (minutes).
const kConferenceDurations = [30, 45, 60, 90, 120, 180];

/// Recording rules, in the order shown.
const kRecordingRules = ['none', 'creator', 'all'];

/// The state of a conference at [nowMs]. The core gives the state as of its answer; time moves
/// on while the screen stays open, so "upcoming" becomes "open" at `opens_at` and "ended" at
/// `ends_at`. "cancelled" and "ended" from the core are final.
String conferenceStateAt(Conference c, int nowMs) {
  if (c.cancelled || c.state == 'cancelled') return 'cancelled';
  if (c.state == 'ended') return 'ended';
  if (c.endsAt > 0 && nowMs >= c.endsAt) return 'ended';
  if (c.state == 'open') return 'open';
  if (c.opensAt > 0 && nowMs >= c.opensAt) return 'open';
  return 'upcoming';
}

/// The call can be started from here now: the creator at any time before the end, everyone
/// else once the conference is open (the core refuses earlier with `conference_not_open`).
bool conferenceCanStart(Conference c, int nowMs) {
  final state = conferenceStateAt(c, nowMs);
  if (state == 'open') return true;
  return state == 'upcoming' && c.mine;
}

/// "2 h 30 min", "45 min", "1 h".
String conferenceDurationLabel(int minutes, String lang) {
  final h = minutes ~/ 60, m = minutes % 60;
  final hours = translate(lang, 'mobile.conf.hours', args: {'n': h});
  final mins = translate(lang, 'mobile.conf.minutes', args: {'n': m});
  if (h == 0) return mins;
  return m == 0 ? hours : '$hours $mins';
}

/// "Starts in 3 d 4 h", "Starts in 2 h 5 min", "Starts in 12 min", "Starting now".
String conferenceStartsIn(int startsAt, int nowMs, String lang) {
  final left = startsAt - nowMs;
  if (left < 60000) return translate(lang, 'mobile.conf.startingNow');
  final totalMin = left ~/ 60000;
  final d = totalMin ~/ 1440, h = (totalMin % 1440) ~/ 60, m = totalMin % 60;
  if (d > 0) return translate(lang, 'mobile.conf.startsInDays', args: {'d': d, 'h': h});
  if (h > 0) return translate(lang, 'mobile.conf.startsInHours', args: {'h': h, 'm': m});
  return translate(lang, 'mobile.conf.startsInMinutes', args: {'m': m});
}

/// One line for the state: the countdown while upcoming, otherwise "Open now" / "Ended" / "Cancelled".
String conferenceStateLabel(Conference c, int nowMs, String lang) => switch (conferenceStateAt(c, nowMs)) {
      'cancelled' => translate(lang, 'mobile.conf.stateCancelled'),
      'ended' => translate(lang, 'mobile.conf.stateEnded'),
      'open' => translate(lang, 'mobile.conf.stateOpen'),
      _ => conferenceStartsIn(c.startsAt, nowMs, lang),
    };

/// "Recording: nobody / only the organiser / everyone". Unknown rules read as "nobody".
String recordingRuleLabel(String? rule, String lang) => translate(
    lang,
    switch (rule) {
      'creator' => 'mobile.conf.ruleCreator',
      'all' => 'mobile.conf.ruleAll',
      _ => 'mobile.conf.ruleNone',
    });

/// "+02:00", "-03:30", "+00:00".
String formatUtcOffset(Duration offset) {
  final minutes = offset.inMinutes.abs();
  final hh = (minutes ~/ 60).toString().padLeft(2, '0');
  final mm = (minutes % 60).toString().padLeft(2, '0');
  return '${offset.isNegative ? '-' : '+'}$hh:$mm';
}

/// The device's time zone at [local]: "EET (UTC+02:00)"; only "UTC+02:00" when it has no name.
String timeZoneLabel(DateTime local) {
  final offset = 'UTC${formatUtcOffset(local.timeZoneOffset)}';
  final name = local.timeZoneName.trim();
  // Some systems name the zone by its offset already ("+02", "GMT+2").
  if (name.isEmpty || RegExp(r'^(GMT|UTC)?[+-]\d').hasMatch(name)) return offset;
  return '$name ($offset)';
}

/// A local date and a time of day (as picked) to UTC milliseconds.
int localToUtcMs(int year, int month, int day, int hour, int minute) =>
    DateTime(year, month, day, hour, minute).millisecondsSinceEpoch;

/// The default start offered for a new conference: the next full hour at least 30 minutes away.
DateTime defaultConferenceStart(DateTime now) {
  final base = DateTime(now.year, now.month, now.day, now.hour).add(const Duration(hours: 1));
  return base.difference(now).inMinutes < 30 ? base.add(const Duration(hours: 1)) : base;
}

/// Local date and time of the start, in the device's zone.
String conferenceWhen(int startsAt, String lang) => formatDateTime(startsAt, lang);

/// Upcoming and open conferences first (soonest first), then the ended and cancelled ones
/// (most recent first).
List<Conference> sortConferences(List<Conference> list, int nowMs) {
  bool over(Conference c) {
    final s = conferenceStateAt(c, nowMs);
    return s == 'ended' || s == 'cancelled';
  }

  final live = list.where((c) => !over(c)).toList()..sort((a, b) => a.startsAt.compareTo(b.startsAt));
  final done = list.where(over).toList()..sort((a, b) => b.startsAt.compareTo(a.startsAt));
  return [...live, ...done];
}

// --- who records --------------------------------------------------------------------------

/// Keys ("account:device") of the devices that record.
Set<String> recordingKeys(List<GroupCallParticipant> participants) => {
      for (final p in participants)
        if (p.recording) p.key,
    };

/// The accounts that record, each once (someone may be in the call with two devices), in the
/// order of the participant list.
List<String> recordingAccounts(List<GroupCallParticipant> participants) {
  final out = <String>[];
  for (final p in participants) {
    if (p.recording && !out.contains(p.accountId)) out.add(p.accountId);
  }
  return out;
}

/// The banner text of the call screen: "Ana is recording this call", "3 people are recording
/// this call"; null when nobody records. A recorder without a known name counts as "Someone".
String? recordingLabel(List<String> names, String lang) {
  if (names.isEmpty) return null;
  if (names.length > 1) return translate(lang, 'mobile.conf.recordingMany', args: {'count': names.length});
  final name = names.first.trim();
  return translate(lang, 'mobile.conf.recordingOne', args: {'name': name.isEmpty ? translate(lang, 'common.someone') : isolate(name)});
}

/// The accounts that record now and did not before (for the one-time "started recording" note).
List<String> newRecorders(List<String> before, List<String> now) => [
      for (final a in now)
        if (!before.contains(a)) a,
    ];

// --- reminders ------------------------------------------------------------------------------

/// Text of a reminder. With [preview] off (notification preview setting) the title of the
/// conference is left out, as it may be shown on the lock screen.
String reminderText(ConferenceReminder r, String lang, {required bool preview}) {
  final start = r.kind == 'start';
  final title = r.title.trim();
  if (!preview || title.isEmpty) {
    return translate(lang, start ? 'mobile.conf.remindStartHidden' : 'mobile.conf.remindSoonHidden');
  }
  return translate(lang, start ? 'mobile.conf.remindStart' : 'mobile.conf.remindSoon', args: {'title': isolate(title)});
}
