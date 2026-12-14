import 'dart:convert';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/features/groups/group_types.dart';
import 'package:chatapp/features/polls/create_poll.dart';
import 'package:chatapp/features/polls/poll_card.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

Json _poll({bool multi = false, bool closed = false, bool mine = false, List<String> myChoice = const []}) => {
      'question': 'Where do we eat?',
      'multi': multi,
      'options': [
        {'id': '1', 'label': 'Pizza', 'votes': 2, 'voters': [
          {'account_id': 'a', 'name': 'Ana'},
          {'account_id': 'me', 'name': 'You'},
        ]},
        {'id': '2', 'label': 'Soup', 'votes': 1, 'voters': [
          {'account_id': 'b', 'name': 'Bob'},
        ]},
        {'id': '3', 'label': 'Salad', 'votes': 0, 'voters': []},
      ],
      'closed': closed,
      'closed_at': closed ? 5 : null,
      'voters': 3,
      'my_choice': myChoice,
      'mine': mine,
    };

Json _message(Json? poll, {bool outgoing = false, String? deletedBy}) => {
      'id': 'm1', 'conversation_id': 'c1', 'sender_account_id': 'a', 'sender_name': 'Ana', 'outgoing': outgoing, 'kind': 'text',
      'text': '📊 Where do we eat?\n\n1. Pizza\n2. Soup\n3. Salad', 'status': 'delivered', 'sent_at': 1, 'received_at': 1,
      'deleted': deletedBy != null, 'forwarded': false, 'poll': poll, 'deleted_by': deletedBy,
    };

Widget _app(Message m) => UncontrolledProviderScope(
      container: container,
      child: MaterialApp(
        theme: buildTheme(ChatTokens.build(Direction.a, dark: false)),
        home: L10n(
          lang: 'en',
          child: Scaffold(body: SingleChildScrollView(child: PollCard(message: m, fg: Colors.black, meta: Colors.grey))),
        ),
      ),
    );

void main() {
  late List<(String, Json)> calls;

  setUp(() {
    calls = [];
    container = ProviderContainer();
    backend = Backend((cmd, raw) async {
      final req = Json.from(jsonDecode(raw) as Map);
      calls.add((cmd, req));
      return jsonEncode(_message(_poll(myChoice: List<String>.from(req['options'] as List? ?? const []))));
    }, const Stream.empty());
  });

  test('a message says when it is a poll, and who deleted it', () {
    final m = Message.fromJson(_message(_poll(multi: true, myChoice: ['1'])));
    expect(m.poll!.question, 'Where do we eat?');
    expect(m.poll!.options.map((o) => o.votes), [2, 1, 0]);
    expect(m.poll!.options.first.voters.map((v) => v.name), ['Ana', 'You']);
    expect((m.poll!.multi, m.poll!.voters), (true, 3));
    expect(m.poll!.myChoice, ['1']);
    expect(pollPercents(m.poll!), [67, 33, 0]);
    // Not a poll this app can show: the message stays text.
    expect(Message.fromJson(_message({'question': 'Q', 'options': [{'id': '1', 'label': 'A'}]})).poll, isNull);
    expect(Message.fromJson(_message(null)).poll, isNull);
    expect(Message.fromJson(_message(null, deletedBy: 'Ana')).deletedBy, 'Ana');
    expect(MessagePreview.fromJson({'id': 'm1', 'kind': 'text', 'text': 'Where?', 'poll': true}).poll, isTrue);
  });

  test('choices, drafts and group types', () {
    const order = ['1', '2', '3'];
    expect(toggleChoice([], '2', multi: false, order: order), ['2']);
    expect(toggleChoice(['2'], '2', multi: false, order: order), <String>[]);
    expect(toggleChoice(['3'], '1', multi: true, order: order), ['1', '3']);
    final d = pollDraft(' Q ', ['A', ' ', 'B '])!;
    expect(d.question, 'Q');
    expect(d.options, ['A', 'B']);
    expect(pollDraft('Q', ['A']), isNull);
    expect(pollDraft('Q', List.generate(13, (i) => 'o$i')), isNull);
    expect(groupTypeOf(onlyAdminsSend: false, onlyAdminsEdit: false), 'standard');
    expect(groupTypeOf(onlyAdminsSend: false, onlyAdminsEdit: true), 'controlled');
    expect(groupTypeOf(onlyAdminsSend: true, onlyAdminsEdit: true), 'announcements');
    expect(groupTypeOf(onlyAdminsSend: true, onlyAdminsEdit: false), 'custom');
    expect(presetRules('announcements'), (true, true));
  });

  testWidgets('a single choice is sent with one tap', (tester) async {
    await tester.pumpWidget(_app(Message.fromJson(_message(_poll()))));
    expect(find.text('Where do we eat?'), findsOneWidget);
    expect(find.text('Votes: 3'), findsOneWidget);
    expect(find.text('Close poll'), findsNothing, reason: 'only the author closes it');
    await tester.tap(find.byKey(const ValueKey('poll-option-2')));
    await tester.pump();
    expect(calls.single.$1, 'poll_vote');
    expect(calls.single.$2, {'message_id': 'm1', 'options': ['2']});
  });

  testWidgets('several choices are put together, then sent', (tester) async {
    await tester.pumpWidget(_app(Message.fromJson(_message(_poll(multi: true)))));
    await tester.tap(find.byKey(const ValueKey('poll-option-3')));
    await tester.tap(find.byKey(const ValueKey('poll-option-1')));
    await tester.pump();
    expect(calls, isEmpty);
    await tester.tap(find.byKey(const ValueKey('poll-send')));
    await tester.pump();
    expect(calls.single.$2, {'message_id': 'm1', 'options': ['1', '3']});
  });

  testWidgets('a closed poll takes no votes; the author sees no close button then', (tester) async {
    await tester.pumpWidget(_app(Message.fromJson(_message(_poll(closed: true, mine: true, myChoice: ['1']), outgoing: true))));
    expect(find.text('Closed'), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('poll-option-2')));
    await tester.pump();
    expect(calls, isEmpty);
    expect(find.byKey(const ValueKey('poll-close')), findsNothing);
    expect(find.byKey(const ValueKey('poll-withdraw')), findsNothing);
  });

  testWidgets('our vote can be withdrawn while the poll is open', (tester) async {
    await tester.pumpWidget(_app(Message.fromJson(_message(_poll(myChoice: ['1'])))));
    await tester.tap(find.byKey(const ValueKey('poll-withdraw')));
    await tester.pump();
    expect(calls.single.$2, {'message_id': 'm1', 'options': <String>[]});
  });
}
