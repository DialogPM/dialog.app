// Subscribes to core events and keeps the store in sync; also drives the local notifications for
// new incoming messages (port of app/src/store/events.ts).

import '../features/conversation/view_once_bubble.dart' show viewOnceLabel;
import 'dart:async';

import 'package:flutter/services.dart';

import '../app/globals.dart';
import '../core/models.dart';
import '../l10n/i18n.dart';
import '../services/call_sounds.dart' show playMessageTone;
import '../services/notifications.dart';
import '../util/format.dart';
import 'actions.dart';
import 'auto_answer.dart';
import 'call_settings.dart';
import 'chat_folders.dart';
import 'chat_lock.dart';
import 'default_timer.dart';
import 'media_retention.dart';
import 'media_settings.dart';
import 'transfers.dart';
import 'calls.dart';
import 'conferences.dart';
import '../features/prompts/prompt_card.dart' show promptPreview;
import '../features/polls/poll_card.dart' show pollPreview;
import 'dnd.dart';
import 'notification_profiles.dart';
import 'group_calls.dart';
import 'notices.dart';
import 'call_log.dart';
import 'call_identity.dart' show showCallerOn;
import 'live_location.dart' show startLiveLocations;
import 'nearby.dart' show startNearby, stopNearby;
import 'network.dart' show startNetworkWatch, stopNetworkWatch;
import '../services/backup_folder.dart' show startBackupCopier;
import '../services/backup_purge.dart' show startBackupPurger;

final _typingTimers = <String, Timer>{};
final _subs = <StreamSubscription<dynamic>>[];

/// True while the app is in the foreground.
bool appInForeground = true;

void startEventBridge() {
  startLiveLocations();
  // Messages to phones nearby over Bluetooth, before the core starts: it must not miss an event.
  startNearby();
  // The phone lost its networks, or has one again: the core is told.
  startNetworkWatch();
  // Android: new backups go into the folder the user picked (services/backup_folder.dart).
  startBackupCopier();
  // Android: the emergency password deletes them there too (services/backup_purge.dart).
  startBackupPurger();
  _subs.addAll([
    backend.onConversationUpdated.listen(applyConversation),
    backend.onConversationRemoved.listen(store.removeConversation),
    backend.onMessage.listen((ev) {
      store.upsertMessage(ev.message);
      if (!ev.isNewIncoming) return;
      final s = appData;
      final p = prefs;
      final conv = s.conversations[ev.conversationId];
      // Do not disturb silences everything (the message still arrives and counts as unread);
      // muted chats keep their exceptions (@mentions, replies to us); a notification profile
      // lets only its chats through (state/notification_profiles.dart).
      final muted = !messageNotifies(conv,
          mentionsMe: ev.message.mentionsMe,
          repliesToMe: ev.message.repliesToMe,
          everyoneAlert: ev.message.everyoneAlert,
          dnd: dndActive(),
          profile: activeProfile());
      // With sessions on, a message of another session than the one on screen is not seen:
      // it stays unread in its session and is announced like any other.
      final active = s.activeId == ev.conversationId && !isChatHidden(conv) && messageOnScreen(ev.message);
      if (active && appInForeground) {
        unawaited(backend.markRead(ev.conversationId).catchError((_) {}));
        if (!muted && p.soundInChat && !ev.message.silent) {
          unawaited(HapticFeedback.lightImpact());
          if (callState.value == null) unawaited(playMessageTone(inChat: true));
        }
        return;
      }
      if (muted) return;
      // In the foreground the app plays the tone itself (iOS does not sound notifications of
      // the app in use; Android would, so the notification is posted silently there).
      // Sent without sound: shown and counted, never heard or felt.
      if (appInForeground && p.sound && !ev.message.silent && callState.value == null) unawaited(playMessageTone(inChat: false));
      if (!p.notifications) return;
      final m = ev.message;
      final lang = currentLanguage;
      // "Notification preview" off: never put message content in the notification.
      // A locked chat is announced the same way.
      final preview = p.notifPreview && !(conv?.locked ?? false);
      final body = !preview
          ? tr('notifications.hidden')
          : m.deleted
              ? tr('message.deleted')
              : m.kind == 'system' && m.system != null
                  ? systemText(m.system!, lang)
                  : m.prompt != null
                      ? promptPreview(m.prompt!.text)
                      : m.poll != null
                          ? pollPreview(m.poll!.question)
                          // View-once: never its content, only what it is.
                          : m.isViewOnce
                              ? viewOnceLabel(m.kind, lang)
                              : previewText(m.kind, m.text, lang, note: m.isVideoNote);
      final title = !preview
          ? kBrandName
          : conv?.isGroup == true
              ? '${m.senderName} @ ${conv!.title}'
              : (conv?.title ?? m.senderName);
      unawaited(Notifications.instance.showMessage(
        conversationId: ev.conversationId,
        title: title,
        body: body,
        sound: p.sound && !appInForeground,
        quiet: m.silent,
      ));
    }),
    backend.onMessageDeleted.listen((p) {
      store.removeMessage(p.conversationId, p.messageId);
      // A call deleted in its chat or expired with the chat's timer leaves the call log.
      if (isCallEntryId(p.messageId)) applyCallEntriesDeleted([p.messageId]);
    }),
    backend.onCallLog.listen(applyCallLogChanged),
    backend.onMissedCall.listen(_onMissedCall),
    backend.onTyping.listen(handleTyping),
    backend.onPresence.listen(store.setPresence),
    backend.onConnection.listen((c) {
      connectionEvents++;
      store.set((d) => d.copyWith(connection: c));
      // Transfers left open by a restart go on as soon as the account is connected.
      if (c == 'online') unawaited(restoreTransfers());
    }),
    backend.onContactUpdated.listen(store.upsertContact),
    backend.onProfileUpdated.listen((p) => store.set((d) => d.copyWith(profile: p))),
    // Our phone number in the account details: confirmed, or gone to another account.
    backend.onPhoneConfirmed.listen((_) => unawaited(refreshDetails())),
    backend.onPhoneMoved.listen((moved) {
      if (moved) unawaited(refreshDetails());
    }),
    backend.onDndChanged.listen(applyDnd),
    backend.onCallSettingsChanged.listen(applyCallSettings),
    backend.onAutoAnswerChanged.listen(applyAutoAnswer),
    backend.onMediaRetentionChanged.listen(applyMediaRetention),
    backend.onMediaSettingsChanged.listen(applyMediaSettings),
    backend.onMediaCheck.listen(applyMediaCheck),
    backend.onDefaultDisappearingChanged.listen(applyDefaultTimer),
    backend.onChatFoldersChanged.listen(applyChatFolders),
    backend.onNotificationProfilesChanged.listen(applyProfiles),
    backend.onDevicesChanged.listen((_) => store.set((d) => d.copyWith(devicesVersion: d.devicesVersion + 1))),
    backend.onPinsChanged.listen((_) => store.set((d) => d.copyWith(pinsVersion: d.pinsVersion + 1))),
    backend.onGroupUpdated.listen(store.upsertGroup),
    // A session was renamed (also by the agent or the automatic title), pinned, added or
    // opened elsewhere: the header shows the current session's title, so it is fetched again.
    // The sessions sheet listens for the same event itself.
    backend.onSessionsChanged.listen((id) {
      if (appData.conversations[id]?.sessionsEnabled != true) return;
      unawaited(backend.getConversation(id).then(applyConversation).catchError((_) {}));
    }),
    backend.onHistorySync.listen((p) {
      store.set((d) => d.copyWith(historySync: p));
      if (p.done) {
        unawaited(reloadConversations());
        Timer(const Duration(milliseconds: 2500), () => store.set((d) => d.copyWith(historySync: null)));
      }
    }),
    backend.onConversationsReset.listen((_) {
      store.set((d) => d.copyWith(messages: const {}, convMessages: const {}, activeId: null));
      unawaited(reloadConversations());
    }),
    backend.onCallSignal.listen((ev) => unawaited(handleCallSignal(ev))),
    backend.onFileTransferSignal.listen((ev) => unawaited(handleTransferSignal(ev))),
    backend.onGroupCall.listen((ev) => unawaited(handleGroupCall(ev))),
    backend.onGroupCallSignal.listen((ev) => unawaited(handleGroupCallSignal(ev))),
    backend.onGroupCallKey.listen((ev) => unawaited(handleGroupCallKey(ev))),
    backend.onConferenceReminder.listen(handleConferenceReminder),
    backend.onNotice.listen(_onNotice),
    backend.onNoticesChanged.listen(applyNoticesUnread),
    backend.onNoticeMediaProgress.listen((p) => applyNoticeProgress(p.id, p.part)),
    backend.onLoggedOut.listen((p) {
      unawaited(hangUp());
      unawaited(Notifications.instance.cancelAll());
      signedOut(p.reason);
    }),
  ]);
}

/// Typing (and an AI agent's working status) of someone in a conversation. It lapses after 8 s
/// without news: a working agent repeats it about every 5 s.
void handleTyping(TypingEvent p) {
  final key = '${p.conversationId}/${p.accountId}';
  _typingTimers.remove(key)?.cancel();
  store.setTyping(p.conversationId, p.accountId, p.senderName, p.typing, status: p.status);
  if (p.typing) {
    // Safety net in case the "stopped typing" event never arrives.
    _typingTimers[key] = Timer(const Duration(seconds: 8), () => store.setTyping(p.conversationId, p.accountId, '', false));
  }
}

/// A call nobody answered on any of our devices: "Missed call from Ana", silenced like a message by
/// do not disturb and a muted chat, without the name when "Show who is calling" is off. Nothing
/// while the Calls tab is on screen (it lists the call). Tapping it opens the chat.
void _onMissedCall(MissedCallEvent ev) {
  // The call was silenced by the core (do not disturb, a profile, a muted chat): no generic
  // incoming-call notification must follow for it.
  cancelExpectedCall(ev.callId);
  if (callsTabOpen && appInForeground) return;
  final s = appData;
  final p = prefs;
  final conv = s.conversations[ev.conversationId];
  final n = missedCallNotification(
    ev,
    name: conv?.title ?? s.contacts[ev.accountId]?.displayName,
    // A muted chat whose calls do not ring, or a notification profile that does not allow it.
    muted: !callNotifies(conv, dnd: false, profile: activeProfile()),
    dnd: dndActive(),
    notify: p.notifications,
    preview: showCallerOn(p) && !(conv?.locked ?? false),
    brand: kBrandName,
    t: (key, {args}) => tr(key, args: args),
  );
  if (n == null) return;
  unawaited(Notifications.instance.showMessage(conversationId: ev.conversationId, title: n.$1, body: n.$2, sound: p.sound && !appInForeground));
}

/// A notice from the server operator: listed at once; read at once when its page is on screen,
/// otherwise announced like a message (same do-not-disturb and notification preferences), with a
/// title that names the server so it cannot pass for a chat. Tapping it opens the notices page.
void _onNotice(Notice n) {
  applyNotice(n);
  if (noticesPageOpen && appInForeground) {
    unawaited(markNoticesRead());
    return;
  }
  if (n.read || dndActive()) return;
  final p = prefs;
  if (appInForeground && p.sound && callState.value == null) unawaited(playMessageTone(inChat: false));
  if (!p.notifications) return;
  final title = translate(currentLanguage, 'mobile.notices.notificationTitle', args: {'server': noticeServerName()});
  // "Notification preview" off: no content on the lock screen, like messages.
  final body = !p.notifPreview
      ? tr('mobile.notices.notificationHidden')
      : (n.title.trim().isNotEmpty ? n.title.trim() : n.body.trim());
  unawaited(Notifications.instance.showNotice(title: title, body: body, sound: p.sound && !appInForeground));
}

void stopEventBridge() {
  stopNearby();
  stopNetworkWatch();
  for (final s in _subs) {
    unawaited(s.cancel());
  }
  _subs.clear();
}
