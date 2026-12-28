// "Mark as unread" (state/unread.dart), "Send without sound" (features/conversation/scheduled.dart
// and the send screens) and Storage (features/settings/storage_page.dart).

import 'dart:async';
import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/features/chats/chat_actions.dart';
import 'package:chatapp/features/chats/chat_list.dart';
import 'package:chatapp/features/chats/swipe_row.dart';
import 'package:chatapp/features/conversation/composer.dart';
import 'package:chatapp/features/conversation/message_dialogs.dart';
import 'package:chatapp/features/settings/storage_page.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/state/actions.dart';
import 'package:chatapp/state/chat_folders.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';

const _mb = 1024 * 1024;

Conversation _conv({int unread = 0, bool marked = false, bool incognito = false}) =>
    Conversation(id: 'c1', kind: 'direct', title: 'Ana', peerAccountId: 'ana', isAdmin: false, left: false, archived: false, pinned: false, blocked: false, disappearingSeconds: 0, updatedAt: 0, unreadCount: unread, markedUnread: marked, readIncognito: incognito);

void main() {
  final calls = <(String, Map<String, dynamic>)>[];
  var cleared = {'freed': 5 * _mb, 'kept_permanent': 0};

  List<Map<String, dynamic>> sent(String cmd) => [for (final c in calls) if (c.$1 == cmd) c.$2];

  setUp(() {
    calls.clear();
    cleared = {'freed': 5 * _mb, 'kept_permanent': 0};
    container = ProviderContainer();
    backend = Backend((cmd, req) async {
      final j = (jsonDecode(req) as Map<String, dynamic>?) ?? {};
      final r = (j['req'] ?? j) as Map<String, dynamic>;
      calls.add((cmd, r));
      return jsonEncode(switch (cmd) {
        'send_message' => {'id': 'm', 'conversation_id': 'c1', 'text': r['text'], 'outgoing': true, 'kind': 'text', 'status': 'sending', 'sent_at': 1, 'silent': r['silent']},
        'get_messages' => [],
        'storage_usage' => {
            'total': 30 * _mb,
            'clearable': 5 * _mb,
            'categories': [
              {'category': 'photos', 'size': 20 * _mb, 'clearable': 5 * _mb, 'permanent': 0},
              {'category': 'database', 'size': 10 * _mb},
            ],
            'conversations': [
              {'conversation_id': 'c1', 'size': 20 * _mb, 'categories': [{'category': 'photos', 'size': 20 * _mb}]},
            ],
          },
        'storage_clear' => r['include_permanent'] == true ? {'freed': (cleared['freed'] ?? 0) + (cleared['kept_permanent'] ?? 0)} : cleared,
        _ => null,
      });
    }, const Stream.empty());
    store.set((d) => d.copyWith(conversations: {'c1': _conv()}));
  });

  Future<void> pump(WidgetTester tester, Widget child) async {
    await tester.binding.setSurfaceSize(const Size(420, 1200));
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

  group('marked unread', () {
    testWidgets('the menu and the swipe offer the action that applies', (tester) async {
      late BuildContext ctx;
      await pump(tester, Builder(builder: (c) {
        ctx = c;
        return const SizedBox();
      }));
      String? offered(Conversation c) {
        final menu = listActions(ctx, c).map((a) => a.label).where((l) => l.startsWith('Mark as')).firstOrNull;
        expect(swipeActions(ctx, c).map((a) => a.label).where((l) => l.startsWith('Mark as')).firstOrNull, menu);
        return menu;
      }

      expect(offered(_conv()), 'Mark as unread');
      expect(offered(_conv(unread: 2)), 'Mark as read');
      expect(offered(_conv(marked: true)), 'Mark as read');
      // Reading without receipts: only the mark can be taken back.
      expect(offered(_conv(unread: 2, incognito: true)), isNull);
      expect(offered(_conv(unread: 2, incognito: true, marked: true)), 'Mark as read');
      readToggle(ctx, _conv())!.onTap();
      expect(sent('mark_unread').single['conversation_id'], 'c1');
    });

    testWidgets('the row shows a dot without a number', (tester) async {
      await pump(tester, Scaffold(body: ChatListItem(conv: _conv(marked: true))));
      expect(find.byKey(const ValueKey('unread-dot')), findsOneWidget);
      await pump(tester, Scaffold(body: ChatListItem(conv: _conv(marked: true, unread: 3))));
      expect(find.byKey(const ValueKey('unread-dot')), findsNothing);
      expect(find.text('3'), findsOneWidget);
    });

    test('it counts as unread, and opening the chat clears it', () async {
      store.set((d) => d.copyWith(conversations: {'c1': _conv(marked: true)}));
      expect(appData.unreadChats, 1);
      const f = ChatFolder(id: 'f', name: 'U', direct: true, unreadOnly: true);
      expect(inFolder(f, _conv(marked: true)), isTrue);
      expect(inFolder(f, _conv()), isFalse);
      expect(folderUnread(f, [_conv(marked: true)]), 1);
      prepareConversation('c1');
      await Future<void>.delayed(Duration.zero);
      expect(sent('mark_read'), hasLength(1));
    });
  });

  group('without sound', () {
    testWidgets('long press on Send', (tester) async {
      await pump(tester, Scaffold(body: Align(alignment: Alignment.bottomCenter, child: Composer(conv: _conv()))));
      await tester.enterText(find.byType(TextField), 'hi');
      await tester.pump();
      await tester.longPress(find.bySemanticsLabel('Send'));
      await tester.pumpAndSettle();
      expect(find.text('Send later without sound'), findsOneWidget);
      await tester.tap(find.text('Send without sound'));
      await tester.pumpAndSettle();
      expect(sent('send_message').single['silent'], true);
      expect(sent('send_message').single['text'], 'hi');
      // An ordinary tap does not carry it.
      await tester.enterText(find.byType(TextField), 'again');
      await tester.pump();
      await tester.tap(find.bySemanticsLabel('Send'));
      await tester.pumpAndSettle();
      expect(sent('send_message').last.containsKey('silent'), isFalse);
      await tester.pump(const Duration(seconds: 10));
    });

    testWidgets('forwarding', (tester) async {
      await pump(tester, const Scaffold());
      showForwardSheet(navigatorKey.currentContext!, ['m1']);
      await tester.pumpAndSettle();
      await tester.tap(find.text('Ana'));
      await tester.tap(find.text('Send without sound'));
      await tester.pump();
      await tester.tap(find.text('Forward (1)'));
      await tester.pumpAndSettle();
      expect(sent('forward_messages').single['silent'], true);
      await tester.pump(const Duration(seconds: 10));
    });
  });

  group('storage', () {
    testWidgets('clearing a chat asks first, with the amount', (tester) async {
      await pump(tester, const StoragePage());
      await tester.pumpAndSettle();
      expect(find.text('30 MB'), findsOneWidget);
      await tester.tap(find.byKey(const ValueKey('storage-chat-c1')));
      await tester.pumpAndSettle();
      expect(find.text('Free up 5 MB?'), findsOneWidget);
      expect(sent('storage_clear').single, {'conversation_ids': ['c1'], 'dry_run': true});
      expect(find.byKey(const ValueKey('storage-permanent')), findsNothing);
      await tester.tap(find.byKey(const ValueKey('storage-clear')));
      await tester.pumpAndSettle();
      expect(sent('storage_clear').last, {'conversation_ids': ['c1']});
      await tester.pump(const Duration(seconds: 10));
    });

    testWidgets('files gone from the server need a second, explicit yes', (tester) async {
      cleared = {'freed': 5 * _mb, 'kept_permanent': 2 * _mb};
      await pump(tester, const StoragePage());
      await tester.pumpAndSettle();
      Future<void> open() async {
        await tester.tap(find.byKey(const ValueKey('storage-kind-photos')));
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(const ValueKey('storage-permanent')));
        await tester.pumpAndSettle();
        expect(find.text('Delete 2 MB for good?'), findsOneWidget);
      }

      await open();
      await tester.tap(find.text('Cancel'));
      await tester.pumpAndSettle();
      expect(sent('storage_clear').where((r) => r['dry_run'] != true), isEmpty);
      await open();
      await tester.tap(find.text('Delete'));
      await tester.pumpAndSettle();
      expect(sent('storage_clear').last, {'categories': ['photos'], 'include_permanent': true});
      await tester.pump(const Duration(seconds: 10));
    });

    testWidgets('older than a month', (tester) async {
      cleared = {'freed': 0, 'kept_permanent': 0};
      await pump(tester, const StoragePage());
      await tester.pumpAndSettle();
      await tester.tap(find.text('Clear older media'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Older than 1 month'));
      await tester.pump(const Duration(seconds: 1));
      final before = sent('storage_clear').single['before'] as int;
      expect(DateTime.now().millisecondsSinceEpoch - before, closeTo(30 * 86400000, 60000));
      await tester.pump(const Duration(seconds: 10));
    });
  });
}
