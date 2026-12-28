import 'dart:convert';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/features/chats/chat_list.dart';
import 'package:chatapp/features/conversation/conversation_page.dart';
import 'package:chatapp/features/conversation/scheduled.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/state/actions.dart' show isPrivateReply;
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

Json _conv(Map<String, Object?> extra) => {
      'id': 'c1', 'kind': 'direct', 'title': 'Note to Self', 'peer_account_id': 'acc-me', 'is_admin': false, 'left': false,
      'unread_count': 0, 'archived': false, 'pinned': false, 'disappearing_seconds': 0, 'blocked': false, 'updated_at': 1,
      ...extra,
    };

void main() {
  test('a private reply (quoting a message of another chat) cannot be sent later', () {
    final quoted = Message.fromJson({'id': 'm1', 'conversation_id': 'group-conv', 'kind': 'text', 'text': 'hi'});
    expect(isPrivateReply(quoted, 'direct-conv'), isTrue);
    expect(isPrivateReply(quoted, 'group-conv'), isFalse);
    expect(isPrivateReply(null, 'direct-conv'), isFalse);
  });

  test('Note to Self is shown in the app language; scheduled messages parse', () {
    final c = Conversation.fromJson(_conv({'note_to_self': true, 'scheduled_count': 2}));
    expect(c.noteToSelf, isTrue);
    expect(c.scheduledCount, 2);
    expect(c.title, tr('noteToSelf.title'));
    // A group never is one, whatever the payload says.
    expect(Conversation.fromJson(_conv({'kind': 'group', 'note_to_self': true})).noteToSelf, isFalse);
    // An ordinary chat keeps the core's title.
    expect(Conversation.fromJson(_conv({'title': 'Ana'})).title, 'Ana');

    final s = ScheduledMessage.fromJson({
      'id': 's1', 'conversation_id': 'c1', 'send_at': 1000, 'text': 'hi', 'error': null,
      'attachments': [{'kind': 'image', 'file_name': 'a.jpg', 'mime': 'image/jpeg', 'size': 3}],
    });
    expect((s.sendAt, s.text, s.attachments.single.fileName, s.error), (1000, 'hi', 'a.jpg', null));
    expect(matchesNoteToSelf('note', 'Notițe personale'), isTrue);
    expect(matchesNoteToSelf('noti', 'Notițe personale'), isTrue);
    expect(matchesNoteToSelf('ana', 'Notițe personale'), isFalse);
    expect(matchesNoteToSelf('', 'Notițe personale'), isFalse);
  });

  testWidgets('Note to Self: no call buttons, its own subtitle; the scheduled bar lists them', (tester) async {
    container = ProviderContainer();
    final calls = <String>[];
    backend = Backend((cmd, req) async {
      calls.add(cmd);
      if (cmd == 'list_scheduled_messages') {
        return jsonEncode([
          {'id': 's1', 'conversation_id': 'c1', 'send_at': DateTime(2030, 1, 2, 8).millisecondsSinceEpoch, 'text': 'buy bread', 'attachments': []},
        ]);
      }
      if (cmd == 'get_messages' || cmd.startsWith('list_') || cmd.endsWith('_messages')) return jsonEncode([]);
      return 'null';
    }, const Stream.empty());
    final conv = Conversation.fromJson(_conv({'note_to_self': true, 'scheduled_count': 1}));
    store.upsertConversation(conv);
    Widget app(Widget child) => UncontrolledProviderScope(
          container: container,
          child: MaterialApp(theme: buildTheme(ChatTokens.build(Direction.a, dark: false)), home: L10n(lang: 'en', child: child)),
        );
    await tester.pumpWidget(app(ConversationPage(conversationId: conv.id)));
    await tester.pump(const Duration(milliseconds: 300));
    expect(find.text('Note to Self'), findsWidgets);
    expect(find.text(translate('en', 'noteToSelf.hint')), findsOneWidget);
    expect(find.byTooltip(translate('en', 'call.start')), findsNothing);
    expect(find.byType(ScheduledBar), findsOneWidget);
    expect(find.text('Scheduled messages (1)'), findsOneWidget);

    await tester.tap(find.byType(ScheduledBar));
    await tester.pumpAndSettle();
    expect(calls, contains('list_scheduled_messages'));
    expect(find.text('buy bread'), findsOneWidget);
    expect(find.textContaining(translate('en', 'mobile.scheduledHint')), findsOneWidget);
    await tester.pumpWidget(Container());
    await tester.pump(const Duration(seconds: 2));
  });
}
