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
import 'call_settings.dart';
import 'default_timer.dart';
import 'media_retention.dart';
import 'transfers.dart';
import 'calls.dart';
import 'conferences.dart';
import '../features/prompts/prompt_card.dart' show promptPreview;
import '../features/polls/poll_card.dart' show pollPreview;
import 'dnd.dart';
import 'group_calls.dart';
import 'notices.dart';
import 'live_location.dart' show startLiveLocations;

final _typingTimers = <String, Timer>{};
final _subs = <StreamSubscription<dynamic>>[];

/// True while the app is in the foreground.
bool appInForeground = true;

void startEventBridge() {
  startLiveLocations();
  _subs.addAll([
    backend.onConversationUpdated.listen(applyConversation),
    backend.onConversationRemoved.listen(store.removeConversation),
    backend.onMessage.listen((ev) {
      store.upsertMessage(ev.message);
      if (!ev.isNewIncoming) return;
      final s = appData;
      final p = prefs;
      final conv = s.conversations[ev.conversationId];
      // Muted chats still notify when we are @mentioned (like WhatsApp). Do not disturb silences
      // everything (the message still arrives and counts as unread).
      final muted = dndActive() || (conv != null && conv.isMuted() && !ev.message.mentionsMe);
      // With sessions on, a message of another session than the one on screen is not seen:
      // it stays unread in its session and is announced like any other.
      final active = s.activeId == ev.conversationId && messageOnScreen(ev.message);
      if (active && appInForeground) {
        unawaited(backend.markRead(ev.conversationId).catchError((_) {}));
        if (!muted && p.soundInChat) {
          unawaited(HapticFeedback.lightImpact());
          if (callState.value == null) unawaited(playMessageTone(inChat: true));
        }
        return;
      }
      if (muted) return;
      // In the foreground the app plays the tone itself (iOS does not sound notifications of
      // the app in use; Android would, so the notification is posted silently there).
      if (appInForeground && p.sound && callState.value == null) unawaited(playMessageTone(inChat: false));
      if (!p.notifications) return;
      final m = ev.message;
      final lang = currentLanguage;
      // "Notification preview" off: never put message content in the notification.
      final body = !p.notifPreview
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
                              : previewText(m.kind, m.text, lang);
      final title = !p.notifPreview
          ? kBrandName
          : conv?.isGroup == true
              ? '${m.senderName} @ ${conv!.title}'
              : (conv?.title ?? m.senderName);
      unawaited(Notifications.instance.showMessage(
        conversationId: ev.conversationId,
        title: title,
        body: body,
        sound: p.sound && !appInForeground,
      ));
    }),
    backend.onMessageDeleted.listen((p) => store.removeMessage(p.conversationId, p.messageId)),
    backend.onTyping.listen(handleTyping),
    backend.onPresence.listen(store.setPresence),
    backend.onConnection.listen((c) {
      store.set((d) => d.copyWith(connection: c));
      // Transfers left open by a restart go on as soon as the account is connected.
      if (c == 'online') unawaited(restoreTransfers());
    }),
    backend.onContactUpdated.listen(store.upsertContact),
    backend.onProfileUpdated.listen((p) => store.set((d) => d.copyWith(profile: p))),
    backend.onDndChanged.listen(applyDnd),
    backend.onCallSettingsChanged.listen(applyCallSettings),
    backend.onMediaRetentionChanged.listen(applyMediaRetention),
    backend.onMediaCheck.listen(applyMediaCheck),
    backend.onDefaultDisappearingChanged.listen(applyDefaultTimer),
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
    backend.onConferenceReminder.listen(handleConferenceReminder),
    backend.onNotice.listen(_onNotice),
    backend.onNoticesChanged.listen(applyNoticesUnread),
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
  for (final s in _subs) {
    unawaited(s.cancel());
  }
  _subs.clear();
}
