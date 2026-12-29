// Stories: the tab bar, the list with its rings, the viewer and making a story, over a source
// kept in memory.

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart' show StoryViewerEntry, StoryViewers;
import 'package:chatapp/features/home/home_shell.dart';
import 'package:chatapp/features/stories/stories_page.dart';
import 'package:chatapp/features/stories/story_edit.dart';
import 'package:chatapp/features/stories/story_view.dart';
import 'package:chatapp/features/stories/story_widgets.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/state/call_log.dart';
import 'package:chatapp/state/stories.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';
import 'package:chatapp/widgets/app_icon.dart';
import 'package:chatapp/widgets/official_badge.dart';

import 'support/fake_stories.dart';

String en(String key, [Map<String, Object> args = const {}]) => translate('en', key, args: args);

Widget app(Widget home) => UncontrolledProviderScope(
      container: container,
      child: MaterialApp(
        navigatorKey: navigatorKey,
        scaffoldMessengerKey: messengerKey,
        theme: buildTheme(ChatTokens.build(Direction.a, dark: false)),
        builder: (_, child) => L10n(lang: 'en', child: child!),
        home: home,
      ),
    );

StoryAuthor author(String id, String name, List<StoryPost> posts) => StoryAuthor(accountId: id, name: name, posts: posts);

/// Enough frames for a page to open or close, without letting a post run out.
Future<void> settle(WidgetTester tester) async {
  for (var i = 0; i < 6; i++) {
    await tester.pump(const Duration(milliseconds: 100));
  }
}

void main() {
  setUp(() {
    container = ProviderContainer();
    backend = Backend((_, _) async => 'null', const Stream.empty());
  });
  tearDown(() {
    stories = UnavailableStoriesSource();
    container.dispose();
  });

  group('tab bar', () {
    testWidgets('has chats, calls, stories and settings, and no QR code', (tester) async {
      final before = callLogState.value;
      addTearDown(() => callLogState.value = before);
      callLogState.value = const CallLogState(supported: true);
      stories = FakeStoriesSource();
      final tapped = <String>[];
      await tester.pumpWidget(app(Scaffold(
        bottomNavigationBar: HomeTabBar(
          index: 0,
          onChats: () => tapped.add('chats'),
          onCalls: () => tapped.add('calls'),
          onStories: () => tapped.add('stories'),
          onSettings: () => tapped.add('settings'),
        ),
      )));
      final labels = [en('calls.title'), en('mobile.story.title'), en('settings.title')];
      for (final l in labels) {
        expect(find.text(l), findsOneWidget);
        await tester.tap(find.text(l));
      }
      expect(tapped, ['calls', 'stories', 'settings']);
      final icons = [for (final i in tester.widgetList<AppIcon>(find.byType(AppIcon))) i.name];
      expect(icons, ['chat', 'phone', 'stories', 'gear']);
      expect(find.text(en('qr.title')), findsNothing);
    });

    group('with the server\'s switch', () {
      late FakeStoriesSource fake;
      List<String> tabs(WidgetTester tester) =>
          [for (final i in tester.widgetList<AppIcon>(find.descendant(of: find.byType(HomeTabBar), matching: find.byType(AppIcon)))) i.name];
      int index(WidgetTester tester) => tester.widget<HomeTabBar>(find.byType(HomeTabBar)).index;

      Future<void> home(WidgetTester tester, {required bool supported}) async {
        final before = callLogState.value;
        addTearDown(() => callLogState.value = before);
        callLogState.value = const CallLogState(supported: true);
        stories = fake = FakeStoriesSource(supported: supported);
        await tester.pumpWidget(app(const HomeShell()));
        await tester.pump();
      }

      testWidgets('off: three tabs and no word of stories; on: the tab appears at once', (tester) async {
        await home(tester, supported: false);
        expect(tabs(tester), ['chat', 'phone', 'gear']);
        expect(find.byType(StoriesPane, skipOffstage: false), findsNothing);
        expect(find.text(en('mobile.story.title'), skipOffstage: false), findsNothing);
        await tester.tap(find.text(en('settings.title')).last);
        await tester.pump();
        fake.supported.value = true;
        await tester.pump();
        expect(tabs(tester), ['chat', 'phone', 'stories', 'gear']);
        expect(index(tester), 1, reason: 'the settings stay open');
        await tester.tap(find.descendant(of: find.byType(HomeTabBar), matching: find.text(en('mobile.story.title'))));
        await tester.pump();
        expect(index(tester), 2);
        expect(find.byKey(const ValueKey('my-story')), findsOneWidget);
        await tester.pumpWidget(const SizedBox());
      });

      testWidgets('turned off while open: back to the chats, and not there again when it returns', (tester) async {
        await home(tester, supported: true);
        expect(tabs(tester), ['chat', 'phone', 'stories', 'gear']);
        await tester.tap(find.descendant(of: find.byType(HomeTabBar), matching: find.text(en('mobile.story.title'))));
        await tester.pump();
        expect(index(tester), 2);
        fake.supported.value = false;
        await tester.pump();
        expect((tabs(tester).length, index(tester)), (3, 0));
        expect(find.byType(StoriesPane, skipOffstage: false), findsNothing);
        fake.supported.value = true;
        await tester.pump();
        expect((tabs(tester).length, index(tester)), (4, 0));
        await tester.pumpWidget(const SizedBox());
      });
    });
  });

  group('list', () {
    testWidgets('new and seen friends apart, one ring part per post', (tester) async {
      stories = FakeStoriesSource(authors: [
        author('s', 'Sam', [fakePost('s1', author: 's', seen: true)]),
        author('a', 'Alex', [
          fakePost('a1', seen: true),
          fakePost('a2', kind: StoryKind.photo),
          fakePost('a3', link: 'https://example.com/x'),
        ]),
        author('old', 'Gone', [fakePost('o1', author: 'old', ago: const Duration(hours: 25))]),
      ]);
      await tester.pumpWidget(app(const Scaffold(body: StoriesPane())));
      expect(find.text('Gone'), findsNothing);
      double y(String s) => tester.getTopLeft(find.text(s)).dy;
      final order = [y(en('mobile.story.new').toUpperCase()), y('Alex'), y(en('mobile.story.seen').toUpperCase()), y('Sam')];
      expect(order, [...order]..sort());
      final rings = tester.widgetList<StoryRing>(find.byType(StoryRing)).toList();
      expect([for (final r in rings) (r.segments, r.seen)], [(3, false), (1, true)]);
      expect(find.text(en('mobile.story.link')), findsOneWidget);
      expect(find.text(en('annotate.text')), findsOneWidget);
      expect(find.textContaining(en('mobile.story.footer'), findRichText: true), findsOneWidget);
    });

    testWidgets('nobody posted yet: our own story to start, and a word about it', (tester) async {
      stories = FakeStoriesSource();
      await tester.pumpWidget(app(const Scaffold(body: StoriesPane())));
      expect(find.text(en('mobile.story.empty')), findsOneWidget);
      expect(find.byKey(const ValueKey('my-story')), findsOneWidget);
      expect(find.byTooltip(en('mobile.story.newTitle')), findsOneWidget);
    });
  });

  group('viewer', () {
    late FakeStoriesSource fake;

    Future<void> open(WidgetTester tester, {List<StoryAuthor>? authors, bool own = false}) async {
      stories = fake = FakeStoriesSource(
        mine: own ? authors!.single.posts : const [],
        authors: own ? const [] : authors ?? [author('a', 'Alex', [fakePost('a1'), fakePost('a2')]), author('b', 'Blake', [fakePost('b1', author: 'b')])],
      );
      final list = own ? authors! : fake.feed.value.authors;
      await tester.pumpWidget(app(Builder(builder: (context) => Scaffold(body: TextButton(onPressed: () => openStoryViewer(context, authors: list, index: 0, own: own), child: const Text('open'))))));
      await tester.tap(find.text('open'));
      await settle(tester);
    }

    Future<void> tapAt(WidgetTester tester, double x) async {
      await tester.tapAt(Offset(tester.view.physicalSize.width / tester.view.devicePixelRatio * x, 300));
      await tester.pump();
    }

    testWidgets('goes on by itself, then to the next person, then closes', (tester) async {
      await open(tester);
      expect(find.text('post a1'), findsOneWidget);
      expect(fake.feed.value.post('a1')!.seen, isTrue);
      expect(fake.feed.value.post('a2')!.seen, isFalse);
      Future<void> wait() async {
        await tester.pump(const Duration(seconds: 7));
        await tester.pump();
      }

      await wait();
      expect(find.text('post a2'), findsOneWidget);
      await wait();
      expect(find.text('post b1'), findsOneWidget);
      expect(find.text('Blake'), findsOneWidget);
      await wait();
      await settle(tester);
      expect(find.byType(StoryViewer), findsNothing);
      expect(find.text('open'), findsOneWidget);
    });

    testWidgets('a tap on the right goes on, on the left goes back', (tester) async {
      await open(tester);
      await tapAt(tester, .8);
      expect(find.text('post a2'), findsOneWidget);
      await tapAt(tester, .8);
      expect(find.text('post b1'), findsOneWidget);
      await tapAt(tester, .1);
      expect(find.text('post a2'), findsOneWidget);
      await tapAt(tester, .1);
      expect(find.text('post a1'), findsOneWidget);
    });

    testWidgets('holding pauses and lifting the finger does not skip', (tester) async {
      await open(tester);
      final g = await tester.startGesture(const Offset(500, 300));
      await tester.pump(const Duration(seconds: 1));
      await tester.pump(const Duration(seconds: 20));
      expect(find.text('post a1'), findsOneWidget);
      await g.up();
      await tester.pump();
      expect(find.text('post a1'), findsOneWidget);
      await tester.pump(const Duration(seconds: 7));
      await tester.pump();
      expect(find.text('post a2'), findsOneWidget);
    });

    testWidgets('a reply waits for the user, goes to the post on screen, and a like is kept', (tester) async {
      await open(tester);
      await tester.tap(find.byKey(const ValueKey('story-like')));
      await tester.pump();
      expect(fake.feed.value.post('a1')!.liked, isTrue);
      await tester.enterText(find.byKey(const ValueKey('story-reply')), ' nice ');
      await tester.pump(const Duration(seconds: 30));
      expect(find.text('post a1'), findsOneWidget);
      await tester.tap(find.byKey(const ValueKey('story-send')));
      await tester.pump();
      expect(fake.replies, [('a1', 'nice')]);
      expect(find.text('nice'), findsNothing);
      await tester.pump(const Duration(seconds: 10));
    });

    testWidgets('the menu offers the report and holds the story', (tester) async {
      await open(tester);
      await tester.tap(find.byTooltip(en('common.more')));
      await settle(tester);
      expect(find.text(en('security.reportConfirm')), findsOneWidget);
      await tester.pump(const Duration(seconds: 20));
      expect(find.text('post a1'), findsOneWidget);
    });

    testWidgets('a photo is brought first; when it fails it can be tried again', (tester) async {
      final photo = [author('a', 'Alex', [fakePost('p', kind: StoryKind.photo, text: 'by the sea')])];
      stories = fake = FakeStoriesSource(authors: photo)..failure = 'offline';
      await tester.pumpWidget(app(StoryViewer(authors: photo, index: 0)));
      await tester.pump();
      await tester.pump();
      expect(find.text(en('profile.cameraRetry')), findsOneWidget);
      await tester.pump(const Duration(seconds: 20));
      expect(find.text('by the sea'), findsOneWidget);
      fake.failure = null;
      await tester.tap(find.text(en('profile.cameraRetry')));
      await tester.pump();
      expect(fake.downloads, ['p', 'p']);
      expect(find.text(en('profile.cameraRetry')), findsNothing);
      await tester.pump(const Duration(milliseconds: 10));
    });

    testWidgets('a link shows its host; one that is not a web address is not offered', (tester) async {
      await open(tester, authors: [
        author('a', 'Alex', [fakePost('a1', link: 'https://example.com/long/path'), fakePost('a2', link: 'tel:123')]),
      ]);
      expect(find.text('example.com'), findsOneWidget);
      await tapAt(tester, .8);
      expect(find.byType(StoryLinkChip), findsNothing);
    });

    testWidgets('our own: the story waits under the menu and the question, and goes on after', (tester) async {
      await open(tester, own: true, authors: [
        author('me', 'My story', [fakePost('m1', author: 'me', seen: true), fakePost('m2', author: 'me', seen: true)]),
      ]);
      await tester.tap(find.byKey(const ValueKey('story-more')));
      await settle(tester);
      await tester.pump(const Duration(seconds: 20));
      expect(find.text('post m1'), findsOneWidget);
      await tester.tap(find.text(en('message.delete')));
      await settle(tester);
      await tester.pump(const Duration(seconds: 20));
      expect(find.text('post m1'), findsOneWidget);
      await tester.tap(find.text(en('common.cancel')));
      await settle(tester);
      expect(fake.feed.value.mine, hasLength(2));
      expect(find.text('post m1'), findsOneWidget);
      await tester.pump(const Duration(seconds: 7));
      await tester.pump();
      expect(find.text('post m2'), findsOneWidget);
    });

    testWidgets('our own: views instead of a reply, and delete in the menu', (tester) async {
      await open(tester, own: true, authors: [
        author('me', 'My story', [fakePost('m1', author: 'me', seen: true, views: 7)]),
      ]);
      expect(find.text('7'), findsOneWidget);
      expect(find.byKey(const ValueKey('story-reply')), findsNothing);
      expect(find.byKey(const ValueKey('story-delete')), findsNothing);
      await tester.tap(find.byKey(const ValueKey('story-more')));
      await settle(tester);
      expect(find.text(en('security.reportConfirm')), findsNothing);
      await tester.tap(find.text(en('message.delete')));
      await settle(tester);
      expect(find.text(en('mobile.story.deleteTitle')), findsOneWidget);
      await tester.tap(find.text(en('message.delete')).last);
      await settle(tester);
      await settle(tester);
      expect(fake.feed.value.mine, isEmpty);
      expect(find.byType(StoryViewer), findsNothing);
    });
  });

  group('our own', () {
    Future<FakeStoriesSource> open(WidgetTester tester, StoryPost post) async {
      final fake = FakeStoriesSource(mine: [post]);
      stories = fake;
      await tester.pumpWidget(app(Builder(builder: (context) => Scaffold(body: TextButton(onPressed: () => openMyStories(context, fake.feed.value.mine), child: const Text('open'))))));
      await tester.tap(find.text('open'));
      await settle(tester);
      return fake;
    }

    testWidgets('one that was not sent says so and can be tried again', (tester) async {
      final fake = await open(tester, fakePost('m1', author: 'me', seen: true, views: 0, state: StoryState.failed));
      expect(find.text(en('status.failed')), findsOneWidget);
      expect(find.byKey(const ValueKey('story-views')), findsNothing);
      await tester.tap(find.byKey(const ValueKey('story-retry')));
      await tester.pump();
      expect(fake.retried, ['m1']);
      expect(find.text(en('status.pending')), findsOneWidget);
      expect(find.byKey(const ValueKey('story-retry')), findsNothing);
    });

    testWidgets('the count opens the list of who saw it, with a hint when receipts are off', (tester) async {
      final fake = await open(tester, fakePost('m1', author: 'me', seen: true, views: 2, state: StoryState.sent));
      fake.seenBy = const StoryViewers(views: 0, likes: 1, receipts: false, viewers: [StoryViewerEntry(accountId: 'a', name: 'Alex', liked: true)]);
      await tester.tap(find.byKey(const ValueKey('story-views')));
      await settle(tester);
      expect(find.text('Alex'), findsOneWidget);
      expect(find.text(en('settings.privacy.readReceiptsHint')), findsOneWidget);
      // The story waits under the sheet.
      await tester.pump(const Duration(seconds: 20));
      expect(find.text('Alex'), findsOneWidget);
    });
  });

  group('new story', () {
    testWidgets('a story starts from a text or a photo; a link alone is not a story', (tester) async {
      stories = FakeStoriesSource();
      await tester.pumpWidget(app(Builder(builder: (context) => Scaffold(body: TextButton(onPressed: () => openNewStory(context), child: const Text('open'))))));
      await tester.tap(find.text('open'));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('story-kind-link')), findsNothing);
      expect(find.byKey(const ValueKey('story-kind-text')), findsOneWidget);
      expect(find.byKey(const ValueKey('story-kind-photo')), findsOneWidget);
    });

    testWidgets('a text with a link: a wrong address is refused, a good one is posted', (tester) async {
      final fake = FakeStoriesSource();
      stories = fake;
      await tester.pumpWidget(app(Builder(builder: (context) => Scaffold(body: TextButton(onPressed: () => openNewStory(context), child: const Text('open'))))));
      await tester.tap(find.text('open'));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const ValueKey('story-kind-text')));
      await tester.pump();
      await tester.tap(find.byKey(const ValueKey('story-shutter')));
      await settle(tester);

      // Nothing to post yet.
      await tester.tap(find.byKey(const ValueKey('story-publish')), warnIfMissed: false);
      await tester.pump();
      expect(fake.drafts, isEmpty);

      await tester.enterText(find.byKey(const ValueKey('story-text')), 'Hello');
      await tester.tap(find.byKey(const ValueKey('story-bg-2')));
      await tester.pump();
      await tester.tap(find.byKey(const ValueKey('story-add-link')));
      await settle(tester);
      await tester.enterText(find.byKey(const ValueKey('story-link-field')), 'ftp://example.com');
      await tester.pump();
      await tester.tap(find.byKey(const ValueKey('story-link-ok')));
      await tester.pump();
      expect(find.text(en('assistant.conn.errUrl')), findsOneWidget);
      await tester.enterText(find.byKey(const ValueKey('story-link-field')), 'example.com/page');
      await tester.pump();
      expect(find.text(en('assistant.conn.errUrl')), findsNothing);
      await tester.tap(find.byKey(const ValueKey('story-link-ok')));
      await settle(tester);
      expect(find.text('example.com'), findsOneWidget);
      expect(find.text(en('mobile.story.friends')), findsOneWidget);

      await tester.tap(find.byKey(const ValueKey('story-publish')));
      await settle(tester);
      await settle(tester);
      final d = fake.drafts.single;
      expect((d.kind, d.text, d.background, d.link), (StoryKind.text, 'Hello', kStoryBackgrounds[2], 'https://example.com/page'));
      // Both pages are gone.
      expect(find.byType(StoryEditPage), findsNothing);
      expect(find.byType(StoryNewPage), findsNothing);
    });

    testWidgets('a story that could not be posted stays in the editor', (tester) async {
      stories = FakeStoriesSource()..failure = 'offline';
      await tester.pumpWidget(app(const StoryEditPage()));
      await tester.enterText(find.byKey(const ValueKey('story-text')), 'Hello');
      await tester.pump();
      await tester.tap(find.byKey(const ValueKey('story-publish')));
      await settle(tester);
      expect(find.text('Hello'), findsOneWidget);
      await tester.pump(const Duration(seconds: 10));
    });
  });

  group('for everybody', () {
    const day = 86400;
    const durations = [day, 2 * day, 3 * day, 7 * day];
    StoryAuthor official(List<StoryPost> posts) => StoryAuthor(accountId: 'o', name: 'Harbor News', official: 'News', posts: posts);

    group('making one', () {
      Future<FakeStoriesSource> edit(WidgetTester tester, {List<int> durations = const []}) async {
        tester.view.physicalSize = const Size(375, 740);
        tester.view.devicePixelRatio = 1;
        addTearDown(tester.view.reset);
        final fake = FakeStoriesSource(publicDurations: durations);
        stories = fake;
        await tester.pumpWidget(app(const StoryEditPage()));
        await tester.enterText(find.byKey(const ValueKey('story-text')), 'Hello');
        await tester.pump();
        return fake;
      }

      Future<void> everyone(WidgetTester tester) async {
        await tester.tap(find.byKey(const ValueKey('story-audience')));
        await settle(tester);
        await tester.tap(find.byKey(const ValueKey('story-to-everyone')));
        await settle(tester);
      }

      Future<StoryDraft> publish(WidgetTester tester, FakeStoriesSource fake) async {
        await tester.tap(find.byKey(const ValueKey('story-publish')));
        await tester.pump();
        return fake.drafts.single;
      }

      testWidgets('an account without the right has nothing to choose', (tester) async {
        final fake = await edit(tester);
        expect(find.text(en('mobile.story.friends')), findsOneWidget);
        expect(find.text(en('mobile.story.visible')), findsOneWidget);
        expect([for (final i in tester.widgetList<AppIcon>(find.descendant(of: find.byKey(const ValueKey('story-audience')), matching: find.byType(AppIcon)))) i.name], ['users']);
        await tester.tap(find.byKey(const ValueKey('story-audience')), warnIfMissed: false);
        await settle(tester);
        expect(find.byKey(const ValueKey('story-to-everyone')), findsNothing);
        expect((await publish(tester, fake)).publicFor, isNull);
      });

      testWidgets('friends unless chosen; then for how long, and what it means', (tester) async {
        final fake = await edit(tester, durations: durations);
        expect(find.text(en('mobile.story.friends')), findsOneWidget);
        expect(find.byKey(const ValueKey('story-for-$day')), findsNothing);
        await everyone(tester);
        expect(find.text('All $kBrandName users'), findsOneWidget);
        expect(find.text(en('stories.publicNote')), findsOneWidget);
        expect(find.text('Visible for 24 hours'), findsOneWidget);
        for (final label in ['24 hours', '48 hours', '72 hours', '7 days']) {
          expect(find.text(label), findsOneWidget);
        }
        await tester.tap(find.byKey(const ValueKey('story-for-${7 * day}')));
        await tester.pump();
        expect(find.text('Visible for 7 days'), findsOneWidget);
        await tester.tap(find.byKey(const ValueKey('story-for-${2 * day}')));
        await tester.pump();
        expect(find.text('Visible for 48 hours'), findsOneWidget);
        expect((await publish(tester, fake)).publicFor, 2 * day);
      });

      testWidgets('back to friends: nothing of it is left', (tester) async {
        final fake = await edit(tester, durations: durations);
        await everyone(tester);
        await tester.tap(find.byKey(const ValueKey('story-audience')));
        await settle(tester);
        await tester.tap(find.byKey(const ValueKey('story-to-friends')));
        await settle(tester);
        expect(find.text(en('stories.publicNote')), findsNothing);
        expect((await publish(tester, fake)).publicFor, isNull);
      });

      testWidgets('the right goes away while the page is open: friends again, with the text kept', (tester) async {
        final fake = await edit(tester, durations: durations);
        await everyone(tester);
        fake.feed.value = StoryFeed.empty;
        await tester.pump();
        expect(find.text(en('mobile.story.friends')), findsOneWidget);
        expect(find.text(en('stories.publicNote')), findsNothing);
        expect(find.text('Hello'), findsOneWidget);
      });
    });

    testWidgets('the list: their part comes first, with the badge, in the order of the engine', (tester) async {
      stories = FakeStoriesSource(authors: [
        StoryAuthor(accountId: 'p', name: 'Older', posts: [fakePost('p1', author: 'p', public: true, ago: const Duration(hours: 50), lasts: const Duration(days: 3))]),
        official([fakePost('o1', author: 'o', public: true, seen: true)]),
        author('a', 'Alex', [fakePost('a1')]),
      ]);
      await tester.pumpWidget(app(const Scaffold(body: StoriesPane())));
      double y(String s) => tester.getTopLeft(find.text(s)).dy;
      final order = [y(en('stories.public').toUpperCase()), y('Older'), y('Harbor News'), y(en('mobile.story.new').toUpperCase()), y('Alex')];
      expect(order, [...order]..sort());
      expect([for (final b in tester.widgetList<OfficialBadge>(find.byType(OfficialBadge))) b.label], [null, 'News', null]);
      expect(find.byType(OfficialSeal), findsOneWidget);
      expect(find.text('2 days ago · '), findsOneWidget);
      expect(find.textContaining(en('stories.publicNote'), findRichText: true), findsOneWidget);
    });

    testWidgets('watching one: badge, mark, no like, a reply and the report', (tester) async {
      final list = [official([fakePost('o1', author: 'o', public: true, lasts: const Duration(days: 3))])];
      final fake = FakeStoriesSource(authors: list);
      stories = fake;
      await tester.pumpWidget(app(StoryViewer(authors: list, index: 0)));
      await settle(tester);
      expect(find.byType(OfficialSeal), findsOneWidget);
      expect(find.text(en('stories.public')), findsOneWidget);
      expect(find.textContaining('disappears in 2 days'), findsOneWidget);
      expect(find.byKey(const ValueKey('story-like')), findsNothing);
      await tester.enterText(find.byKey(const ValueKey('story-reply')), 'Thanks');
      await tester.pump();
      await tester.tap(find.byKey(const ValueKey('story-send')));
      await tester.pump();
      expect(fake.replies, [('o1', 'Thanks')]);
      await tester.tap(find.byKey(const ValueKey('story-more')));
      await settle(tester);
      expect(find.text(en('security.reportConfirm')), findsOneWidget);
      await tester.pump(const Duration(seconds: 10));
    });

    testWidgets('our own: the number of views only, read again from the server', (tester) async {
      final mine = [fakePost('m1', author: 'me', seen: true, views: 41, state: StoryState.sent, public: true, lasts: const Duration(days: 7))];
      final fake = FakeStoriesSource(mine: mine);
      stories = fake;
      await tester.pumpWidget(app(StoryViewer(authors: [author('me', 'My story', mine)], index: 0, own: true)));
      await settle(tester);
      expect(find.text('41'), findsOneWidget);
      expect(fake.asked, ['m1']);
      expect(find.textContaining('disappears in 6 days'), findsOneWidget);
      await tester.tap(find.byKey(const ValueKey('story-views')), warnIfMissed: false);
      await settle(tester);
      expect(find.byType(BottomSheet), findsNothing);
      await tester.tap(find.byKey(const ValueKey('story-more')));
      await settle(tester);
      expect(find.text(en('message.delete')), findsOneWidget);
    });

    testWidgets('the time left and passed, in days with the plurals of the language', (tester) async {
      late BuildContext context;
      Future<List<String>> words(String lang, List<Duration> left) async {
        await tester.pumpWidget(L10n(lang: lang, child: Builder(builder: (c) {
          context = c;
          return const SizedBox();
        })));
        return [for (final d in left) storyLeft(context, storyNow() + d.inMilliseconds + 5000)];
      }

      const h = Duration(hours: 1);
      expect(await words('en', [h * 23, h * 47, h * 48, h * 167]), ['disappears in 23 h', 'disappears in 47 h', 'disappears in 2 days', 'disappears in 6 days']);
      expect(storyAgo(context, storyNow() - (h * 23).inMilliseconds), '23 h ago');
      expect(storyAgo(context, storyNow() - (h * 25).inMilliseconds), '1 day ago');
      expect(await words('ru', [h * 48, h * 120]), ['исчезнет через 2 дня', 'исчезнет через 5 дней']);
      expect(await words('ar', [h * 48, h * 72]), ['تختفي خلال يومين', 'تختفي خلال 3 أيام']);
    });
  });

  test('only web addresses are links', () {
    expect(storyLink('example.com')?.toString(), 'https://example.com');
    expect(storyLink(' http://example.com/a?b=c ')?.toString(), 'http://example.com/a?b=c');
    for (final bad in [null, '', 'hello', 'two words.com', 'javascript:alert(1)', 'tel:123', 'file:///etc/passwd', 'ftp://example.com', 'https://bank.com@evil.com', 'https://']) {
      expect(storyLink(bad), isNull, reason: '$bad');
    }
  });
}
