// "Share to Dialog" (services/share_in.dart, features/chats/share_in_page.dart) and the bar
// shown while videos are shrunk (features/conversation/send_media.dart).

import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/features/chats/share_in_page.dart';
import 'package:chatapp/features/conversation/send_media.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/services/share_in.dart';
import 'package:chatapp/services/video_shrink.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';

Widget _app(Widget child) => UncontrolledProviderScope(
      container: container,
      child: MaterialApp(theme: buildTheme(ChatTokens.build(Direction.a, dark: false)), home: L10n(lang: 'en', child: child)),
    );

Conversation _conv(String id, String title, {bool blocked = false}) =>
    Conversation.fromJson({'id': id, 'kind': 'group', 'title': title, 'blocked': blocked, 'unread_count': 0});

void main() {
  test('what the native side copied', () {
    final got = readShared([
      {'name': 'a.jpg', 'path': '/none/1-a.jpg', 'mime': 'image/jpeg'},
      {'name': 'clip', 'path': '/none/2-clip', 'mime': 'video/mp4'},
      {'name': 'odd', 'path': '/none/3-odd', 'mime': '*/*'},
      {'name': 'gone.pdf'},
      {'name': 'huge.zip', 'tooBig': true},
      null,
    ]);
    expect(got.files.map((f) => f.mime), ['image/jpeg', 'video/mp4', 'application/octet-stream']);
    expect(got.unread, ['gone.pdf']);
    expect(got.tooBig, ['huge.zip']);
  });

  testWidgets('a shared text goes only to the chats picked', (tester) async {
    final sent = <(String, String)>[];
    container = ProviderContainer();
    backend = Backend((cmd, req) async {
      if (cmd == 'send_message') {
        final j = jsonDecode(req) as Map<String, dynamic>;
        final r = (j['req'] ?? j) as Map<String, dynamic>;
        sent.add(('${r['conversation_id']}', '${r['text']}'));
        return jsonEncode({'id': 'm${sent.length}', 'conversation_id': r['conversation_id'], 'text': r['text'], 'outgoing': true, 'kind': 'text', 'status': 'sending', 'sent_at': 1});
      }
      return 'null';
    }, const Stream.empty());
    for (final c in [_conv('a', 'Ana'), _conv('b', 'Book club'), _conv('c', 'Cristi'), _conv('x', 'Blocked', blocked: true)]) {
      store.upsertConversation(c);
    }
    await tester.pumpWidget(_app(Builder(
      builder: (context) => TextButton(
        onPressed: () => Navigator.of(context).push(MaterialPageRoute<void>(builder: (_) => const L10n(lang: 'en', child: ShareInPage(text: 'https://example.org')))),
        child: const Text('go'),
      ),
    )));
    await tester.tap(find.text('go'));
    await tester.pumpAndSettle();
    expect(find.text('Send to a chat'), findsOneWidget);
    expect(find.text('Blocked'), findsNothing);
    await tester.tap(find.text('Ana'));
    await tester.tap(find.text('Cristi'));
    await tester.pumpAndSettle();
    expect(sent, isEmpty);
    await tester.tap(find.text('Send (2)'));
    await tester.pumpAndSettle();
    expect(sent, [('a', 'https://example.org'), ('c', 'https://example.org')]);
    expect(find.byType(ShareInPage), findsNothing);
  });

  testWidgets('while shrinking: progress, cancel, send original', (tester) async {
    container = ProviderContainer();
    final job = ShrinkJob();
    await tester.pumpWidget(_app(Scaffold(body: ShrinkBar(job: job))));
    job.progress.value = .42;
    await tester.pump();
    expect(find.text('42%'), findsOneWidget);
    await tester.tap(find.text('Send original'));
    expect((job.original, job.cancelled), (true, false));
    await tester.tap(find.text('Cancel'));
    expect(job.cancelled, isTrue);
  });
}
