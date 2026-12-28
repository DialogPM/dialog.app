// Chat backgrounds (state/chat_background.dart, features/conversation/chat_backdrop.dart).

import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/features/conversation/chat_backdrop.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/state/chat_background.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';

void main() {
  final kv = <String, String>{};

  setUp(() {
    kv.clear();
    resetChatBackgrounds();
    container = ProviderContainer();
    backend = Backend((cmd, req) async {
      final j = jsonDecode(req) as Map<String, dynamic>;
      final r = (j['req'] ?? j) as Map<String, dynamic>;
      if (cmd == 'local_ui_get') return jsonEncode(kv[r['key']]);
      if (cmd == 'local_ui_set') {
        final v = r['value'] as String?;
        v == null ? kv.remove(r['key']) : kv['${r['key']}'] = v;
      }
      return 'null';
    }, const Stream.empty());
  });

  test('one for all chats, another for a chat, and back; kept in the encrypted database', () async {
    await setChatBackground(null, const ChatBackground('sky'));
    await setChatBackground('c1', const ChatBackground('dusk'));
    expect(chatBackgrounds.value.of('c1').id, 'dusk');
    expect(chatBackgrounds.value.of('c2').id, 'sky');
    // A chat can have none where the others have one.
    await setChatBackground('c1', ChatBackground.none);
    expect(chatBackgrounds.value.of('c1').id, 'none');
    resetChatBackgrounds();
    expect(chatBackgrounds.value.of('c2').id, 'none');
    await loadChatBackgrounds();
    expect(chatBackgrounds.value.of('c1').id, 'none');
    expect(chatBackgrounds.value.of('c2').id, 'sky');
    await setChatBackground('c1', null);
    expect(chatBackgrounds.value.of('c1').id, 'sky');
  });

  test('an own photo is dropped from the database when it is no longer used', () async {
    await setOwnBackground('c1', [1, 2, 3]);
    expect(kv['chat_background_photo:c1'], base64Encode([1, 2, 3]));
    await setChatBackground('c1', chatBackgrounds.value.of('c1').copyWith(blur: .5));
    expect(kv, contains('chat_background_photo:c1'));
    expect(chatBackgrounds.value.of('c1').blur, .5);
    await setChatBackground('c1', const ChatBackground('mint'));
    expect(kv, isNot(contains('chat_background_photo:c1')));
  });

  test('unreadable or unknown values fall back to none', () {
    expect(ChatBackgrounds.decode('oops').all.id, 'none');
    final b = ChatBackgrounds.decode('{"all":{"id":"plaid"},"chats":{"x":{"id":"own","dim":9},"y":{"id":7}}}');
    expect(b.all.id, 'none');
    expect(b.of('x').dim, 1);
    expect(b.chats.keys, ['x']);
  });

  testWidgets('choosing on the page', (tester) async {
    await tester.binding.setSurfaceSize(const Size(420, 1100));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    await tester.pumpWidget(UncontrolledProviderScope(
      container: container,
      child: MaterialApp(
        theme: buildTheme(ChatTokens.build(Direction.a, dark: true)),
        home: const L10n(lang: 'en', child: ChatBackgroundPage(conversationId: 'c1')),
      ),
    ));
    expect(find.text('Same as all chats'), findsNothing);
    await tester.tap(find.byKey(const ValueKey('bg-dawn')));
    await tester.pumpAndSettle();
    expect(chatBackgrounds.value.of('c1').id, 'dawn');
    await tester.tap(find.text('Same as all chats'));
    await tester.pumpAndSettle();
    expect(chatBackgrounds.value.chats, isEmpty);
  });
}
