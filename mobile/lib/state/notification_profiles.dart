// Notification profiles (port of the desktop's lib/notificationProfiles.ts): while one is on,
// only the chats it allows notify (and @mentions, if it says so); calls ring only from those
// chats, or from everyone. The list and which profile is on live in the core
// (engine/notification_profiles.rs), which evaluates the schedules, decides which calls ring and
// syncs everything to our other devices; notificationProfiles mirrors it. The rules for messages
// below are also those of a muted chat's exceptions (engine/chat_alerts.rs).

import 'dart:async';
import 'dart:math';

import 'package:flutter/foundation.dart';

import '../app/globals.dart';
import '../core/models.dart';
import '../l10n/i18n.dart';
import '../util/format.dart';
import 'chat_folders.dart' show chatRef;

/// `until` of "until I turn it off" (the largest integer JavaScript numbers carry exactly; the
/// core takes anything this far as "until turned off").
const kProfileForever = 9007199254740991;

/// `until` of "until the end of its schedule".
const kUntilScheduleEnd = -1;
const _foreverFrom = 1000000000000000;
const kMaxProfileName = 32;

final notificationProfiles = ValueNotifier<NotificationProfiles>(const NotificationProfiles());

Timer? _expiry;

void applyProfiles(NotificationProfiles p) {
  notificationProfiles.value = p;
  // Ask again when the profile on should end (the core also announces it within a few seconds).
  _expiry?.cancel();
  final until = p.active?.until ?? 0;
  if (until > 0 && until < _foreverFrom) {
    final ms = max(until - DateTime.now().millisecondsSinceEpoch, 0) + 1000;
    _expiry = Timer(Duration(milliseconds: min(ms, 0x7fffffff)), () => unawaited(loadProfiles()));
  }
}

Future<void> loadProfiles() async {
  try {
    applyProfiles(await backend.getNotificationProfiles());
  } catch (_) {
    // Older core: no profiles.
    applyProfiles(const NotificationProfiles());
  }
}

/// Saves the whole list (the core refuses a bad one; callers go through attempt()).
Future<void> saveProfiles(List<NotificationProfile> profiles) async => applyProfiles(await backend.setNotificationProfiles(profiles));

/// Turns a profile on until [until] (kProfileForever, an hour from now, kUntilScheduleEnd), or all off.
Future<void> setProfileActive(String? profileId, int until) async => applyProfiles(await backend.setNotificationProfileActive(profileId, until));

/// The profile on right now, if any.
NotificationProfile? activeProfile([NotificationProfiles? s]) {
  final st = s ?? notificationProfiles.value;
  final id = st.active?.id;
  if (id == null) return null;
  for (final p in st.profiles) {
    if (p.id == id) return p;
  }
  return null;
}

bool isProfileForever(int until) => until >= _foreverFrom;

/// Whether a profile lets a chat through (its messages and calls notify).
bool profileAllows(NotificationProfile p, Conversation? conv) {
  final ref = conv == null ? null : chatRef(conv);
  return ref != null && p.allowed.contains(ref);
}

/// Whether a new incoming message notifies (sound and notification): not during do not disturb;
/// in a muted chat only for its exceptions (@mentions, on unless turned off; replies to our
/// messages, off unless turned on; mentions of everyone, on unless turned off); while a profile
/// is on only from the chats it allows, or when it lets @mentions through. A mention of everyone
/// ([everyoneAlert]) counts as a mention of us, unless this chat turned it off.
bool messageNotifies(Conversation? conv, {required bool mentionsMe, required bool repliesToMe, bool everyoneAlert = false, required bool dnd, NotificationProfile? profile, int? now}) {
  if (dnd) return false;
  final everyone = everyoneAlert && (conv?.notifyEveryone ?? true);
  if (conv != null && conv.isMuted(now)) {
    final exception = everyone || (conv.notifyMentions && mentionsMe) || (conv.notifyReplies && repliesToMe);
    if (!exception) return false;
  }
  if (profile != null) return profileAllows(profile, conv) || (profile.mentions && (mentionsMe || everyone));
  return true;
}

/// Whether calls in a muted chat ring (unless chosen: direct calls ring, group calls do not).
bool ringsWhileMuted(Conversation c) => c.ringCalls ?? !c.isGroup;

/// Whether a call in this chat rings (and its missed call notifies), as the core decides.
bool callNotifies(Conversation? conv, {required bool dnd, NotificationProfile? profile, int? now}) {
  if (dnd) return false;
  if (conv != null && conv.isMuted(now) && !ringsWhileMuted(conv)) return false;
  if (profile != null) return profile.callsFromEveryone || profileAllows(profile, conv);
  return true;
}

/// A minute of the day as the language writes times.
String minutesText(int m) => formatTime(DateTime(2024, 1, 1, m ~/ 60, m % 60).millisecondsSinceEpoch, currentLanguage);

/// Short weekday name (0 = Monday).
String weekdayShort(int d) => formatWeekdayShort(DateTime(2024, 1, 1 + d), currentLanguage);

/// "Mon, Tue · 09:00–17:00" style summary of a schedule.
String scheduleText(ProfileSchedule s) {
  final days = [...s.days]..sort();
  final dayText = days.length == 7 ? tr('profiles.everyDay') : days.map(weekdayShort).join(', ');
  final time = s.start == s.end ? tr('profiles.allDay') : '${minutesText(s.start)}–${minutesText(s.end)}';
  return '$dayText · $time';
}

/// "Until 17:00", "Until Tue 08:00", "Until you turn it off".
String profileUntilText(int until) {
  if (isProfileForever(until)) return tr('profiles.untilOff');
  final d = DateTime.fromMillisecondsSinceEpoch(until);
  final now = DateTime.now();
  final sameDay = d.year == now.year && d.month == now.month && d.day == now.day;
  final time = formatTime(until, currentLanguage);
  return tr('profiles.untilTime', args: {'time': sameDay ? time : '${formatWeekdayShort(d, currentLanguage)} $time'});
}

String profileLabel(NotificationProfile p) => p.emoji != null && p.emoji!.isNotEmpty ? '${p.emoji} ${p.name}' : p.name;
