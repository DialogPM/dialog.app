// Scheduled conferences: reminders from the core ("starts in 10 minutes", "starting now").
//
// The core emits `conference_reminder` only while it runs. Reminders by the system itself while
// the app is closed are NOT scheduled: flutter_local_notifications needs the `timezone` package
// for that (not a dependency of the app), plus exact-alarm / boot receivers in the Android
// manifest, and a scheduled notification would leave the conference's time (and, with previews
// on, its title) in the system's own storage.

import 'dart:async';

import '../app/globals.dart';
import '../app/nav.dart';
import '../core/models.dart';
import '../l10n/i18n.dart';
import '../services/call_sounds.dart' show playMessageTone;
import '../services/notifications.dart';
import '../util/conference.dart';
import '../widgets/toast.dart';
import 'calls.dart' show callState;
import 'dnd.dart';
import 'events.dart' show appInForeground;
import 'group_calls.dart' show groupCallState;

/// A reminder from the core. In the foreground: a toast with "Open" (not while already in that
/// conference's chat or call). In the background: a local notification that follows the
/// notification settings, like messages (do not disturb silences it; with the preview off the
/// conference's title never reaches the lock screen).
void handleConferenceReminder(ConferenceReminder r) {
  if (r.conversationId.isEmpty) return;
  // Already in its call: nothing to be reminded of.
  if (groupCallState.value?.conversationId == r.conversationId) return;
  final p = prefs;
  final lang = currentLanguage;
  // A locked chat: that something starts, not what.
  final locked = appData.conversations[r.conversationId]?.locked ?? false;
  if (appInForeground) {
    // The app lock is up: no title on a screen someone else may be looking at.
    final text = reminderText(r, lang, preview: !appData.locked && !locked);
    if (p.sound && !dndActive() && callState.value == null && groupCallState.value == null) {
      unawaited(playMessageTone(inChat: false));
    }
    final here = appData.activeId == r.conversationId;
    showToast(
      text,
      title: tr('mobile.conf.reminderTitle'),
      action: here ? null : tr('profiles.open'),
      onAction: here ? null : () => openChatFromNotification(r.conversationId),
      duration: const Duration(seconds: 10),
    );
    return;
  }
  if (dndActive() || !p.notifications) return;
  unawaited(Notifications.instance.showConferenceReminder(
    conversationId: r.conversationId,
    title: p.notifPreview && !locked ? tr('mobile.conf.reminderTitle') : kBrandName,
    body: reminderText(r, lang, preview: p.notifPreview && !locked),
    sound: p.sound,
  ));
}
