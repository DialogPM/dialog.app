// High level actions: call the core and update the store (port of app/src/store/actions.ts).

import 'dart:async';

import 'package:flutter/foundation.dart';

import '../app/globals.dart';
import '../core/backend.dart';
import '../core/models.dart';
import '../l10n/i18n.dart';
import '../widgets/toast.dart';
import 'auto_answer.dart';
import 'call_settings.dart';
import 'chat_background.dart';
import 'chat_folders.dart';
import 'chat_lock.dart';
import 'default_timer.dart';
import 'hidden_close.dart';
import 'media_retention.dart';
import 'media_settings.dart';
import 'dnd.dart';
import 'notification_profiles.dart';
import 'call_links.dart' show resetCallLinks;
import 'calls.dart' show callState;
import 'call_log.dart';
import 'notices.dart';
import 'store.dart';
import 'translate.dart';
import 'stories.dart' show stories;
import 'unread.dart';
import '../services/boot_clock.dart';
import '../services/remote_wipe.dart';

const _page = 40;

String errorText(Object err) {
  final e = parseError(err);
  final key = 'errors.${e.code}';
  if (hasTranslation(key)) return tr(key);
  return e.message.isNotEmpty ? e.message : tr('errors.internal');
}

void notifyError(Object err) {
  debugPrint('error: $err');
  showToast(errorText(err), error: true, title: tr('errors.title'));
}

void notifyOk(String message) => showToast(message);

/// Runs an async action and shows an error toast on failure.
Future<T?> attempt<T>(Future<T> Function() fn) async {
  try {
    return await fn();
  } catch (e) {
    notifyError(e);
    return null;
  }
}

/// Hooks for platform services (notifications, push) set by main.dart.
void Function()? onSessionStarted;

Future<void> bootstrap() async {
  try {
    // An account with "remember the password on this phone" opens by itself at app start
    // (once per run, never after "Switch account"). The app lock, if on, still applies.
    try {
      await backend.autoOpenProfiles();
    } catch (e) {
      debugPrint('auto open: $e');
    }
    final s = await backend.getState();
    store.set((d) => d.copyWith(appState: s));
    if (s.ready) {
      // A saved session opened at app start: honour the app lock.
      initAppLock(s.account?.accountId, atStartup: true);
      await loadSession();
    }
  } catch (e) {
    notifyError(e);
    store.set((d) => d.copyWith(appState: const AppState(status: 'no_account', defaultServerUrl: kDefaultServer)));
  }
}

/// Counts the "connection" events, so that a slower answer never overwrites a newer event.
int connectionEvents = 0;

Future<void> loadSession() async {
  final eventsBefore = connectionEvents;
  final results = await Future.wait([
    backend.getAccountDetails(),
    backend.getProfile(),
    backend.listContacts(),
    backend.listConversations(),
    backend.getConnectionState(),
  ]);
  final details = results[0] as AccountDetails;
  final contacts = results[2] as List<Contact>;
  final conversations = results[3] as List<Conversation>;
  store.set((d) => d.copyWith(
        details: details,
        profile: results[1] as Profile,
        // An event that arrived while we waited is newer than this answer.
        connection: connectionEvents == eventsBefore ? results[4] as String : null,
        contacts: {for (final c in contacts) c.accountId: c},
        conversations: {for (final c in conversations) c.id: c},
      ));
  unawaited(backend.checkServer(details.account.serverUrl).then((info) {
    store.set((d) => d.copyWith(serverInfo: info));
  }).catchError((_) {}));
  unawaited(loadDnd());
  unawaited(loadCallSettings());
  unawaited(loadAutoAnswer());
  unawaited(loadDefaultTimer());
  unawaited(loadChatFolders());
  unawaited(loadProfiles());
  unawaited(loadHiddenClose());
  unawaited(loadChatBackgrounds());
  unawaited(translation.loadChats());
  unawaited(loadNotices());
  unawaited(loadCallLog());
  unawaited(stories.refresh().catchError((Object e) => debugPrint('stories: $e')));
  startMediaChecks();
  startMediaSettings();
  onSessionStarted?.call();
}

/// Called after register / login / recover / device linking.
Future<void> enterApp() async {
  final s = await backend.getState();
  store.set((d) => d.copyWith(appState: s, loggedOutReason: null));
  initAppLock(s.account?.accountId, atStartup: false);
  await loadSession();
}

Future<void> logout() async {
  await backend.logout();
  signedOut(null);
}

/// Returns to onboarding, optionally explaining why.
void signedOut(String? reason) {
  final defaultServer = appData.appState?.defaultServerUrl ?? kDefaultServer;
  store.resetSession();
  resetChatBackgrounds();
  translation.leaveAccount();
  resetAutoAnswer();
  applyDnd(0);
  applyProfiles(const NotificationProfiles());
  resetNotices();
  resetCallLog();
  stories.reset();
  resetCallLinks();
  store.set((d) => d.copyWith(
        loggedOutReason: reason,
        locked: false,
        appState: AppState(status: 'no_account', defaultServerUrl: defaultServer),
      ));
}

// ---------------------------------------------------------------------------
// app lock
// ---------------------------------------------------------------------------

bool isLockEnabled(String? accountId) => accountId != null && prefs.lockedAccounts.contains(accountId);

void initAppLock(String? accountId, {required bool atStartup}) {
  store.set((d) => d.copyWith(locked: isLockEnabled(accountId) && atStartup));
}

void unlockApp() => store.set((d) => d.copyWith(locked: false));

Moment? _hiddenAt;

/// Called by the lifecycle observer.
void onAppHidden() {
  _hiddenAt ??= Moment.now();
  hiddenCloseOnHidden();
}

void _lock({bool asked = false}) {
  final h = hiddenClose.value;
  // "When the app lock comes on": a hidden account closes instead of being locked. During
  // a call it stays open (closing hangs up); then "Lock now" still locks it.
  if (closesOnLock(h.hidden, h.policy) && !(asked && callState.value != null)) {
    unawaited(closeHiddenNow());
  } else {
    store.set((d) => d.copyWith(locked: true));
  }
}

/// Whether "Lock now" can be offered: the app lock is on for the open account.
bool get canLockNow => isLockEnabled(appData.appState?.account?.accountId) && !appData.locked;

/// "Lock now": the app lock, right away.
void lockNow() {
  if (canLockNow) _lock(asked: true);
}

void onAppVisible() {
  final at = _hiddenAt;
  _hiddenAt = null;
  final id = appData.appState?.account?.accountId;
  // An open hidden account whose time in the background is up goes back to the start screen.
  final closing = hiddenCloseOnVisible();
  // Wi-Fi or mobile data may have changed while away (auto-download rules).
  if (id != null) unawaited(syncNetworkMetered());
  // Default (0): the app lock only asks at app start (cold start), never while the app runs.
  final relockMinutes = prefs.relockAfterMinutes;
  if (!closing && at != null && relockMinutes > 0 && isLockEnabled(id) && at.until(Moment.now()) > Duration(minutes: relockMinutes)) {
    _lock();
  }
  markActiveRead();
  unawaited(checkRemoteWipe());
  // Plaintext copies left while the app was in the background.
  if (appData.appState?.account != null) unawaited(sweepAppMedia());
}

// ---------------------------------------------------------------------------
// conversations
// ---------------------------------------------------------------------------

/// Prepares a conversation that is being opened (messages, read state, presence, group).
void prepareConversation(String id) {
  final s = appData;
  final c = s.conversations[id];
  // A locked chat waits until it is unlocked (features/lock/chat_lock.dart).
  if (isChatHidden(c)) return;
  if (s.convMessages[id]?.loaded != true) unawaited(loadMessages(id));
  // Opening it also takes back "marked as unread".
  if (c?.isUnread ?? false) unawaited(backend.markRead(id).catchError((_) {}));
  if (c != null && !c.isGroup && c.peerAccountId != null) {
    unawaited(backend.watchPresence([c.peerAccountId!]).catchError((_) {}));
  }
  if (c?.isGroup == true) unawaited(loadGroup(id));
}

/// Marks the conversation on screen as read (app back in the foreground). A chat marked unread by
/// hand meanwhile, on another device, keeps its mark: it was not opened again.
void markActiveRead() {
  final s = appData;
  final id = s.activeId;
  if (id != null && !isChatHidden(s.conversations[id]) && (s.conversations[id]?.unreadCount ?? 0) > 0) {
    unawaited(backend.markRead(id).catchError((_) {}));
  }
}

Future<Conversation?> openDirectConversation(String accountId) async {
  final c = await attempt(() => backend.openDirectConversation(accountId));
  if (c == null) return null;
  store.upsertConversation(c);
  final f = appData.chatFilter;
  store.set((d) => d.copyWith(chatFilter: c.archived ? 'archived' : f == 'archived' ? 'all' : f));
  return c;
}

/// Opens (or creates) "Note to Self", our conversation with ourselves (linked devices only).
Future<Conversation?> openNoteToSelfConversation() async {
  final c = await attempt(() => backend.openNoteToSelf());
  if (c == null) return null;
  store.upsertConversation(c);
  final f = appData.chatFilter;
  store.set((d) => d.copyWith(chatFilter: c.archived ? 'archived' : f == 'archived' ? 'all' : f));
  return c;
}

/// Schedules a message to be sent from this device at [sendAt] (features/conversation/scheduled.dart).
/// Whether the reply being written in a conversation quotes a message of another one ("reply
/// privately" to a group message). Such a message cannot be sent later: a scheduled message
/// keeps only the id of the quoted one, which the core looks up in its own conversation.
bool isPrivateReply(Message? replyTo, String conversationId) => replyTo != null && replyTo.conversationId != conversationId;

Future<ScheduledMessage?> scheduleMessage({
  required String conversationId,
  required int sendAt,
  String? text,
  List<OutgoingAttachment>? attachments,
  List<Mention>? mentions,
  EveryoneMention? everyone,
  bool silent = false,
}) async {
  final reply = appData.composing[conversationId]?.replyTo?.id;
  final s = await attempt(() => backend.scheduleMessage(
        conversationId,
        sendAt: sendAt,
        text: text,
        replyTo: reply,
        attachments: attachments,
        mentions: mentions,
        everyone: everyone,
        silent: silent,
      ));
  if (s != null) store.setComposing(conversationId, replyTo: null);
  return s;
}

Future<void> loadMessages(String conversationId) async {
  // With sessions on, only the current session's messages are listed.
  final session = appData.conversations[conversationId]?.openSession;
  store.setConvLoading(conversationId, true);
  try {
    final page = await backend.getMessages(conversationId, limit: _page, sessionId: session?.id);
    // Another session was opened meanwhile: its own load fills the list.
    if (appData.conversations[conversationId]?.openSession?.id != session?.id) return;
    store.addMessagePage(conversationId, page, page.length >= _page, reset: true, session: session);
  } catch (e) {
    store.setConvLoading(conversationId, false);
    notifyError(e);
  }
}

/// Loads the previous page; returns the number of messages loaded.
Future<int> loadOlder(String conversationId) async {
  final s = appData;
  final cm = s.convMessages[conversationId];
  if (cm == null || cm.loading || !cm.hasMore) return 0;
  final oldest = cm.ids.isEmpty ? null : s.messages[cm.ids.first]?.receivedAt;
  store.setConvLoading(conversationId, true);
  try {
    final page = await backend.getMessages(conversationId, before: oldest, limit: _page, sessionId: cm.sessionId);
    // The list switched to another session meanwhile: this page is not part of it.
    if (appData.convMessages[conversationId]?.sessionId != cm.sessionId) return 0;
    store.addMessagePage(conversationId, page, page.length >= _page);
    return page.length;
  } catch (e) {
    store.setConvLoading(conversationId, false);
    notifyError(e);
    return 0;
  }
}

/// Stores a conversation from the core. When the session it shows changed (sessions turned on
/// or off, another session opened, here or on another device), its message list is loaded again:
/// at once when it is on screen, otherwise when it is opened next.
void applyConversation(Conversation c) {
  store.upsertConversation(c);
  final cm = appData.convMessages[c.id];
  if (cm == null || cm.sessionId == c.openSession?.id) return;
  if (appData.activeId == c.id) {
    unawaited(loadMessages(c.id));
  } else {
    store.dropConvMessages(c.id);
  }
}

/// [m] belongs to what its conversation shows (always true with sessions off).
bool messageOnScreen(Message m) {
  final session = appData.conversations[m.conversationId]?.openSession;
  return session == null || m.sessionId == session.id || (session.legacy && m.sessionId == null);
}

// ---------------------------------------------------------------------------
// sessions (features/sessions)
// ---------------------------------------------------------------------------

Future<Conversation?> setSessionsEnabled(String conversationId, bool enabled) async {
  final c = await attempt(() => backend.sessionsSetEnabled(conversationId, enabled));
  if (c != null) applyConversation(c);
  return c;
}

/// Starts a new (empty) session; the screen empties.
Future<Conversation?> newSession(String conversationId) async {
  final c = await attempt(() => backend.sessionNew(conversationId));
  if (c != null) applyConversation(c);
  return c;
}

/// Shows another session; opening it marks it read, as opening a chat does.
Future<Conversation?> openSession(String conversationId, String sessionId) async {
  final c = await attempt(() => backend.sessionOpen(conversationId, sessionId));
  if (c == null) return null;
  applyConversation(c);
  if (c.isUnread && appData.activeId == conversationId) unawaited(backend.markRead(conversationId).catchError((_) {}));
  return c;
}

/// Renames a session; the header follows when it is the current one.
Future<Session?> renameSession(String conversationId, String sessionId, String title) async {
  final s = await attempt(() => backend.sessionRename(sessionId, title));
  if (s != null) _refreshCurrentSession(conversationId, s);
  return s;
}

Future<Session?> pinSession(String conversationId, String sessionId, bool pinned) async {
  final s = await attempt(() => backend.sessionPin(sessionId, pinned));
  if (s != null) _refreshCurrentSession(conversationId, s);
  return s;
}

/// Deletes a session; when it was the one on screen, the chat shows the new current session.
Future<Conversation?> deleteSession(String sessionId) async {
  final c = await attempt(() => backend.sessionDelete(sessionId));
  if (c != null) applyConversation(c);
  return c;
}

void _refreshCurrentSession(String conversationId, Session s) {
  final c = appData.conversations[conversationId];
  if (c == null || c.session?.id != s.id) return;
  unawaited(backend.getConversation(conversationId).then(applyConversation).catchError((_) {}));
}

Future<void> sendText(String conversationId, String text, {List<Mention> mentions = const [], EveryoneMention? everyone, bool silent = false}) async {
  final comp = appData.composing[conversationId];
  final editing = comp?.editing;
  if (editing != null) {
    final edited = await attempt(() => backend.editMessage(editing.id, text, mentions: mentions, everyone: everyone));
    if (edited != null) store.upsertMessage(edited);
    store.setComposing(conversationId, editing: null);
    return;
  }
  final replyTo = comp?.replyTo?.id;
  store.setComposing(conversationId, replyTo: null);
  final m = await attempt(
      () => backend.sendMessage(conversationId: conversationId, text: text, replyTo: replyTo, mentions: mentions, everyone: everyone, silent: silent));
  if (m != null) store.upsertMessage(m);
}

Future<Message?> sendMessage({
  required String conversationId,
  String? text,
  String? replyTo,
  List<OutgoingAttachment>? attachments,
  Location? location,
  List<String>? contactIds,
  bool viewOnce = false,
  bool wantsHuman = false,
  bool silent = false,
}) async {
  final comp = appData.composing[conversationId];
  final reply = replyTo ?? comp?.replyTo?.id;
  store.setComposing(conversationId, replyTo: null);
  final m = await attempt(() => backend.sendMessage(
        conversationId: conversationId,
        text: text,
        replyTo: reply,
        attachments: attachments,
        location: location,
        contactIds: contactIds,
        viewOnce: viewOnce,
        wantsHuman: wantsHuman,
        silent: silent,
      ));
  if (m != null) store.upsertMessage(m);
  return m;
}

Future<void> react(Message m, String? emoji) async {
  final res = await attempt(() => backend.react(m.id, emoji));
  if (res != null) store.upsertMessage(res);
}

Future<void> deleteMessages(List<String> ids, {required bool forEveryone}) async {
  for (final id in ids) {
    await attempt(() => backend.deleteMessage(id, forEveryone: forEveryone));
  }
}

/// Pins a message for [seconds] (null unpins); this device only.
Future<void> pinMessage(Message m, int? seconds) async {
  final res = await attempt(() => backend.pinMessage(m.id, seconds));
  if (res != null) store.upsertMessage(res);
}

/// Stars (for a week) or unstars a message; this device only.
Future<void> starMessage(Message m, bool starred) async {
  final res = await attempt(() => backend.starMessage(m.id, starred));
  if (res != null) store.upsertMessage(res);
}

Future<void> retryMessage(Message m) async {
  final res = await attempt(() => backend.retryMessage(m.id));
  if (res != null) store.upsertMessage(res);
}

Future<Conversation?> patchConversation(String conversationId, ConversationSettingsPatch patch) async {
  final c = await attempt(() => backend.setConversationSettings(conversationId, patch));
  if (c != null) applyConversation(c);
  return c;
}

Future<GroupInfo?> loadGroup(String conversationId) async {
  try {
    final g = await backend.getGroupInfo(conversationId);
    store.upsertGroup(g);
    return g;
  } catch (e) {
    notifyError(e);
    return null;
  }
}

Future<void> setBlocked(String accountId, bool blocked) async {
  final c = await attempt(() => backend.setBlocked(accountId, blocked));
  if (c != null) store.upsertContact(c);
}

Future<void> reloadConversations() async {
  final list = await attempt(() => backend.listConversations());
  if (list != null) store.set((d) => d.copyWith(conversations: {for (final c in list) c.id: c}));
}

Future<void> refreshDetails() async {
  final details = await attempt(() => backend.getAccountDetails());
  if (details != null) store.set((d) => d.copyWith(details: details));
}

Future<void> reloadContacts() async {
  final list = await attempt(() => backend.listContacts());
  if (list != null) store.set((d) => d.copyWith(contacts: {for (final c in list) c.accountId: c}));
}

void toggleSelect(String conversationId, String messageId) {
  final sel = appData.selection;
  if (sel == null || sel.conversationId != conversationId) {
    store.set((d) => d.copyWith(selection: Selection(conversationId, [messageId])));
    return;
  }
  final ids = sel.ids.contains(messageId) ? sel.ids.where((x) => x != messageId).toList() : [...sel.ids, messageId];
  store.set((d) => d.copyWith(selection: ids.isEmpty ? null : Selection(conversationId, ids)));
}
