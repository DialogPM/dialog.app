import 'dart:convert';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/features/chats/chat_actions.dart';
import 'package:chatapp/features/conversation/conversation_page.dart';
import 'package:chatapp/features/sessions/sessions.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/state/actions.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';
import 'package:chatapp/widgets/dialogs.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

final _now = DateTime.now().millisecondsSinceEpoch;

Json _session(String id, {String title = '', bool pinned = false, bool legacy = false, bool current = false, int? updatedAt, int count = 2, int unread = 0, String? snippet}) => {
      'id': id, 'conversation_id': 'c1', 'title': title, 'title_source': 'auto', 'pinned': pinned, 'legacy': legacy,
      'created_at': 1, 'updated_at': updatedAt ?? _now, 'message_count': count, 'unread_count': unread, 'snippet': snippet, 'current': current,
    };

Json _conv({bool sessions = false, Json? session, String kind = 'direct', Json? bot}) => {
      'id': 'c1', 'kind': kind, 'title': 'Code assistant', 'peer_account_id': 'agent', 'is_admin': false, 'left': false,
      'unread_count': 0, 'archived': false, 'pinned': false, 'disappearing_seconds': 0, 'blocked': false, 'updated_at': 1,
      'sessions_enabled': sessions, 'session': session, 'bot': bot,
    };

Json _msg(String id, String? session, {int at = 1}) => {
      'id': id, 'conversation_id': 'c1', 'sender_account_id': 'agent', 'sender_name': 'Agent', 'outgoing': false, 'kind': 'text',
      'text': 'hello $id', 'status': 'delivered', 'sent_at': at, 'received_at': at, 'deleted': false, 'forwarded': false, 'session_id': session,
    };

Widget _app(Widget child) => UncontrolledProviderScope(
      container: container,
      child: MaterialApp(theme: buildTheme(ChatTokens.build(Direction.a, dark: false)), home: L10n(lang: 'en', child: child)),
    );

void main() {
  late List<(String, Json)> calls;
  late Json current;

  /// A fake core: sessions s1 (pinned, current) and s2, and an empty conversation history.
  void fakeCore() {
    calls = [];
    container = ProviderContainer();
    current = _session('s1', title: 'PostgreSQL query', pinned: true, current: true);
    backend = Backend((cmd, raw) async {
      final req = raw == 'null' ? <String, dynamic>{} : Json.from(jsonDecode(raw) as Map);
      calls.add((cmd, req));
      switch (cmd) {
        case 'sessions_list':
          final all = [current, _session('s2', title: 'Daily backup script', snippet: 'Use cron', unread: 3, updatedAt: _now - 86400000 * 3)];
          final q = (req['query'] as String?)?.toLowerCase();
          return jsonEncode(q == null ? all : all.where((s) => (s['title'] as String).toLowerCase().contains(q)).toList());
        case 'session_new':
          return jsonEncode(_conv(sessions: true, session: _session('s3', count: 0, current: true)));
        case 'session_open':
          return jsonEncode(_conv(sessions: true, session: _session(req['session_id'] as String, title: 'Daily backup script', current: true)));
        case 'session_rename':
          return jsonEncode({...current, 'title': req['title'], 'title_source': 'user'});
        case 'session_delete':
          // The current session was deleted: another one is current now.
          return jsonEncode(_conv(sessions: true, session: _session('s4', count: 0, current: true)));
        case 'session_pin':
          return jsonEncode({...current, 'pinned': req['pinned']});
        case 'sessions_set_enabled':
          return jsonEncode(_conv(sessions: req['enabled'] == true, session: req['enabled'] == true ? current : null));
        case 'get_conversation':
          return jsonEncode(_conv(sessions: true, session: current));
        case 'get_messages':
          return jsonEncode([]);
      }
      return 'null';
    }, const Stream.empty());
  }

  test('sessions, conversations and messages parse', () {
    final s = Session.fromJson(_session('s1', title: '  Backup ', pinned: true, legacy: true, unread: 2, snippet: ' '));
    expect(s.title, 'Backup');
    expect(s.pinned && s.legacy, isTrue);
    expect(s.unreadCount, 2);
    expect(s.snippet, isNull);
    expect(Session.fromJson({..._session('s1'), 'title_source': 'user'}).titleSource, 'user');
    expect(Session.fromJson({..._session('s1'), 'title_source': 'weird'}).titleSource, 'auto');

    final on = Conversation.fromJson(_conv(sessions: true, session: _session('s1', current: true)));
    expect(on.sessionsEnabled, isTrue);
    expect(on.session!.id, 's1');
    expect(on.openSession!.id, 's1');
    expect(on.canHaveSessions, isTrue);
    // An older core leaves the fields out: nothing changes.
    final old = Conversation.fromJson(Map.of(_conv())..remove('sessions_enabled')..remove('session'));
    expect(old.sessionsEnabled, isFalse);
    expect(old.openSession, isNull);
    // A session without sessions on is not shown.
    expect(Conversation.fromJson(_conv(session: _session('s1'))).session, isNull);
    // Groups and Bot API bots have no sessions.
    expect(Conversation.fromJson(_conv(kind: 'group')).canHaveSessions, isFalse);
    expect(Conversation.fromJson(_conv(bot: {'id': 'b1', 'username': 'x_bot', 'name': 'X', 'state': 'active'})).canHaveSessions, isFalse);

    expect(Message.fromJson(_msg('m1', 's1')).sessionId, 's1');
    expect(Message.fromJson(_msg('m1', '')).sessionId, isNull);
    expect(Message.fromJson(Map.of(_msg('m1', null))..remove('session_id')).sessionId, isNull);
  });

  test('titles and groups by day', () {
    expect(sessionTitle(Session.fromJson(_session('a', title: 'X')), 'en'), 'X');
    expect(sessionTitle(Session.fromJson(_session('a')), 'en'), 'New session');
    expect(sessionTitle(Session.fromJson(_session('a', legacy: true)), 'en'), 'Earlier conversation');

    final now = DateTime(2026, 12, 15, 12);
    int ago(int days) => DateTime(2026, 12, 15 - days, 9).millisecondsSinceEpoch;
    final list = [
      Session.fromJson(_session('pin', pinned: true, updatedAt: ago(40))),
      Session.fromJson(_session('today', updatedAt: ago(0))),
      Session.fromJson(_session('yesterday', updatedAt: ago(1))),
      Session.fromJson(_session('week', updatedAt: ago(4))),
      Session.fromJson(_session('month', updatedAt: ago(20))),
      Session.fromJson(_session('old', updatedAt: ago(60))),
    ];
    final g = groupSessions(list, searching: false, now: now);
    expect(g.map((x) => x.label), ['sessions.gPinned', 'sessions.gToday', 'sessions.gYesterday', 'sessions.gWeek', 'sessions.gMonth', 'sessions.gOlder']);
    expect(g.map((x) => x.items.single.id), ['pin', 'today', 'yesterday', 'week', 'month', 'old']);
    // With a search there is no Pinned group: a pinned session goes by its date.
    final searching = groupSessions(list, searching: true, now: now);
    expect(searching.first.label, 'sessions.gToday');
    expect(searching.last.items.map((s) => s.id), ['pin', 'old']);
  });

  test('a message of another session is not added to the open one', () async {
    fakeCore();
    store.upsertConversation(Conversation.fromJson(_conv(sessions: true, session: _session('s1', current: true))));
    backend = Backend((cmd, raw) async {
      final req = Json.from(jsonDecode(raw) as Map);
      calls.add((cmd, req));
      return jsonEncode([_msg('m1', 's1')]);
    }, const Stream.empty());
    await loadMessages('c1');
    expect(calls.single.$2['session_id'], 's1');
    expect(appData.convMessages['c1']!.ids, ['m1']);

    final other = Message.fromJson(_msg('m2', 's2', at: 2));
    expect(messageOnScreen(other), isFalse);
    store.upsertMessage(other);
    expect(appData.convMessages['c1']!.ids, ['m1']);
    expect(appData.messages['m2'], isNotNull);

    final same = Message.fromJson(_msg('m3', 's1', at: 3));
    expect(messageOnScreen(same), isTrue);
    store.upsertMessage(same);
    expect(appData.convMessages['c1']!.ids, ['m1', 'm3']);
    // Without a session the message belongs to "Earlier conversation" only.
    store.upsertMessage(Message.fromJson(_msg('m4', null, at: 4)));
    expect(appData.convMessages['c1']!.ids, ['m1', 'm3']);

    // Sessions turned off (here or elsewhere): the list is loaded again, whole.
    calls.clear();
    store.set((d) => d.copyWith(activeId: 'c1'));
    applyConversation(Conversation.fromJson(_conv()));
    await Future<void>.delayed(Duration.zero);
    expect(calls.single.$1, 'get_messages');
    expect(calls.single.$2.containsKey('session_id'), isFalse);
    expect(appData.convMessages['c1']!.sessionId, isNull);
    store.upsertMessage(Message.fromJson(_msg('m5', 's9', at: 5)));
    expect(appData.convMessages['c1']!.ids, contains('m5'));
  });

  test('the legacy session lists messages without a session', () {
    fakeCore();
    store.upsertConversation(Conversation.fromJson(_conv(sessions: true, session: _session('L', legacy: true, current: true))));
    store.addMessagePage('c1', [Message.fromJson(_msg('m1', 'L'))], false, reset: true, session: Session.fromJson(_session('L', legacy: true)));
    store.upsertMessage(Message.fromJson(_msg('m2', null, at: 2)));
    store.upsertMessage(Message.fromJson(_msg('m3', 's2', at: 3)));
    expect(appData.convMessages['c1']!.ids, ['m1', 'm2']);
  });

  testWidgets('the chat menu turns sessions on, only for direct chats with an account', (tester) async {
    fakeCore();
    final conv = Conversation.fromJson(_conv());
    store.upsertConversation(conv);
    await tester.pumpWidget(_app(Scaffold(
      body: Builder(builder: (context) => Column(children: [
            TextButton(onPressed: () => showActionSheet(context, actions: listActions(context, conv)), child: const Text('menu')),
            TextButton(
              onPressed: () => showActionSheet(context, actions: listActions(context, Conversation.fromJson(_conv(kind: 'group')))),
              child: const Text('group menu'),
            ),
          ])),
    )));
    await tester.tap(find.text('group menu'));
    await tester.pumpAndSettle();
    expect(find.text('Turn on sessions'), findsNothing);
    await tester.tapAt(const Offset(10, 10));
    await tester.pumpAndSettle();

    await tester.tap(find.text('menu'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Turn on sessions'));
    await tester.pumpAndSettle();
    expect(calls.first.$1, 'sessions_set_enabled');
    expect(calls.first.$2, {'conversation_id': 'c1', 'enabled': true});
    expect(appData.conversations['c1']!.sessionsEnabled, isTrue);
  });

  testWidgets('header, empty session, sessions sheet: search, open, new, rename, pin', (tester) async {
    fakeCore();
    store.upsertConversation(Conversation.fromJson(_conv(sessions: true, session: current)));
    await tester.pumpWidget(_app(const ConversationPage(conversationId: 'c1')));
    // Opening a chat (app/nav.dart) prepares it: its messages are loaded.
    prepareConversation('c1');
    await tester.pump(const Duration(milliseconds: 300));

    // Header: the contact's name with the current session's title under it.
    expect(find.descendant(of: find.byKey(const ValueKey('session-title')), matching: find.text('Code assistant')), findsOneWidget);
    expect(find.descendant(of: find.byKey(const ValueKey('session-title')), matching: find.text('PostgreSQL query')), findsOneWidget);
    // Only this session's messages are asked for; it has none: the empty state.
    expect(calls.firstWhere((c) => c.$1 == 'get_messages').$2['session_id'], 's1');
    expect(find.text('New session.\nWrite the first message.'), findsOneWidget);
    expect(find.text('The first message becomes the session title'), findsOneWidget);

    // The pencil starts a new session.
    await tester.tap(find.byKey(const ValueKey('session-new')));
    await tester.pump(const Duration(milliseconds: 300));
    expect(calls.where((c) => c.$1 == 'session_new').single.$2, {'conversation_id': 'c1'});
    expect(find.descendant(of: find.byKey(const ValueKey('session-title')), matching: find.text('New session')), findsOneWidget);
    expect(calls.last.$1, 'get_messages');
    expect(calls.last.$2['session_id'], 's3');

    // The title opens the sheet.
    await tester.tap(find.byKey(const ValueKey('session-title')));
    await tester.pumpAndSettle();
    expect(find.text('Sessions · 2'), findsOneWidget);
    expect(find.text('PINNED'), findsOneWidget);
    expect(find.text('THIS WEEK'), findsOneWidget);
    expect(find.text('Use cron'), findsOneWidget);
    expect(find.text('3'), findsOneWidget);

    // Search: the core is asked with the query.
    await tester.enterText(find.descendant(of: find.byKey(const ValueKey('sessions-search')), matching: find.byType(TextField)), 'backup');
    await tester.pump(const Duration(milliseconds: 300));
    expect(calls.last.$1, 'sessions_list');
    expect(calls.last.$2, {'conversation_id': 'c1', 'query': 'backup'});
    expect(find.text('PostgreSQL query'), findsNothing);
    expect(find.text('PINNED'), findsNothing);
    await tester.enterText(find.descendant(of: find.byKey(const ValueKey('sessions-search')), matching: find.byType(TextField)), 'nothing like it');
    await tester.pump(const Duration(milliseconds: 300));
    expect(find.text('No sessions found'), findsOneWidget);
    await tester.enterText(find.descendant(of: find.byKey(const ValueKey('sessions-search')), matching: find.byType(TextField)), '');
    await tester.pump(const Duration(milliseconds: 300));

    // A long press: rename.
    await tester.longPress(find.byKey(const ValueKey('session-s1')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Rename'));
    await tester.pumpAndSettle();
    await tester.enterText(find.descendant(of: find.byType(Dialog), matching: find.byType(TextField)), 'Slow orders query');
    await tester.tap(find.text('Save'));
    await tester.pumpAndSettle();
    expect(calls.where((c) => c.$1 == 'session_rename').single.$2, {'session_id': 's1', 'title': 'Slow orders query'});

    // A long press: unpin (s1 is pinned).
    await tester.longPress(find.byKey(const ValueKey('session-s1')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Unpin'));
    await tester.pumpAndSettle();
    expect(calls.where((c) => c.$1 == 'session_pin').single.$2, {'session_id': 's1', 'pinned': false});

    // Picking a session opens it and closes the sheet.
    await tester.tap(find.byKey(const ValueKey('session-s2')));
    await tester.pumpAndSettle();
    expect(calls.where((c) => c.$1 == 'session_open').single.$2, {'conversation_id': 'c1', 'session_id': 's2'});
    expect(find.text('Sessions · 2'), findsNothing);
    expect(find.descendant(of: find.byKey(const ValueKey('session-title')), matching: find.text('Daily backup script')), findsOneWidget);
    expect(calls.last.$2['session_id'], 's2');

    // "New" in the sheet.
    await tester.tap(find.byKey(const ValueKey('session-title')));
    await tester.pumpAndSettle();
    calls.clear();
    await tester.tap(find.byKey(const ValueKey('sessions-new')));
    await tester.pumpAndSettle();
    expect(calls.first.$1, 'session_new');
    expect(find.text('Sessions · 2'), findsNothing);

    await tester.pumpWidget(Container());
    await tester.pump(const Duration(seconds: 2));
  });

  testWidgets('a session is deleted from its menu after asking', (tester) async {
    fakeCore();
    store.upsertConversation(Conversation.fromJson(_conv(sessions: true, session: current)));
    await tester.pumpWidget(_app(const ConversationPage(conversationId: 'c1')));
    prepareConversation('c1');
    await tester.pump(const Duration(milliseconds: 300));
    await tester.tap(find.byKey(const ValueKey('session-title')));
    await tester.pumpAndSettle();

    // The last item of the menu, after Rename and Pin/Unpin.
    await tester.longPress(find.byKey(const ValueKey('session-s1')));
    await tester.pumpAndSettle();
    final rename = tester.getTopLeft(find.text('Rename')).dy;
    final unpin = tester.getTopLeft(find.text('Unpin')).dy;
    final delete = tester.getTopLeft(find.text('Delete session')).dy;
    expect(rename < unpin && unpin < delete, isTrue);

    // Cancel: nothing is deleted.
    await tester.tap(find.text('Delete session'));
    await tester.pumpAndSettle();
    expect(find.text('Delete this session?'), findsOneWidget);
    expect(find.text('Its messages are deleted from your devices. The other side keeps their copy.'), findsOneWidget);
    await tester.tap(find.text('Cancel'));
    await tester.pumpAndSettle();
    expect(calls.where((c) => c.$1 == 'session_delete'), isEmpty);

    // Confirm: deleted, the returned conversation is applied and the chat shows the new session.
    await tester.longPress(find.byKey(const ValueKey('session-s1')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Delete session'));
    await tester.pumpAndSettle();
    final lists = calls.where((c) => c.$1 == 'sessions_list').length;
    await tester.tap(find.descendant(of: find.byType(Dialog), matching: find.text('Delete')));
    await tester.pumpAndSettle();
    expect(calls.where((c) => c.$1 == 'session_delete').single.$2, {'session_id': 's1'});
    expect(appData.conversations['c1']!.session!.id, 's4');
    expect(calls.lastWhere((c) => c.$1 == 'get_messages').$2['session_id'], 's4');
    expect(calls.where((c) => c.$1 == 'sessions_list').length, greaterThan(lists));
    expect(find.descendant(of: find.byKey(const ValueKey('session-title')), matching: find.text('New session')), findsOneWidget);

    await tester.pumpWidget(Container());
    await tester.pump(const Duration(seconds: 2));
  });

  testWidgets('with sessions off the header is the usual one', (tester) async {
    fakeCore();
    store.upsertConversation(Conversation.fromJson(_conv()));
    await tester.pumpWidget(_app(const ConversationPage(conversationId: 'c1')));
    // Opening a chat (app/nav.dart) prepares it: its messages are loaded.
    prepareConversation('c1');
    await tester.pump(const Duration(milliseconds: 300));
    expect(find.byKey(const ValueKey('session-title')), findsNothing);
    expect(find.byKey(const ValueKey('session-new')), findsNothing);
    expect(calls.firstWhere((c) => c.$1 == 'get_messages').$2.containsKey('session_id'), isFalse);
    expect(find.text('New session.\nWrite the first message.'), findsNothing);
    await tester.pumpWidget(Container());
    await tester.pump(const Duration(seconds: 2));
  });
}
