// The ring around an avatar in the chat list: who gets one, what it opens, and what it leaves
// alone.

import 'dart:io';
import 'dart:ui' as ui;

import 'package:flutter/material.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:intl/date_symbol_data_local.dart';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/features/chats/chat_list.dart';
import 'package:chatapp/features/conversation/conversation_page.dart';
import 'package:chatapp/features/stories/story_rings.dart';
import 'package:chatapp/features/stories/story_view.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/state/stories.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';
import 'package:chatapp/widgets/ui.dart';

import 'support/fake_stories.dart';

final _now = DateTime.now().millisecondsSinceEpoch;

Conversation _conv(String id, String title, {bool group = false, bool blocked = false, int age = 0, int timer = 0, int unread = 0, String text = 'See you there'}) => Conversation.fromJson({
      'id': id, 'kind': group ? 'group' : 'direct', 'title': title, 'peer_account_id': group ? null : 'acc-$id', 'updated_at': _now - age * 60000, 'blocked': blocked,
      'disappearing_seconds': timer, 'unread_count': unread, 'member_count': group ? 5 : null,
      'last_message': {'id': 'l$id', 'kind': 'text', 'text': text, 'outgoing': false, 'status': 'delivered', 'sent_at': _now - age * 60000, 'deleted': false},
    });

StoryAuthor _author(String conv, List<StoryPost> posts) => StoryAuthor(accountId: 'acc-$conv', name: conv, posts: posts);

String _label(String name, {required bool fresh}) => translate('en', fresh ? 'mobile.story.viewNew' : 'mobile.story.viewSeen', args: {'name': name});

Widget _app(Widget home, {bool dark = false, Direction style = Direction.a, String lang = 'en'}) => UncontrolledProviderScope(
      container: container,
      child: MaterialApp(
        debugShowCheckedModeBanner: false,
        navigatorKey: navigatorKey,
        theme: buildTheme(ChatTokens.build(style, dark: dark)),
        builder: (_, child) => L10n(lang: lang, child: Directionality(textDirection: lang == 'ar' ? TextDirection.rtl : TextDirection.ltr, child: child!)),
        home: home,
      ),
    );

Future<void> _settle(WidgetTester tester) async {
  for (var i = 0; i < 6; i++) {
    await tester.pump(const Duration(milliseconds: 100));
  }
}

void main() {
  late FakeStoriesSource fake;

  setUp(() {
    container = ProviderContainer();
    backend = Backend((cmd, _) async => cmd == 'get_messages' ? '[]' : 'null', const Stream.empty());
    store.set((d) => d.copyWith(conversations: {
          for (final c in [_conv('c1', 'Alex'), _conv('c2', 'Blake', age: 1), _conv('c3', 'Casey', age: 2), _conv('g1', 'Trail', group: true, age: 3)]) c.id: c,
        }));
  });
  tearDown(() {
    stories = UnavailableStoriesSource();
    container.dispose();
  });

  Future<void> list(WidgetTester tester, List<StoryAuthor> authors, {bool supported = true}) async {
    stories = fake = FakeStoriesSource(authors: authors, supported: supported);
    await tester.pumpWidget(_app(const Scaffold(body: ChatsPane())));
    await tester.pump();
    // Whatever the test left on screen goes away with its timers.
    addTearDown(() => tester.pumpWidget(const SizedBox()));
  }

  Map<String, bool> rings(WidgetTester tester) => {for (final r in tester.widgetList<StoryAvatarRing>(find.byType(StoryAvatarRing))) r.name: r.fresh};

  testWidgets('somebody who posts for everybody has one like any other', (tester) async {
    await list(tester, [_author('c2', [fakePost('b1', author: 'acc-c2', public: true, lasts: const Duration(days: 3))])]);
    expect(find.byType(StoryAvatarRing), findsOneWidget);
    expect(find.bySemanticsLabel(_label('Blake', fresh: true)), findsOneWidget);
    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('new, seen and none; the row keeps its place', (tester) async {
    final semantics = tester.ensureSemantics();
    await list(tester, const []);
    expect(rings(tester), isEmpty);
    Rect avatar(String name) => tester.getRect(find.byWidgetPredicate((w) => w is Avatar && w.name == name));
    final before = [avatar('Alex'), tester.getRect(find.text('Alex')), avatar('Blake')];
    fake.feed.value = StoryFeed(authors: [
      _author('c1', [fakePost('a1', seen: true), fakePost('a2')]),
      _author('c2', [fakePost('b1', seen: true)]),
    ]);
    await tester.pump();
    expect(rings(tester), {'Alex': true, 'Blake': false});
    expect([avatar('Alex'), tester.getRect(find.text('Alex')), avatar('Blake')], before);
    expect(find.bySemanticsLabel(_label('Alex', fresh: true)), findsOneWidget);
    expect(find.bySemanticsLabel(_label('Blake', fresh: false)), findsOneWidget);
    semantics.dispose();
  });

  testWidgets('the avatar opens the stories at the first new one; back in the list the ring is grey', (tester) async {
    await list(tester, [_author('c1', [fakePost('a1', seen: true), fakePost('a2')]), _author('c2', [fakePost('b1')])]);
    await tester.tap(find.byType(StoryAvatarRing).first);
    await _settle(tester);
    expect(find.byType(StoryViewer), findsOneWidget);
    expect(find.byType(ConversationPage), findsNothing);
    expect(find.text('post a2'), findsOneWidget);
    // Only this person's: the end leads back to the chats.
    await tester.pump(const Duration(seconds: 7));
    await _settle(tester);
    expect(find.byType(StoryViewer), findsNothing);
    expect(rings(tester), {'Alex': false, 'Blake': true});
  });

  testWidgets('the rest of the row opens the chat', (tester) async {
    await list(tester, [_author('c1', [fakePost('a1')])]);
    await tester.tap(find.text('Alex'));
    await _settle(tester);
    expect(find.byType(ConversationPage), findsOneWidget);
    expect(find.byType(StoryViewer), findsNothing);
    await tester.pumpWidget(const SizedBox());
    await tester.pump(const Duration(seconds: 30));
  });

  testWidgets('a long press on the avatar still opens the menu of the chat', (tester) async {
    await list(tester, [_author('c1', [fakePost('a1')])]);
    await tester.longPress(find.byType(StoryAvatarRing));
    await _settle(tester);
    expect(find.byType(StoryViewer), findsNothing);
    expect(find.text(translate('en', 'chat.pin')), findsOneWidget);
  });

  testWidgets('never for a group, somebody blocked, or while the server has stories off', (tester) async {
    store.set((d) => d.copyWith(conversations: {
          for (final c in [_conv('c1', 'Alex', blocked: true), _conv('c2', 'Blake', age: 1), _conv('g1', 'Trail', group: true, age: 3)]) c.id: c,
        }));
    await list(tester, [for (final id in ['c1', 'c2', 'g1']) _author(id, [fakePost('p$id')])], supported: false);
    expect(rings(tester), isEmpty);
    fake.supported.value = true;
    await tester.pump();
    expect(rings(tester), {'Blake': true});
    fake.supported.value = false;
    await tester.pump();
    expect(rings(tester), isEmpty);
  });

  test('the map leaves out who has only expired posts', () {
    final feed = StoryFeed(authors: [_author('c1', [fakePost('a', ago: const Duration(hours: 25))]), _author('c2', [fakePost('b', seen: true), fakePost('c')])]);
    expect(storyRings(feed, _now), {'acc-c2': true});
  });

  // Pictures of the list, to look at: STORY_PNG_DIR=<folder> flutter test test/story_rings_test.dart
  final out = Platform.environment['STORY_PNG_DIR'];
  testWidgets('pictures', (tester) async {
    await tester.runAsync(() async {
      await initializeDateFormatting();
      for (final (family, file) in [('PlusJakartaSans', 'assets/fonts/PlusJakartaSans.ttf'), ('Figtree', 'assets/fonts/Figtree.ttf')]) {
        final bytes = File(file).readAsBytesSync();
        await (FontLoader(family)..addFont(Future.value(ByteData.view(bytes.buffer)))).load();
      }
    });
    tester.view.physicalSize = const Size(390 * 2, 844 * 2);
    tester.view.devicePixelRatio = 2;
    addTearDown(tester.view.reset);
    final boundary = GlobalKey();
    Future<void> shoot(String name) => tester.runAsync(() async {
          final img = await (boundary.currentContext!.findRenderObject()! as RenderRepaintBoundary).toImage(pixelRatio: 2);
          File('$out/$name.png').writeAsBytesSync((await img.toByteData(format: ui.ImageByteFormat.png))!.buffer.asUint8List());
        });
    store.set((d) => d.copyWith(conversations: {
          for (final c in [
            _conv('c1', 'Alex Marin', unread: 2),
            _conv('c2', 'Blake Popescu', age: 12, timer: 3600),
            _conv('c3', 'Casey Stan', age: 60),
            _conv('g1', 'Trail', group: true, age: 120),
          ])
            c.id: c,
        }));
    final feed = [_author('c1', [fakePost('a1')]), _author('c2', [fakePost('b1', seen: true)])];
    for (final style in Direction.values) {
      for (final dark in [false, true]) {
        stories = FakeStoriesSource(authors: feed);
        await tester.pumpWidget(const SizedBox());
        await tester.pumpWidget(_app(RepaintBoundary(key: boundary, child: const Scaffold(body: SafeArea(child: ChatsPane()))), dark: dark, style: style));
        await tester.pump();
        await shoot('mobile-list-${style.name}-${dark ? 'dark' : 'light'}');
      }
    }
    stories = FakeStoriesSource(authors: feed);
    await tester.pumpWidget(const SizedBox());
    await tester.pumpWidget(_app(RepaintBoundary(key: boundary, child: const Scaffold(body: SafeArea(child: ChatsPane()))), lang: 'ar'));
    await tester.pump();
    await shoot('mobile-list-rtl');

    final mine = StoryAuthor(accountId: 'me', name: 'My story', posts: [fakePost('m1', author: 'me', text: 'Good morning', seen: true, views: 7, state: StoryState.sent)]);
    stories = FakeStoriesSource(mine: mine.posts);
    await tester.pumpWidget(const SizedBox());
    await tester.pumpWidget(UncontrolledProviderScope(
      container: container,
      child: RepaintBoundary(key: boundary, child: _app(StoryViewer(authors: [mine], index: 0, own: true))),
    ));
    await _settle(tester);
    await shoot('mobile-own-story');
    await tester.tap(find.byKey(const ValueKey('story-more')));
    await _settle(tester);
    await shoot('mobile-own-story-menu');
    await tester.pumpWidget(const SizedBox());
  }, skip: out == null);
}
