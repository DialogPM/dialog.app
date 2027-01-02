// Video stories: how the viewer follows its player, and how a video is chosen, cut and posted, with
// a stand-in for the system's player and for the native side.

import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:video_player/video_player.dart';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/features/conversation/send_media.dart' show ShrinkBar;
import 'package:chatapp/features/stories/story_edit.dart';
import 'package:chatapp/features/stories/story_video.dart';
import 'package:chatapp/features/stories/story_view.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/services/files.dart';
import 'package:chatapp/services/video_frame.dart';
import 'package:chatapp/state/stories.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';
import 'package:chatapp/widgets/app_icon.dart';

import 'support/fake_stories.dart';

String en(String key) => translate('en', key);

/// A 1x1 picture.
const _pixel = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==';

class FakePlayer extends ValueNotifier<VideoPlayerValue> implements VideoPlayerController {
  FakePlayer(this.path, this.length, {this.broken = false}) : super(const VideoPlayerValue(duration: Duration.zero));
  final String path;
  final Duration length;
  final bool broken;
  bool disposed = false;
  final seeks = <Duration>[];

  /// The player went on to [at].
  void moveTo(Duration at) => value = value.copyWith(position: at, isCompleted: at >= length);

  @override
  Future<void> initialize() async {
    if (broken) throw PlatformException(code: 'format');
    value = VideoPlayerValue(duration: length, size: const Size(720, 1280), isInitialized: true);
  }

  @override
  Future<void> play() async => value = value.copyWith(isPlaying: true);
  @override
  Future<void> pause() async => value = value.copyWith(isPlaying: false);
  @override
  Future<void> setVolume(double volume) async => value = value.copyWith(volume: volume);
  @override
  Future<void> seekTo(Duration position) async {
    seeks.add(position);
    value = value.copyWith(position: position, isCompleted: false);
  }

  @override
  int get playerId => VideoPlayerController.kUninitializedPlayerId;

  @override
  Future<void> dispose() async {
    disposed = true;
    super.dispose();
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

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

Future<void> settle(WidgetTester tester) async {
  for (var i = 0; i < 6; i++) {
    await tester.pump(const Duration(milliseconds: 100));
  }
}

const s = Duration(seconds: 1);

void main() {
  late List<FakePlayer> players;
  var length = s * 10;
  var broken = false;

  setUp(() {
    container = ProviderContainer();
    backend = Backend((_, _) async => 'null', const Stream.empty());
    players = [];
    length = s * 10;
    broken = false;
    storySound.value = true;
    debugStoryPlayer = (path) {
      final p = FakePlayer(path, length, broken: broken);
      players.add(p);
      return p;
    };
  });
  tearDown(() {
    debugStoryPlayer = null;
    stories = UnavailableStoriesSource();
    container.dispose();
  });

  group('viewer', () {
    late FakeStoriesSource fake;

    StoryPost video(String id, {String? path, String? thumbnail}) => fakePost(id, kind: StoryKind.video, localPath: path, thumbnail: thumbnail);

    Future<void> open(WidgetTester tester, List<StoryPost> posts) async {
      final authors = [StoryAuthor(accountId: 'a', name: 'Alex', posts: posts)];
      stories = fake = FakeStoriesSource(authors: authors);
      await tester.pumpWidget(app(Builder(builder: (context) => Scaffold(body: TextButton(onPressed: () => openStoryViewer(context, authors: authors, index: 0), child: const Text('open'))))));
      await tester.tap(find.text('open'));
      await settle(tester);
    }

    double bar(WidgetTester tester) =>
        tester.widget<FractionallySizedBox>(find.descendant(of: find.byKey(const ValueKey('story-bars')), matching: find.byType(FractionallySizedBox))).widthFactor!;

    testWidgets('the bar follows the player: it stands while the player waits, and the end goes on', (tester) async {
      await open(tester, [video('v1', path: '/v1'), fakePost('a2')]);
      final p = players.single;
      expect((p.path, p.value.isPlaying), ('/v1', true));
      expect(bar(tester), 0);
      p.moveTo(s * 4);
      await tester.pump();
      expect(bar(tester), closeTo(.4, .001));
      // Longer than any text stays: nothing moved, so nothing goes on.
      await tester.pump(s * 40);
      expect(bar(tester), closeTo(.4, .001));
      expect(find.text('post v1'), findsOneWidget);
      p.moveTo(s * 10);
      await tester.pump();
      await tester.pump();
      expect(find.text('post a2'), findsOneWidget);
      expect(p.disposed, isTrue);
      await tester.pumpWidget(const SizedBox());
    });

    testWidgets('a file longer than it may be ends at the limit', (tester) async {
      length = s * 600;
      await open(tester, [video('v1', path: '/v1'), fakePost('a2')]);
      players.single.moveTo(s * 15);
      await tester.pump();
      expect(bar(tester), closeTo(15 / 31, .001));
      players.single.moveTo(s * 31);
      await tester.pump();
      await tester.pump();
      expect(find.text('post a2'), findsOneWidget);
      await tester.pumpWidget(const SizedBox());
    });

    testWidgets('holding pauses it, lifting the finger goes on with the same one', (tester) async {
      await open(tester, [video('v1', path: '/v1'), fakePost('a2')]);
      final g = await tester.startGesture(const Offset(500, 300));
      await tester.pump(s);
      expect(players.single.value.isPlaying, isFalse);
      await g.up();
      await tester.pump();
      expect(players.single.value.isPlaying, isTrue);
      await tester.enterText(find.byKey(const ValueKey('story-reply')), 'nice');
      await tester.pump();
      expect(players.single.value.isPlaying, isFalse);
      await tester.pumpWidget(const SizedBox());
      expect(players.single.disposed, isTrue);
    });

    testWidgets('the still frame stands until the video moves', (tester) async {
      await open(tester, [video('v1', path: '/v1', thumbnail: 'data:image/png;base64,$_pixel')]);
      expect(find.byKey(const ValueKey('story-poster')), findsOneWidget);
      players.single.moveTo(const Duration(milliseconds: 100));
      await tester.pump();
      expect(find.byKey(const ValueKey('story-poster')), findsNothing);
      await tester.pumpWidget(const SizedBox());
    });

    testWidgets('sound: on at first, and the choice stays for the next one', (tester) async {
      await open(tester, [video('v1', path: '/v1'), video('v2', path: '/v2')]);
      expect(players.single.value.volume, 1);
      await tester.tap(find.byKey(const ValueKey('story-sound')));
      await tester.pump();
      expect(players.single.value.volume, 0);
      players.single.moveTo(s * 10);
      await settle(tester);
      expect(players, hasLength(2));
      expect((players.first.disposed, players.last.path, players.last.value.volume), (true, '/v2', 0));
      await tester.pumpWidget(const SizedBox());
    });

    testWidgets('no sound button on a text', (tester) async {
      await open(tester, [fakePost('a1')]);
      expect(find.byKey(const ValueKey('story-sound')), findsNothing);
      await tester.pumpWidget(const SizedBox());
    });

    testWidgets('it is brought when it comes on screen, and the next one while it is watched', (tester) async {
      await open(tester, [video('v1'), video('v2'), video('v3')]);
      expect(fake.downloads, ['v1', 'v2']);
      expect(players, hasLength(1));
      await tester.pumpWidget(const SizedBox());
    });

    testWidgets('one that cannot be played says so and waits', (tester) async {
      broken = true;
      await open(tester, [video('v1', path: '/v1'), fakePost('a2')]);
      expect(find.text(en('notices.videoUnplayable')), findsOneWidget);
      await tester.pump(s * 40);
      expect(find.text('post v1'), findsOneWidget);
      broken = false;
      await tester.tap(find.text(en('profile.cameraRetry')));
      await settle(tester);
      expect(find.text(en('notices.videoUnplayable')), findsNothing);
      expect(players.last.value.isPlaying, isTrue);
      await tester.pumpWidget(const SizedBox());
    });
  });

  group('editor', () {
    const channel = MethodChannel('dialog/video');
    const paths = MethodChannel('plugins.flutter.io/path_provider');
    late Directory temp;
    late PickedFile picked;
    late FakeStoriesSource fake;
    late List<Map<Object?, Object?>> cuts;
    late bool canCut;

    setUp(() {
      temp = Directory.systemTemp.createTempSync('story_video');
      picked = PickedFile.fromPath((File('${temp.path}/clip.mp4')..writeAsBytesSync(List.filled(100, 1))).path);
      cuts = [];
      canCut = true;
      debugVideoFrames = true;
      stories = fake = FakeStoriesSource(publicDurations: const [86400]);
      final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
      messenger.setMockMethodCallHandler(paths, (_) async => temp.path);
      messenger.setMockMethodCallHandler(channel, (call) async {
        final args = call.arguments;
        switch (call.method) {
          case 'frame':
            return {'jpeg': base64Decode(_pixel), 'width': 720, 'height': 1280, 'durationMs': length.inMilliseconds};
          case 'shrink':
            cuts.add(args as Map<Object?, Object?>);
            if (canCut) File(args['output']! as String).writeAsBytesSync(List.filled(50, 2));
            return canCut;
        }
        return null;
      });
    });
    tearDown(() {
      debugVideoFrames = false;
      final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
      messenger.setMockMethodCallHandler(paths, null);
      messenger.setMockMethodCallHandler(channel, null);
      temp.deleteSync(recursive: true);
    });

    Future<void> edit(WidgetTester tester) async {
      await tester.pumpWidget(app(StoryEditPage(video: picked)));
      await settle(tester);
    }

    /// Files are written for real: outside the test's own clock.
    Future<void> publish(WidgetTester tester) async {
      await tester.tap(find.byKey(const ValueKey('story-publish')));
      for (var i = 0; i < 15; i++) {
        await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 10)));
        await tester.pump(const Duration(milliseconds: 20));
      }
    }

    testWidgets('a short one goes whole, made again in the one format, with its frame and caption', (tester) async {
      await edit(tester);
      expect(find.byKey(const ValueKey('story-piece')), findsNothing);
      // A video is for friends only.
      expect(find.text(en('mobile.story.friends')), findsOneWidget);
      await tester.tap(find.byKey(const ValueKey('story-audience')), warnIfMissed: false);
      await settle(tester);
      expect(find.byKey(const ValueKey('story-to-everyone')), findsNothing);
      await tester.enterText(find.byKey(const ValueKey('story-caption')), 'by the sea');
      await publish(tester);
      expect((cuts.single['always'], cuts.single['maxBytes'], cuts.single.containsKey('startMs')), (true, kStoryVideoMaxBytes, false));
      final d = fake.drafts.single;
      expect((d.kind, d.videoPath, d.text, d.width, d.height, d.publicFor), (StoryKind.video, cuts.single['output'], 'by the sea', 720, 1280, null));
      expect(d.thumbnail, 'data:image/jpeg;base64,$_pixel');
      await tester.pumpWidget(const SizedBox());
    });

    testWidgets('a long one: the piece is chosen, previewed over and over, and only it goes', (tester) async {
      length = s * 90;
      await edit(tester);
      expect(find.text('0:00 – 0:30'), findsOneWidget);
      final slider = tester.widget<Slider>(find.byKey(const ValueKey('story-piece')));
      expect(slider.max, 60000);
      slider.onChanged!(20000);
      await settle(tester);
      expect(find.text('0:20 – 0:50'), findsOneWidget);
      final p = players.single;
      expect(p.seeks.last, s * 20);
      p.moveTo(s * 50);
      await settle(tester);
      expect(p.value.position, s * 20);
      await publish(tester);
      expect((cuts.single['startMs'], cuts.single['endMs']), (20000, 50000));
      expect(fake.drafts, hasLength(1));
      await tester.pumpWidget(const SizedBox());
    });

    testWidgets('a phone that cannot make it again: a short one goes as it is, a long one does not', (tester) async {
      canCut = false;
      await edit(tester);
      await publish(tester);
      expect(fake.drafts.single.videoPath, picked.path);
      await tester.pumpWidget(const SizedBox());

      fake.drafts.clear();
      picked = PickedFile.fromPath((File('${temp.path}/clip.mp4')..writeAsBytesSync(List.filled(100, 1))).path);
      length = s * 90;
      await edit(tester);
      await publish(tester);
      expect(fake.drafts, isEmpty);
      expect(find.text(en('mobile.story.videoFailed')), findsOneWidget);
      expect(find.byType(ShrinkBar), findsNothing);
      await tester.pump(s * 10);
      await tester.pumpWidget(const SizedBox());
    });

    testWidgets('a new story can start from a video, and the limit is said', (tester) async {
      await tester.pumpWidget(app(const StoryNewPage()));
      expect(find.text(en('mobile.story.videoLimit')), findsNothing);
      await tester.tap(find.byKey(const ValueKey('story-kind-video')));
      await tester.pump();
      expect(find.text('Up to 30 seconds'), findsOneWidget);
      expect([for (final i in tester.widgetList<AppIcon>(find.byType(AppIcon))) i.name], contains('video'));
    });
  });
}
