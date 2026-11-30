import 'dart:convert';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/features/chats/chat_list.dart';
import 'package:chatapp/features/conversation/assistant.dart';
import 'package:chatapp/features/conversation/composer.dart';
import 'package:chatapp/features/conversation/message_bubble.dart';
import 'package:chatapp/features/conversation/message_list.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';
import 'package:chatapp/util/format.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

Json _conv({bool peerAssistant = false, String? mode, String kind = 'direct'}) => {
      'id': 'c1', 'kind': kind, 'title': 'Green Florist', 'peer_account_id': kind == 'direct' ? 'a1' : null,
      'is_admin': false, 'left': false, 'unread_count': 0, 'archived': false, 'pinned': false,
      'disappearing_seconds': 0, 'blocked': false, 'updated_at': 1, 'accepted': true,
      'peer_assistant': peerAssistant, 'assistant_mode': mode,
    };

Json _msg(String id, {bool outgoing = false, String? assistant, String text = 'Hello', int at = 1, bool wantsHuman = false}) => {
      'id': id, 'conversation_id': 'c1', 'sender_account_id': outgoing ? 'me' : 'a1',
      'sender_name': outgoing ? 'You' : 'Green Florist', 'outgoing': outgoing, 'kind': 'text', 'text': text,
      'status': 'delivered', 'sent_at': at, 'received_at': at, 'deleted': false, 'forwarded': false,
      'assistant': assistant, if (wantsHuman) 'wants_human': true,
    };

Widget _app(Widget child, {String lang = 'en', bool dark = false}) => UncontrolledProviderScope(
      container: container,
      child: MaterialApp(theme: buildTheme(ChatTokens.build(Direction.a, dark: dark)), home: L10n(lang: lang, child: Scaffold(body: child))),
    );

Widget _row(String id, {bool first = true}) =>
    MessageRow(id: id, first: first, group: false, selecting: false, selected: false, highlighted: false);

/// Background color of the bubble that holds [text].
Color? _bubbleColor(WidgetTester tester, String text) {
  final box = tester.widgetList<Container>(find.ancestor(of: find.text(text), matching: find.byType(Container))).firstWhere(
        (c) => c.decoration is BoxDecoration && (c.decoration as BoxDecoration).borderRadius != null && (c.decoration as BoxDecoration).color != null,
      );
  return (box.decoration as BoxDecoration).color;
}

void main() {
  group('assistant models', () {
    test('message: assistant label and wants_human, absent in older payloads', () {
      final r = Message.fromJson(_msg('m1', assistant: 'reply'));
      expect(r.assistant, 'reply');
      expect(r.isAssistantReply, isTrue);
      expect(r.isAssistantNotice, isFalse);
      expect(Message.fromJson(_msg('m2', assistant: 'notice')).isAssistantNotice, isTrue);
      final old = Message.fromJson({'id': 'm3', 'kind': 'text', 'text': 'x'});
      expect(old.assistant, isNull);
      expect(old.wantsHuman, isFalse);
      // Unknown labels are ignored.
      expect(Message.fromJson(_msg('m4', assistant: 'robot')).assistant, isNull);
      expect(Message.fromJson(_msg('m5', outgoing: true, wantsHuman: true)).wantsHuman, isTrue);
    });

    test('conversation: assistant_mode and peer_assistant, absent in older payloads', () {
      final c = Conversation.fromJson(_conv(peerAssistant: true, mode: 'escalated'));
      expect(c.peerAssistant, isTrue);
      expect(c.assistantMode, 'escalated');
      final old = Conversation.fromJson({'id': 'c2'});
      expect(old.peerAssistant, isFalse);
      expect(old.assistantMode, isNull);
      expect(Conversation.fromJson(_conv(mode: 'whatever')).assistantMode, isNull);
      // Groups never have an assistant.
      expect(Conversation.fromJson(_conv(peerAssistant: true, kind: 'group')).peerAssistant, isFalse);
    });

    test('assistant system events have localized lines, unknown ones none', () {
      SystemEvent ev(String type, [String? value]) => SystemEvent(type: type, targetNames: const [], value: value);
      expect(systemText(ev('assistant_started', 'off_hours'), 'ro'), 'Asistentul a preluat conversația (în afara programului)');
      expect(systemText(ev('assistant_started', 'always'), 'en'), 'The assistant took over the conversation');
      expect(systemText(ev('assistant_escalated', 'Payment question'), 'en'), 'The assistant asked for help · Payment question');
      expect(systemText(ev('assistant_escalated'), 'en'), 'The assistant asked for help');
      expect(systemText(ev('assistant_taken_over'), 'ro'), 'Ai preluat conversația');
      expect(systemText(ev('assistant_handed_back'), 'ro'), 'Ai predat conversația asistentului');
      expect(systemText(ev('something_new'), 'en'), '');
    });

    test('asked for a person until a person writes', () {
      final ms = {
        for (final m in [
          Message.fromJson(_msg('a', assistant: 'reply', at: 1)),
          Message.fromJson(_msg('b', outgoing: true, wantsHuman: true, at: 2)),
          Message.fromJson(_msg('c', assistant: 'reply', at: 3)),
          Message.fromJson(_msg('d', at: 4)),
        ])
          m.id: m,
      };
      expect(askedForHuman(['a'], ms), isFalse);
      expect(askedForHuman(['a', 'b'], ms), isTrue);
      expect(askedForHuman(['a', 'b', 'c'], ms), isTrue);
      expect(askedForHuman(['a', 'b', 'c', 'd'], ms), isFalse);
    });
  });

  group('recipient side', () {
    setUp(() {
      container = ProviderContainer();
      backend = Backend((cmd, req) async => 'null', const Stream.empty());
      store.upsertConversation(Conversation.fromJson(_conv(peerAssistant: true)));
    });

    testWidgets('an incoming assistant reply is a labelled purple bubble', (tester) async {
      store.upsertMessage(Message.fromJson(_msg('m1', assistant: 'reply', text: 'We have peonies.')));
      await tester.pumpWidget(_app(_row('m1')));
      expect(find.text('Virtual assistant'), findsOneWidget);
      final t = ChatTokens.build(Direction.a, dark: false);
      expect(_bubbleColor(tester, 'We have peonies.'), t.ai);
      // Not the first of the run: no second label.
      await tester.pumpWidget(_app(_row('m1', first: false)));
      expect(find.text('Virtual assistant'), findsNothing);
      // A person's message: no label, ordinary bubble.
      store.upsertMessage(Message.fromJson(_msg('m2', text: 'Ana here')));
      await tester.pumpWidget(_app(_row('m2')));
      expect(find.text('Virtual assistant'), findsNothing);
      expect(_bubbleColor(tester, 'Ana here'), t.bubbleIn);
    });

    testWidgets('the label goes on the first bubble of each assistant run', (tester) async {
      store.addMessagePage('c1', [
        Message.fromJson(_msg('m1', text: 'Person', at: 1)),
        Message.fromJson(_msg('m2', assistant: 'reply', text: 'AI one', at: 2)),
        Message.fromJson(_msg('m3', assistant: 'reply', text: 'AI two', at: 3)),
      ], false);
      await tester.pumpWidget(_app(const MessageList(conversationId: 'c1', group: false)));
      await tester.pump();
      expect(find.text('Virtual assistant'), findsOneWidget);
      final label = tester.getTopLeft(find.text('Virtual assistant')).dy;
      expect(label, lessThan(tester.getTopLeft(find.text('AI one')).dy));
      expect(label, greaterThan(tester.getTopLeft(find.text('Person')).dy));
    });

    testWidgets('a notice is a localized system note, not its body', (tester) async {
      store.upsertMessage(Message.fromJson(_msg('n1', assistant: 'notice', text: 'BODY FROM SETTINGS')));
      await tester.pumpWidget(_app(_row('n1'), lang: 'ro'));
      expect(find.textContaining('BODY FROM SETTINGS'), findsNothing);
      final text = tester.widget<Text>(find.textContaining('Vorbești cu asistentul virtual')).data!;
      expect(text.replaceAll(RegExp('[\\u2068\\u2069]'), ''),
          'Vorbești cu asistentul virtual al lui Green Florist. Mesajele tale sunt prelucrate de un serviciu AI. Poți cere oricând să vorbești cu Green Florist.');
      expect(find.text('Asistent virtual'), findsNothing);
    });

    testWidgets('the chip shows only while the peer assistant answers and sends wants_human', (tester) async {
      final calls = <(String, Json)>[];
      backend = Backend((cmd, reqJson) async {
        final req = (jsonDecode(reqJson) as Map<String, dynamic>?) ?? {};
        calls.add((cmd, req));
        if (cmd == 'send_message') return jsonEncode(_msg('s1', outgoing: true, text: req['text'] as String, at: 9, wantsHuman: req['wants_human'] == true));
        return 'null';
      }, const Stream.empty());
      final plain = Conversation.fromJson(_conv());
      await tester.pumpWidget(_app(Column(children: [const Spacer(), Composer(conv: plain)])));
      expect(find.byKey(const ValueKey('assistant-human-chip')), findsNothing);

      final conv = Conversation.fromJson(_conv(peerAssistant: true));
      store.addMessagePage('c1', [Message.fromJson(_msg('m1', assistant: 'reply'))], false);
      await tester.pumpWidget(_app(Column(children: [const Spacer(), Composer(key: const ValueKey('c'), conv: conv)])));
      expect(find.byKey(const ValueKey('assistant-human-chip')), findsOneWidget);
      expect(find.text('I want to talk to a person'), findsOneWidget);
      await tester.tap(find.byKey(const ValueKey('assistant-human-chip')));
      await tester.pump(const Duration(milliseconds: 50));
      final send = calls.where((c) => c.$1 == 'send_message').single.$2;
      expect(send['wants_human'], isTrue);
      expect(send['text'], 'I want to talk to a person');
      expect(send['conversation_id'], 'c1');
      // Asked: hidden until a person writes.
      await tester.pump();
      expect(find.byKey(const ValueKey('assistant-human-chip')), findsNothing);
      await tester.pumpWidget(Container());
      await tester.pump(const Duration(seconds: 1));
    });

    test('an ordinary message does not carry wants_human', () async {
      final calls = <Json>[];
      backend = Backend((cmd, reqJson) async {
        calls.add(jsonDecode(reqJson) as Json);
        return jsonEncode(_msg('s1', outgoing: true));
      }, const Stream.empty());
      await backend.sendMessage(conversationId: 'c1', text: 'hi');
      expect(calls.single.containsKey('wants_human'), isFalse);
    });
  });

  group('owner side', () {
    setUp(() {
      container = ProviderContainer();
      backend = Backend((cmd, req) async => 'null', const Stream.empty());
      store.upsertConversation(Conversation.fromJson(_conv()));
    });

    testWidgets('our assistant reply is labelled on the right, its notice a short note', (tester) async {
      store.upsertMessage(Message.fromJson(_msg('o1', outgoing: true, assistant: 'reply', text: 'Delivery tomorrow.')));
      store.upsertMessage(Message.fromJson(_msg('o2', outgoing: true, assistant: 'notice', text: 'NOTICE BODY')));
      await tester.pumpWidget(_app(_row('o1')));
      expect(find.text('Virtual assistant'), findsOneWidget);
      // Right-aligned with the outgoing bubble.
      expect(tester.getTopRight(find.byKey(const ValueKey('assistant-label'))).dx, 800);
      expect(tester.getTopLeft(find.byKey(const ValueKey('assistant-label'))).dx, greaterThan(400));
      expect(_bubbleColor(tester, 'Delivery tomorrow.'), ChatTokens.build(Direction.a, dark: false).ai);
      await tester.pumpWidget(_app(_row('o2'), lang: 'ro'));
      expect(find.text('Asistentul tău virtual s-a prezentat.'), findsOneWidget);
      expect(find.textContaining('NOTICE BODY'), findsNothing);
    });

    testWidgets('assistant events render as notes, unknown events as nothing', (tester) async {
      Json sys(String id, String type, [String? value]) => {
            ..._msg(id), 'kind': 'system', 'text': null,
            'system': {'type': type, 'target_names': <String>[], 'value': value},
          };
      store.upsertMessage(Message.fromJson(sys('e1', 'assistant_escalated', 'Refund request')));
      store.upsertMessage(Message.fromJson(sys('e2', 'brand_new_event')));
      await tester.pumpWidget(_app(_row('e1')));
      expect(find.text('The assistant asked for help · Refund request'), findsOneWidget);
      await tester.pumpWidget(_app(_row('e2')));
      expect(find.byType(SysNote), findsNothing);
      expect(find.byType(Text), findsNothing);
    });

    testWidgets('chat list pill follows assistant_mode', (tester) async {
      for (final (mode, label) in [('ai', 'Asistent'), ('escalated', 'Necesită tine'), ('human', 'Tu răspunzi')]) {
        final conv = Conversation.fromJson(_conv(mode: mode));
        store.upsertConversation(conv);
        await tester.pumpWidget(_app(ChatListItem(conv: conv), lang: 'ro'));
        expect(find.byKey(ValueKey('assistant-pill-$mode')), findsOneWidget);
        expect(find.text(label), findsOneWidget);
      }
      final none = Conversation.fromJson(_conv());
      store.upsertConversation(none);
      await tester.pumpWidget(_app(ChatListItem(conv: none)));
      expect(find.byKey(const ValueKey('assistant-pill-ai')), findsNothing);
    });

    test('dark theme has its own assistant colors', () {
      final l = ChatTokens.build(Direction.b, dark: false), d = ChatTokens.build(Direction.b, dark: true);
      expect(l.ai, const Color(0xFFEFEEFE));
      expect(d.ai, const Color(0xFF262339));
      expect(d.aiInk, isNot(l.aiInk));
    });
  });
}
