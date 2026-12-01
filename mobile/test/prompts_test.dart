import 'dart:convert';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/features/prompts/prompt_card.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

Json _message(Json prompt, {bool outgoing = false}) => {
      'id': 'm1', 'conversation_id': 'c1', 'sender_account_id': 'agent', 'sender_name': 'Agent', 'outgoing': outgoing, 'kind': 'text',
      'text': 'Deploy?\n\n[Approve / Deny]', 'status': 'delivered', 'sent_at': 1, 'received_at': 1, 'deleted': false, 'forwarded': false,
      'prompt': prompt,
    };

Json _prompt(String kind, {List<Json> options = const [], bool allowText = false, String state = 'open', Json? answer, int? expiresAt}) =>
    {'kind': kind, 'text': 'Deploy to production?', 'options': options, 'allow_text': allowText, 'expires_at': expiresAt, 'state': state, 'answer': answer};

const _confirm = [
  {'id': 'approve', 'label': ''},
  {'id': 'deny', 'label': ''},
];

Widget _app(Message m) => UncontrolledProviderScope(
      container: container,
      child: MaterialApp(
        theme: buildTheme(ChatTokens.build(Direction.a, dark: false)),
        home: L10n(
          lang: 'en',
          child: Scaffold(body: SingleChildScrollView(child: PromptCard(message: m, fg: Colors.black, meta: Colors.grey))),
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
      final answered = _prompt('confirm', options: _confirm, state: 'answered', answer: {'options': req['options'], 'text': req['text'], 'at': 5});
      return jsonEncode(_message(answered));
    }, const Stream.empty());
  });

  test('a message says when it is a request', () {
    final m = Message.fromJson(_message(_prompt('single', options: [
      {'id': 'a', 'label': 'Red'},
      {'id': '', 'label': 'no id'},
    ], expiresAt: 100)));
    expect(m.prompt!.kind, 'single');
    expect(m.prompt!.options.map((o) => o.label), ['Red']);
    expect(m.prompt!.stateAt(50), 'open');
    expect(m.prompt!.stateAt(100), 'expired');
    // What this app cannot show stays an ordinary text message.
    expect(Message.fromJson(_message(_prompt('poll'))).prompt, isNull);
    expect(Message.fromJson(Map.of(_message(_prompt('confirm')))..remove('prompt')).prompt, isNull);
    final answered = Message.fromJson(_message(_prompt('confirm', options: _confirm, state: 'answered', answer: {'options': ['deny'], 'text': 'no', 'at': 9}, expiresAt: 1)));
    expect(answered.prompt!.stateAt(50), 'answered');
    expect(answered.prompt!.answer!.options, ['deny']);
    expect(MessagePreview.fromJson({'id': 'm1', 'kind': 'text', 'text': 'Deploy?', 'prompt': 'open'}).prompt, 'open');
  });

  testWidgets('approve / deny answers with one tap', (tester) async {
    await tester.pumpWidget(_app(Message.fromJson(_message(_prompt('confirm', options: _confirm)))));
    expect(find.text('Deploy to production?'), findsOneWidget);
    expect(find.text('Approve'), findsOneWidget);
    expect(find.text('Deny'), findsOneWidget);
    expect(find.text("The answer can't be changed."), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('prompt-option-approve')));
    await tester.pump();
    expect(calls.single.$1, 'prompt_answer');
    expect(calls.single.$2, {'message_id': 'm1', 'options': ['approve'], 'text': null});
  });

  testWidgets('a list is chosen from and then sent, with a note', (tester) async {
    final options = [
      {'id': 'eu', 'label': 'Europe'},
      {'id': 'us', 'label': 'America'},
    ];
    await tester.pumpWidget(_app(Message.fromJson(_message(_prompt('multi', options: options, allowText: true)))));
    // Nothing chosen: nothing to send.
    await tester.tap(find.byKey(const ValueKey('prompt-send')));
    await tester.pump();
    expect(calls, isEmpty);
    await tester.tap(find.byKey(const ValueKey('prompt-option-us')));
    await tester.tap(find.byKey(const ValueKey('prompt-option-eu')));
    await tester.enterText(find.byKey(const ValueKey('prompt-text')), ' not Asia ');
    await tester.pump();
    await tester.tap(find.byKey(const ValueKey('prompt-send')));
    await tester.pump();
    expect(calls.single.$2, {'message_id': 'm1', 'options': ['us', 'eu'], 'text': 'not Asia'});
  });

  testWidgets('one choice replaces the other', (tester) async {
    final options = [
      {'id': 'a', 'label': 'Small'},
      {'id': 'b', 'label': 'Large'},
    ];
    await tester.pumpWidget(_app(Message.fromJson(_message(_prompt('single', options: options)))));
    expect(find.byKey(const ValueKey('prompt-text')), findsNothing);
    await tester.tap(find.byKey(const ValueKey('prompt-option-a')));
    await tester.tap(find.byKey(const ValueKey('prompt-option-b')));
    await tester.pump();
    await tester.tap(find.byKey(const ValueKey('prompt-send')));
    await tester.pump();
    expect(calls.single.$2['options'], ['b']);
  });

  testWidgets('a closed request shows what happened and takes no answer', (tester) async {
    final answered = _prompt('confirm', options: [
      {'id': 'approve', 'label': 'Pay'},
      {'id': 'deny', 'label': 'Do not pay'},
    ], state: 'answered', answer: {'options': ['approve'], 'text': 'go ahead', 'at': 5});
    await tester.pumpWidget(_app(Message.fromJson(_message(answered))));
    expect(find.text('You answered'), findsOneWidget);
    expect(find.text('Pay'), findsOneWidget);
    expect(find.text('go ahead'), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('prompt-option-deny')), warnIfMissed: false);
    await tester.pump();
    expect(calls, isEmpty);

    for (final (state, label) in [('cancelled', 'Cancelled'), ('expired', 'Expired')]) {
      await tester.pumpWidget(_app(Message.fromJson(_message(_prompt('confirm', options: _confirm, state: state)))));
      expect(find.text(label), findsOneWidget);
      expect(find.text("The answer can't be changed."), findsNothing);
      await tester.tap(find.byKey(const ValueKey('prompt-option-approve')), warnIfMissed: false);
      await tester.pump();
      expect(calls, isEmpty);
    }
    // Open on the server's word but past its deadline: expired here too.
    await tester.pumpWidget(_app(Message.fromJson(_message(_prompt('confirm', options: _confirm, expiresAt: 1000)))));
    expect(find.text('Expired'), findsOneWidget);
    // Our own request (the agent's side): nothing to press.
    await tester.pumpWidget(_app(Message.fromJson(_message(_prompt('confirm', options: _confirm), outgoing: true))));
    expect(find.text('Waiting for an answer'), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('prompt-option-approve')), warnIfMissed: false);
    await tester.pump();
    expect(calls, isEmpty);
  });

  const always = [
    {'id': 'approve', 'label': ''},
    {'id': 'always', 'label': ''},
    {'id': 'deny', 'label': ''},
  ];

  /// The card inside a bubble as wide as on a phone of [phone] logical pixels (the message list
  /// pads 12 on each side, a bubble is at most 84% of that, minus its own padding).
  Widget narrow(Message m, double phone) => UncontrolledProviderScope(
        container: container,
        child: MaterialApp(
          theme: buildTheme(ChatTokens.build(Direction.a, dark: false)),
          home: L10n(
            lang: 'en',
            child: Scaffold(
              body: Center(
                child: SizedBox(
                  width: (phone - 24) * .84 - 20,
                  child: SingleChildScrollView(child: PromptCard(message: m, fg: Colors.black, meta: Colors.grey)),
                ),
              ),
            ),
          ),
        ),
      );

  testWidgets('"Always approve" is a third button that fits a narrow phone', (tester) async {
    tester.view.physicalSize = const Size(320, 640);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    // Listed in any order by the sender: shown approve, always, deny.
    final m = Message.fromJson(_message(_prompt('confirm', options: [always[2], always[0], always[1]])));
    for (final phone in [320.0, 390.0]) {
      await tester.pumpWidget(narrow(m, phone));
      expect(tester.takeException(), isNull);
      expect(find.text('Approve'), findsOneWidget);
      expect(find.text('Always approve'), findsOneWidget);
      expect(find.text('Deny'), findsOneWidget);
      final approve = tester.getTopLeft(find.byKey(const ValueKey('prompt-option-approve')));
      final alwaysAt = tester.getTopLeft(find.byKey(const ValueKey('prompt-option-always')));
      final deny = tester.getTopLeft(find.byKey(const ValueKey('prompt-option-deny')));
      expect(deny.dy, greaterThan(alwaysAt.dy - 1));
      expect(deny.dy, greaterThan(approve.dy));
      if (phone == 390) {
        // Room for two: approve and always share the first row, deny below.
        expect(alwaysAt.dy, approve.dy);
        expect(alwaysAt.dx, greaterThan(approve.dx));
      } else {
        // Too narrow: all three stacked.
        expect(alwaysAt.dy, greaterThan(approve.dy));
      }
    }
    await tester.tap(find.byKey(const ValueKey('prompt-option-always')));
    await tester.pump();
    expect(calls.single.$1, 'prompt_answer');
    expect(calls.single.$2, {'message_id': 'm1', 'options': ['always'], 'text': null});
  });

  testWidgets('an answered or closed "always" request takes no answer', (tester) async {
    await tester.pumpWidget(_app(Message.fromJson(_message(_prompt('confirm', options: always, state: 'answered', answer: {'options': ['always'], 'at': 5})))));
    expect(find.text('You answered'), findsOneWidget);
    expect(find.text('Always approve'), findsOneWidget);
    for (final key in ['approve', 'always', 'deny']) {
      await tester.tap(find.byKey(ValueKey('prompt-option-$key')), warnIfMissed: false);
    }
    await tester.pump();
    for (final (state, label) in [('cancelled', 'Cancelled'), ('expired', 'Expired')]) {
      await tester.pumpWidget(_app(Message.fromJson(_message(_prompt('confirm', options: always, state: state)))));
      expect(find.text(label), findsOneWidget);
      await tester.tap(find.byKey(const ValueKey('prompt-option-always')), warnIfMissed: false);
      await tester.pump();
    }
    expect(calls, isEmpty);
    expect(promptOptionLabel(const PromptOption(id: 'always', label: '')), 'Always approve');
  });

  test('one line for the chat list and notifications', () {
    expect(promptOptionLabel(const PromptOption(id: 'eu', label: 'Europe')), 'Europe');
    expect(promptPreview(null), isNotEmpty);
    expect(promptPreview('Pay?\n200 lei'), endsWith(': Pay? 200 lei'));
  });
}
