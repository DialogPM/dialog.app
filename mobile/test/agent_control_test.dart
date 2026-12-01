import 'dart:convert';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/features/conversation/composer.dart';
import 'package:chatapp/features/conversation/conversation_page.dart';
import 'package:chatapp/features/conversation/message_list.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/state/actions.dart';
import 'package:chatapp/state/events.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

Json _conv({List<Json> commands = const [], String kind = 'direct'}) => {
      'id': 'c1', 'kind': kind, 'title': 'Claude Code', 'peer_account_id': 'agent', 'is_admin': false, 'left': false,
      'unread_count': 0, 'archived': false, 'pinned': false, 'disappearing_seconds': 0, 'blocked': false, 'updated_at': 1,
      'commands': commands,
    };

TypingEvent _typing(bool typing, [String? status]) => TypingEvent.fromJson({
      'conversation_id': 'c1', 'account_id': 'agent', 'sender_name': 'Claude Code', 'typing': typing, 'status': ?status,
    });

Widget _app(Widget child) => UncontrolledProviderScope(
      container: container,
      child: MaterialApp(theme: buildTheme(ChatTokens.build(Direction.a, dark: false)), home: L10n(lang: 'en', child: child)),
    );

void main() {
  late List<(String, Json)> calls;

  Future<void> openChat(WidgetTester tester, Json conv) async {
    calls = [];
    container = ProviderContainer();
    backend = Backend((cmd, raw) async {
      final req = raw == 'null' ? <String, dynamic>{} : Json.from(jsonDecode(raw) as Map);
      calls.add((cmd, req));
      if (cmd == 'get_messages') return jsonEncode([]);
      if (cmd == 'send_message') {
        return jsonEncode({
          'id': 'm1', 'conversation_id': 'c1', 'sender_account_id': 'me', 'sender_name': 'Me', 'outgoing': true, 'kind': 'text',
          'text': req['text'], 'status': 'sent', 'sent_at': 1, 'received_at': 1, 'deleted': false, 'forwarded': false,
        });
      }
      return 'null';
    }, const Stream.empty());
    store.upsertConversation(Conversation.fromJson(conv));
    await tester.pumpWidget(_app(const ConversationPage(conversationId: 'c1')));
    prepareConversation('c1');
    await tester.pump(const Duration(milliseconds: 300));
  }

  Future<void> close(WidgetTester tester) async {
    await tester.pumpWidget(Container());
    await tester.pump(const Duration(seconds: 10));
  }

  test('typing status and agent commands parse', () {
    expect(_typing(true).status, isNull);
    expect(_typing(true, ' Bash: npm test ').status, 'Bash: npm test');
    expect(_typing(true, '').status, '');
    final c = Conversation.fromJson(_conv(commands: [
      {'command': 'stop', 'description': 'Stop the running turn'},
      {'command': '', 'description': 'no name'},
    ]));
    expect(c.commands.single.command, 'stop');
    // An older core leaves the field out; a group never has agent commands.
    expect(Conversation.fromJson(Map.of(_conv())..remove('commands')).commands, isEmpty);
    expect(Conversation.fromJson(_conv(kind: 'group', commands: [{'command': 'stop', 'description': ''}])).commands, isEmpty);
  });

  testWidgets('the working status is the last row of the messages and Stop asks the agent to stop', (tester) async {
    await openChat(tester, _conv());
    expect(find.byKey(const ValueKey('agent-status')), findsNothing);

    // A person typing: the usual "typing…" in the header and in the list, no status row.
    handleTyping(_typing(true));
    await tester.pump();
    expect(find.text('typing…'), findsNWidgets(2));
    expect(find.byKey(const ValueKey('agent-status')), findsNothing);

    handleTyping(_typing(true, 'Bash: npm test'));
    await tester.pump();
    expect(find.byKey(const ValueKey('agent-status')), findsOneWidget);
    // In the message list, where the agent's next message will come; nothing over the composer.
    expect(find.descendant(of: find.byType(MessageList), matching: find.byKey(const ValueKey('agent-status'))), findsOneWidget);
    expect(find.descendant(of: find.byType(MessageList), matching: find.byKey(const ValueKey('agent-stop'))), findsOneWidget);
    expect(find.descendant(of: find.byType(Composer), matching: find.byKey(const ValueKey('agent-status'))), findsNothing);
    final rowHeight = tester.getSize(find.byKey(const ValueKey('agent-status'))).height;
    expect(tester.getSize(find.byKey(const ValueKey('agent-stop'))).height, greaterThanOrEqualTo(40));
    expect(tester.getBottomLeft(find.byKey(const ValueKey('agent-status'))).dy, lessThanOrEqualTo(tester.getTopLeft(find.byType(Composer)).dy));
    expect(find.text('Bash: npm test'), findsOneWidget);
    // The header keeps its "typing…"; the list's bubble gives way to the status row.
    expect(find.text('typing…'), findsOneWidget);
    handleTyping(_typing(true, 'Edit: src/auth.ts'));
    await tester.pump();
    expect(find.text('Edit: src/auth.ts'), findsOneWidget);
    // A longer status: one line, the same height (the list does not jump).
    handleTyping(_typing(true, 'Bash: ${'npm run test -- --watch=false ' * 6}'));
    await tester.pump();
    expect(tester.getSize(find.byKey(const ValueKey('agent-status'))).height, rowHeight);
    handleTyping(_typing(true, ''));
    await tester.pump();
    expect(find.text('Working…'), findsOneWidget);

    // Stop: sent once, then busy until the row goes away or 5 s pass.
    await tester.tap(find.byKey(const ValueKey('agent-stop')));
    await tester.pump();
    await tester.tap(find.byKey(const ValueKey('agent-stop')));
    await tester.pump();
    expect(calls.where((c) => c.$1 == 'agent_stop').map((c) => c.$2), [
      {'conversation_id': 'c1'},
    ]);
    await tester.pump(const Duration(seconds: 3));
    handleTyping(_typing(true, 'Still working'));
    await tester.pump(const Duration(milliseconds: 2100));
    await tester.tap(find.byKey(const ValueKey('agent-stop')));
    await tester.pump();
    expect(calls.where((c) => c.$1 == 'agent_stop').length, 2);

    // Typing stops: the row goes away.
    handleTyping(_typing(false));
    await tester.pump();
    expect(find.byKey(const ValueKey('agent-status')), findsNothing);

    // Or it lapses when the agent stops repeating it.
    handleTyping(_typing(true, 'Thinking'));
    await tester.pump();
    expect(find.text('Thinking'), findsOneWidget);
    await tester.pump(const Duration(seconds: 9));
    expect(find.byKey(const ValueKey('agent-status')), findsNothing);
    await close(tester);
  });

  testWidgets('"/" opens the agent\'s commands and a choice is sent as text', (tester) async {
    await openChat(tester, _conv(commands: [
      {'command': 'stop', 'description': 'Stop the running turn'},
      {'command': 'status', 'description': 'What is running'},
      {'command': 'new', 'description': 'Start clean'},
    ]));
    final input = find.byType(TextField);
    await tester.enterText(input, '/');
    await tester.pump();
    expect(find.byKey(const ValueKey('agent-commands')), findsOneWidget);
    expect(find.text('/new'), findsOneWidget);
    await tester.enterText(input, '/st');
    await tester.pump();
    expect(find.text('/new'), findsNothing);
    expect(find.text('/stop'), findsOneWidget);
    expect(find.text('/status'), findsOneWidget);
    // Past the command name: the menu closes.
    await tester.enterText(input, '/stop now');
    await tester.pump();
    expect(find.byKey(const ValueKey('agent-commands')), findsNothing);
    await tester.enterText(input, '/sto');
    await tester.pump();
    await tester.tap(find.byKey(const ValueKey('agent-command-stop')));
    await tester.pump();
    expect(calls.where((c) => c.$1 == 'send_message').single.$2['text'], '/stop');
    expect(find.byKey(const ValueKey('agent-commands')), findsNothing);
    await close(tester);
  });

  testWidgets('without announced commands "/" is ordinary text', (tester) async {
    await openChat(tester, _conv());
    await tester.enterText(find.byType(TextField), '/');
    await tester.pump();
    expect(find.byKey(const ValueKey('agent-commands')), findsNothing);
    await close(tester);
  });
}
