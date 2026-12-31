// Navigation between the full-screen panes of the mobile layout (one pane at a time, like the
// design's device === 'mobile' variant). The Android back button pops the stack.

import 'dart:async';

import 'package:flutter/material.dart';

import '../features/chats/new_chat_page.dart';
import '../features/chats/new_group_page.dart';
import '../features/chats/qr_sheet.dart';
import '../features/conferences/conference_pages.dart';
import '../features/conversation/conversation_page.dart';
import '../features/chats/chat_actions.dart' show endPeek;
import '../features/info/info_page.dart';
import '../features/lock/chat_lock.dart';
import '../features/notices/notices_page.dart';
import '../features/settings/settings_pages.dart';
import '../services/notifications.dart' show kNoticesPayload;
import '../core/models.dart';
import '../services/boot_clock.dart';
import '../services/media.dart' show isPicking;
import '../state/actions.dart';
import '../state/chat_lock.dart';
import 'globals.dart';

NavigatorState? get _nav => navigatorKey.currentState;

Route<T> pageRoute<T>(Widget page, {String? name}) =>
    MaterialPageRoute<T>(builder: (_) => page, settings: RouteSettings(name: name));

/// Name of the app-lock route (app.dart); nothing may be pushed over it or pop it.
const lockRouteName = 'lock';

/// A conversation asked for while the app was locked (a tapped notification): opened by
/// [openPendingChat] once the user unlocked.
String? _pendingChat;

/// Opens a conversation on top of the chat list (replacing any open conversation). While the
/// app is locked the request is kept for after the unlock: `popUntil` would otherwise remove
/// the lock route (it pops without asking `PopScope`), showing the chat without the password.
void openChat(String conversationId, {String? highlightId}) {
  if (appData.locked) {
    _pendingChat = conversationId;
    return;
  }
  prepareConversation(conversationId);
  if (highlightId != null) store.set((d) => d.copyWith(highlightId: highlightId));
  final nav = _nav;
  if (nav == null) return;
  var lockOnTop = false;
  nav.popUntil((r) {
    if (r.settings.name == lockRouteName) lockOnTop = true;
    return lockOnTop || r.isFirst;
  });
  if (lockOnTop) {
    _pendingChat = conversationId;
    return;
  }
  nav.push(pageRoute<void>(
    ChatLockScope(
      conversationId: conversationId,
      onEnter: () => prepareConversation(conversationId),
      onAbandon: () => endPeek(conversationId),
      child: ConversationPage(conversationId: conversationId),
    ),
    name: 'chat',
  ));
}

/// Choosing a file or taking a photo puts the app in the background on Android: an unlocked chat
/// stays open that long at most.
const _pickerGrace = Duration(minutes: 1);
Timer? _coverTimer;
Moment? _pickingSince;

/// The app went to the background: an unlocked chat is locked again, under an opaque page so
/// that what was open in it (a text being written, chosen photos) is still there afterwards.
void lockOpenChat() {
  if (openLockedChat.value == null) return;
  if (isPicking && _pickingSince == null) {
    _pickingSince = Moment.now();
    _coverTimer = Timer(_pickerGrace, _coverOpenChat);
    return;
  }
  if (_pickingSince == null) _coverOpenChat();
}

/// Back on screen, after a picker perhaps.
void onChatVisible() {
  final since = _pickingSince;
  _coverTimer?.cancel();
  _coverTimer = null;
  _pickingSince = null;
  // The timer does not run while the phone keeps the app stopped.
  if (since != null && since.until(Moment.now()) > _pickerGrace) _coverOpenChat();
}

void _coverOpenChat() {
  final id = openLockedChat.value;
  final nav = _nav;
  if (id == null || nav == null) return;
  relockChat();
  late final Route<void> route;
  route = PageRouteBuilder<void>(
    settings: const RouteSettings(name: 'chat_lock'),
    pageBuilder: (_, _, _) => ChatLockPage(
      title: appData.conversations[id]?.title ?? '',
      // Back leaves the chat, with everything that was open in it.
      onBack: () => nav.popUntil((r) => r.isFirst),
      onUnlocked: () {
        keepChatOpen(id);
        if (route.isActive) nav.removeRoute(route);
        markActiveRead();
      },
    ),
    transitionDuration: Duration.zero,
    reverseTransitionDuration: const Duration(milliseconds: 150),
  );
  nav.push(route);
}

/// Opens the conversation requested while locked, if any (called after the lock is lifted).
void openPendingChat() {
  final id = _pendingChat;
  _pendingChat = null;
  if (id != null) openChatFromNotification(id);
}

void openChatFromNotification(String conversationId) {
  // A notice from the server operator: its payload is not a conversation id.
  if (conversationId == kNoticesPayload) {
    if (appData.appState?.ready != true) return;
    if (appData.locked) {
      _pendingChat = conversationId;
      return;
    }
    openNotices();
    return;
  }
  if (appData.appState?.ready != true || !appData.conversations.containsKey(conversationId)) return;
  openChat(conversationId);
}

/// Opens the notices from the server operator (bell on the chat list, settings, a notification).
void openNotices() {
  final nav = _nav;
  if (nav == null) return;
  // Already on screen (a second notification tapped): nothing to push.
  var onTop = false;
  nav.popUntil((r) {
    if (r.settings.name == 'notices') onTop = true;
    return true;
  });
  if (!onTop) nav.push(pageRoute<void>(const NoticesPage(), name: 'notices'));
}

/// Opens (or creates) the direct chat with an account.
Future<void> openDirect(String accountId) async {
  final c = await openDirectConversation(accountId);
  if (c != null) openChat(c.id);
}

/// Reply privately: opens the direct chat with the author of a group message, quoting it (as a
/// message request if they do not have us as a contact).
Future<void> replyPrivately(Message m) async {
  final c = await openDirectConversation(m.senderAccountId);
  if (c == null) return;
  store.setComposing(c.id, replyTo: m, editing: null);
  openChat(c.id);
}

/// Reply privately is offered on someone else's message in a group (never a view-once one, a
/// deleted one or a notice).
bool canReplyPrivately(Message m, Conversation? conv) =>
    (conv?.isGroup ?? false) && !m.outgoing && !m.deleted && !m.isViewOnce && m.kind != 'system';

/// Opens (or creates) "Note to Self".
Future<void> openNoteToSelf() async {
  final c = await openNoteToSelfConversation();
  if (c != null) openChat(c.id);
}

void openInfo(String conversationId) => _nav?.push(pageRoute<void>(ChatLockScope(conversationId: conversationId, child: InfoPage(conversationId: conversationId)), name: 'info'));

void openSettingsSection(String section) => _nav?.push(pageRoute<void>(SettingsSectionPage(section: section), name: 'settings/$section'));

void openNewChat() => _nav?.push(pageRoute<void>(const NewChatPage(), name: 'new_chat'));

void openNewGroup() => _nav?.push(pageRoute<void>(const NewGroupPage(), name: 'new_group'));

/// The list of scheduled conferences (chat list menu).
void openConferences() => _nav?.push(pageRoute<void>(const ConferencesPage(), name: 'conferences'));

void openNewConference() => _nav?.push(pageRoute<void>(const NewConferencePage(), name: 'new_conference'));

void openQr({String tab = 'mine'}) {
  final ctx = navigatorKey.currentContext;
  if (ctx != null) showQrSheet(ctx, initial: tab);
}
