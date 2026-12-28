// Mentions that open a profile, mentions of everyone, and replies whose original is gone
// (features/conversation/mention_profile.dart, util/mentions.dart, message_bubble.dart).

import 'dart:async';
import 'dart:convert';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/features/calls/group_call_screen.dart';
import 'package:chatapp/features/conversation/composer.dart';
import 'package:chatapp/features/conversation/message_bubble.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/state/group_calls.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';
import 'package:chatapp/util/format.dart';
import 'package:chatapp/util/mentions.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

const _bob = '22222222-2222-4222-8222-222222222222';
const _gone = '44444444-4444-4444-8444-444444444444';

final _calls = <(String, Json)>[];

void _start({String names = 'number', Json conv = const {}}) {
  _calls.clear();
  container = ProviderContainer();
  backend = Backend((cmd, reqJson) async {
    final req = (jsonDecode(reqJson) as Map<String, dynamic>?) ?? {};
    _calls.add((cmd, req));
    return cmd == 'send_message' ? jsonEncode(_message({...req, 'id': 'sent', 'outgoing': true})) : 'null';
  }, const Stream.empty());
  store.upsertConversation(_group(conv));
  store.upsertGroup(GroupInfo.fromJson({
    'conversation_id': 'g1', 'group_id': 'gid', 'name': 'Team', 'member_count': 2, 'my_role': 'admin',
    'settings': {'member_names': names},
    'members': [
      {'account_id': 'me', 'number': '1', 'display_name': 'Me', 'role': 'admin', 'is_me': true},
      {'account_id': _bob, 'number': '2222333344445555', 'display_name': 'Bogdana', 'role': 'member', 'is_me': false},
    ],
  }));
}

Conversation _group([Json extra = const {}]) => Conversation.fromJson({
      'id': 'g1', 'kind': 'group', 'title': 'Team', 'is_admin': true, 'left': false, 'unread_count': 0,
      'archived': false, 'pinned': false, 'disappearing_seconds': 0, 'blocked': false, 'updated_at': 1, ...extra,
    });

Json _message(Json over) => {
      'id': 'm1', 'conversation_id': 'g1', 'sender_account_id': _bob, 'sender_name': 'Bogdana', 'outgoing': false,
      'kind': 'text', 'status': 'delivered', 'sent_at': 1, 'received_at': 1, 'deleted': false, 'forwarded': false, ...over,
    };

Widget _app(Widget body) => UncontrolledProviderScope(
      container: container,
      child: MaterialApp(
        scaffoldMessengerKey: messengerKey,
        theme: buildTheme(ChatTokens.build(Direction.a, dark: false)),
        builder: (_, child) => L10n(lang: 'en', child: child!),
        home: Scaffold(body: body),
      ),
    );

const _row = MessageRow(id: 'm1', first: true, group: true, selecting: false, selected: false, highlighted: false);

/// Taps the piece of rich text that reads [text].
void _tapSpan(WidgetTester tester, String text) {
  for (final r in tester.widgetList<RichText>(find.byType(RichText))) {
    r.text.visitChildren((span) {
      if (span is TextSpan && span.text == text && span.recognizer != null) {
        (span.recognizer! as TapGestureRecognizer).onTap!();
        return false;
      }
      return true;
    });
  }
}

void main() {
  test('mentions of everyone travel apart from the mentions of members, once', () {
    const text = '@toți și @Ana, da, @toți';
    const picks = [MentionPick('ana', 'Ana'), MentionPick(everyoneId, 'toți')];
    final found = splitMentions(collectMentions(text, picks));
    expect(found.mentions.map((m) => (m.accountId, m.start, m.length)), [('ana', 9, 4)]);
    expect((found.everyone!.start, found.everyone!.length), (0, 5));
    // Typed by hand (never picked), it is plain text.
    expect(splitMentions(collectMentions(text, [picks.first])).everyone, isNull);
    for (final q in ['', 'to', 'TOTI', 'eve', 'al']) {
      expect(matchesEveryone('toți', q), isTrue, reason: q);
    }
    expect(matchesEveryone('toți', 'ana'), isFalse);
  });

  testWidgets('a tap on a mention shows what the phone knows, and asks the server nothing', (tester) async {
    _start();
    store.upsertMessage(Message.fromJson(_message({
      'text': '@Bogdana and @Old, @everyone',
      'mentions': [{'account_id': _bob, 'start': 0, 'length': 8}, {'account_id': _gone, 'start': 13, 'length': 4}],
      'everyone': {'start': 19, 'length': 9},
      'everyone_alert': true,
    })));
    await tester.pumpWidget(_app(_row));
    _tapSpan(tester, '@everyone');
    _tapSpan(tester, '@Old');
    await tester.pump(const Duration(milliseconds: 400));
    expect(find.text('This profile is not available'), findsOneWidget);
    _tapSpan(tester, '@Bogdana');
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('mention-profile')), findsOneWidget);
    expect(find.text(formatAccountNumber('2222333344445555')), findsOneWidget);
    expect(find.text('Message Bogdana'), findsOneWidget);
    expect(_calls, isEmpty);
  });

  testWidgets('in a first-name group the number is not shown', (tester) async {
    _start(names: 'first_name');
    store.upsertMessage(Message.fromJson(_message({'text': '@Bogdana', 'mentions': [{'account_id': _bob, 'start': 0, 'length': 8}]})));
    await tester.pumpWidget(_app(_row));
    _tapSpan(tester, '@Bogdana');
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('mention-profile')), findsOneWidget);
    expect(find.text(formatAccountNumber('2222333344445555')), findsNothing);
    expect(find.text('Message Bogdana'), findsNothing);
  });

  testWidgets('a reply says when its original was deleted or is gone', (tester) async {
    _start();
    final q = {'id': 'x', 'sender_name': 'Ana', 'kind': 'text', 'text': null, 'thumbnail': null};
    store.upsertMessage(Message.fromJson(_message({'text': 'ok', 'reply_to': {...q, 'deleted': true}})));
    await tester.pumpWidget(_app(_row));
    expect(find.text('Ana'), findsOneWidget);
    expect(find.text('This message was deleted'), findsOneWidget);
    store.upsertMessage(Message.fromJson(_message({'text': 'ok', 'reply_to': {...q, 'sender_name': '', 'missing': true}})));
    await tester.pump();
    expect(find.text('Ana'), findsNothing);
    const gone = 'The original message is no longer available';
    expect(find.text(gone), findsOneWidget);
    await tester.tap(find.text(gone));
    await tester.pump(const Duration(milliseconds: 400));
    expect(find.text(gone), findsNWidgets(2), reason: 'the quote and the note');
    expect(appData.highlightId, isNull);
  });

  testWidgets('only group admins are offered @everyone, and not too often', (tester) async {
    Future<void> type(Conversation c, String text) async {
      await tester.pumpWidget(_app(Column(children: [const Spacer(), Composer(key: UniqueKey(), conv: c)])));
      await tester.enterText(find.byType(TextField), text);
      await tester.pump();
    }

    _start();
    await type(_group(), 'Hi @eve');
    expect(find.text('@everyone'), findsNothing);
    await type(_group({'can_mention_everyone': true, 'everyone_wait_until': DateTime.now().millisecondsSinceEpoch + 90000}), 'Hi @eve');
    expect(find.textContaining('Try again in 2 min'), findsOneWidget);
    await tester.tap(find.text('@everyone'));
    await tester.pump();
    expect(tester.widget<TextField>(find.byType(TextField)).controller!.text, 'Hi @eve');
    await type(_group({'can_mention_everyone': true}), 'Hi @eve');
    await tester.tap(find.text('@everyone'));
    await tester.pump();
    expect(tester.widget<TextField>(find.byType(TextField)).controller!.text, 'Hi @everyone ');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump(const Duration(milliseconds: 50));
    final send = _calls.where((c) => c.$1 == 'send_message').single.$2;
    expect([send['text'], send['everyone'], send['mentions']], ['Hi @everyone', {'start': 3, 'length': 9}, null]);
    await tester.pumpWidget(Container());
    await tester.pump(const Duration(seconds: 5));
  });

  testWidgets('the group call screen says that we share our screen', (tester) async {
    _start();
    GroupCallUi call({required bool sharing}) => GroupCallUi(
          conversationId: 'g1', callId: 'c', title: 'Team', video: false, phase: GroupCallPhase.active, cameraOn: false, screenOn: sharing);
    groupCallState.value = call(sharing: false);
    addTearDown(() => groupCallState.value = null);
    await tester.pumpWidget(_app(const Stack(children: [GroupCallLayer()])));
    await tester.pump();
    const banner = ValueKey('group-call-sharing');
    expect(find.byKey(banner), findsNothing);
    groupCallState.value = call(sharing: true);
    await tester.pump();
    expect(find.byKey(banner), findsOneWidget);
    expect(find.descendant(of: find.byKey(banner), matching: find.text('Stop sharing')), findsOneWidget);
    groupCallState.value = null;
    await tester.pump();
  });
}
