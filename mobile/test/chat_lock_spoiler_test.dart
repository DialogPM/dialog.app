// A locked chat (state/chat_lock.dart, features/lock/chat_lock.dart) and photos and videos behind
// a spoiler (features/conversation/spoiler.dart).

import 'dart:async';
import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/app/nav.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/features/chats/chat_actions.dart';
import 'package:chatapp/features/chats/chat_list.dart';
import 'package:chatapp/features/conversation/attachments.dart';
import 'package:chatapp/features/conversation/message_bubble.dart';
import 'package:chatapp/features/conversation/spoiler.dart';
import 'package:chatapp/features/lock/chat_lock.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/services/media.dart';
import 'package:chatapp/state/actions.dart';
import 'package:chatapp/state/chat_lock.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';

Conversation _conv({bool locked = false, int unread = 0}) => Conversation.fromJson({
      'id': 'c1',
      'kind': 'direct',
      'title': 'Ana',
      'peer_account_id': 'ana',
      'unread_count': unread,
      'draft': 'my unsent words',
      'locked': locked,
      'last_message': {'id': 'm1', 'kind': 'text', 'text': 'the secret', 'outgoing': false, 'status': 'read', 'sent_at': 1},
    });

const _thumb = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==';

Map<String, dynamic> _media({String mime = 'image/jpeg', bool spoiler = true, bool revealed = false}) => {
      'id': 'm1',
      'conversation_id': 'c1',
      'kind': mime.startsWith('video/') ? 'video' : 'image',
      'sent_at': 1,
      'attachments': [
        {'id': 'a1', 'mime': mime, 'file_name': 'beach', 'size': 10, 'thumbnail': _thumb, 'download_state': 'pending', 'spoiler': spoiler, 'revealed': revealed},
      ],
    };

void main() {
  final calls = <(String, Map<String, dynamic>)>[];
  int count(String cmd) => calls.where((c) => c.$1 == cmd).length;

  setUp(() {
    calls.clear();
    relockChat();
    container = ProviderContainer();
    backend = Backend((cmd, req) async {
      final j = (jsonDecode(req) as Map<String, dynamic>?) ?? {};
      final r = (j['req'] ?? j) as Map<String, dynamic>;
      calls.add((cmd, r));
      return jsonEncode(switch (cmd) {
        'app_lock_unlock' => {'unlocked': r['password'] == 'right', 'closed': false},
        'reveal_spoiler' => _media(revealed: true),
        'get_messages' => [],
        _ => null,
      });
    }, const Stream.empty());
    store.set((d) => d.copyWith(conversations: {'c1': _conv(locked: true, unread: 2)}));
  });

  Future<void> pump(WidgetTester tester, Widget child) async {
    await tester.binding.setSurfaceSize(const Size(420, 900));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    await tester.pumpWidget(UncontrolledProviderScope(
      container: container,
      child: MaterialApp(
        navigatorKey: navigatorKey,
        theme: buildTheme(ChatTokens.build(Direction.a, dark: false)),
        builder: (_, c) => L10n(lang: 'en', child: c!),
        home: child,
      ),
    ));
    await tester.pump();
  }

  Future<void> unlock(WidgetTester tester, String password) async {
    await tester.enterText(find.byType(TextField).last, password);
    await tester.pump();
    await tester.tap(find.text('Unlock').last);
    await tester.pumpAndSettle();
  }

  group('a locked chat', () {
    testWidgets('keeps its name and count in the list, never what was written', (tester) async {
      await pump(tester, Scaffold(body: ChatListItem(conv: _conv(locked: true, unread: 2))));
      expect(find.text('Ana'), findsOneWidget);
      expect(find.text('2'), findsOneWidget);
      expect(find.textContaining('Locked chat', findRichText: true), findsOneWidget);
      expect(find.textContaining('the secret', findRichText: true), findsNothing);
      expect(find.textContaining('my unsent words', findRichText: true), findsNothing);
    });

    testWidgets('builds and loads nothing until it is unlocked, and locks when left', (tester) async {
      await pump(tester, const Scaffold(body: Text('list')));
      prepareConversation('c1');
      expect(count('mark_read'), 0);
      unawaited(navigatorKey.currentState!.push(MaterialPageRoute<void>(
        builder: (_) => ChatLockScope(conversationId: 'c1', onEnter: () => prepareConversation('c1'), child: const Text('the chat')),
      )));
      await tester.pumpAndSettle();
      expect(find.text('the chat'), findsNothing);
      await unlock(tester, 'wrong');
      expect(find.text('Wrong password.'), findsOneWidget);
      expect(find.text('the chat'), findsNothing);
      await unlock(tester, 'right');
      expect(find.text('the chat'), findsOneWidget);
      expect(count('mark_read'), 1);
      expect(isChatHidden(appData.conversations['c1']), isFalse);
      navigatorKey.currentState!.pop();
      await tester.pumpAndSettle();
      expect(isChatHidden(appData.conversations['c1']), isTrue);
    });

    testWidgets('is covered when the app goes to the background and keeps what was open in it', (tester) async {
      await pump(tester, const ChatLockScope(conversationId: 'c1', child: Scaffold(body: TextField(key: ValueKey('writing')))));
      await unlock(tester, 'right');
      await tester.enterText(find.byKey(const ValueKey('writing')), 'half a sentence');
      lockOpenChat();
      await tester.pumpAndSettle();
      expect(isChatHidden(appData.conversations['c1']), isTrue);
      expect(find.byKey(const ValueKey('writing')), findsNothing);
      await unlock(tester, 'right');
      expect(find.text('half a sentence'), findsOneWidget);
      expect(find.byKey(const ValueKey('chat-lock')), findsNothing);
    });

    testWidgets('stays open while a file is chosen, a minute at most', (tester) async {
      await pump(tester, const ChatLockScope(conversationId: 'c1', child: Text('the chat')));
      await unlock(tester, 'right');
      final picked = Completer<void>();
      unawaited(whilePicking(() => picked.future));
      lockOpenChat();
      await tester.pump(const Duration(seconds: 30));
      expect(isChatHidden(appData.conversations['c1']), isFalse);
      await tester.pump(const Duration(seconds: 31));
      expect(isChatHidden(appData.conversations['c1']), isTrue);
      onChatVisible();
      picked.complete();
      await tester.pumpAndSettle();
    });

    testWidgets('is unlocked before the lock is turned off', (tester) async {
      late BuildContext ctx;
      await pump(tester, Builder(builder: (c) {
        ctx = c;
        return const Scaffold();
      }));
      unawaited(toggleChatLock(ctx, _conv(locked: true)));
      await tester.pumpAndSettle();
      expect(count('set_conversation_settings'), 0);
      await unlock(tester, 'right');
      expect(calls.lastWhere((c) => c.$1 == 'set_conversation_settings').$2['locked'], false);
    });

    testWidgets('says what the lock is not before turning it on', (tester) async {
      late BuildContext ctx;
      await pump(tester, Builder(builder: (c) {
        ctx = c;
        return const Scaffold();
      }));
      unawaited(toggleChatLock(ctx, _conv()));
      await tester.pumpAndSettle();
      expect(find.textContaining('it is not additional encryption'), findsOneWidget);
      await tester.tap(find.text('Lock chat'));
      await tester.pumpAndSettle();
      expect(calls.lastWhere((c) => c.$1 == 'set_conversation_settings').$2['locked'], true);
    });
  });

  group('a spoiler', () {
    testWidgets('covers a photo until it is tapped', (tester) async {
      store.set((d) => d.copyWith(messages: {'m1': Message.fromJson(_media())}));
      await pump(tester, Consumer(builder: (_, ref, _) {
        final m = Message.fromJson(_media());
        return Scaffold(body: Center(child: ImageGrid(message: m, attachments: m.attachments)));
      }));
      expect(find.byType(CoveredMedia), findsOneWidget);
      expect(find.byType(DownloadBadge), findsNothing);
      await tester.tap(find.text('Tap to show'));
      await tester.pump();
      expect(calls.last.$1, 'reveal_spoiler');
      expect(calls.last.$2['message_id'], 'm1');
      await tester.pump();
      expect(appData.messages['m1']!.attachments.single.isCovered, isFalse);
    });

    testWidgets('covers a video too, and nothing once revealed', (tester) async {
      Widget video(bool revealed) {
        final m = Message.fromJson(_media(mime: 'video/mp4', revealed: revealed));
        return Scaffold(body: Center(child: VideoAttachment(message: m, a: m.attachments.single)));
      }

      await pump(tester, video(false));
      expect(find.byType(CoveredMedia), findsOneWidget);
      expect(find.byType(VideoStill), findsNothing);
      await pump(tester, video(true));
      expect(find.byType(CoveredMedia), findsNothing);
      expect(find.byType(VideoStill), findsOneWidget);
    });

    testWidgets('covers the picture of a quote', (tester) async {
      await pump(
        tester,
        const Scaffold(body: QuoteBlock(q: QuotedMessage(id: 'm1', senderName: 'Ana', kind: 'image', spoiler: true), bg: Colors.white, bar: Colors.black)),
      );
      expect(find.byType(SpoilerMark), findsOneWidget);
    });

    test('is absent from what older cores send and from what is sent without it', () {
      expect(Attachment.fromJson(const {'id': 'a', 'mime': 'image/png'}).isCovered, isFalse);
      Map<String, dynamic> out(bool on) => OutgoingAttachment(path: '/a', fileName: 'a', mime: 'image/png', kind: 'image', spoiler: on).toJson();
      expect(out(false).containsKey('spoiler'), isFalse);
      expect(out(true)['spoiler'], isTrue);
    });
  });
}
