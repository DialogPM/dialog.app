// The stories and the phone confirmation over the core's commands: the JSON of the core as the
// screens see it, what is sent back, the events, and the story a message answers.

import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/features/conversation/message_bubble.dart';
import 'package:chatapp/features/stories/story_view.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/services/media.dart';
import 'package:chatapp/state/phone_confirm.dart';
import 'package:chatapp/state/phone_confirm_engine.dart';
import 'package:chatapp/state/stories.dart';
import 'package:chatapp/state/stories_engine.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';

import 'support/fake_stories.dart';

String en(String key) => translate('en', key);

Json story(String id, [Json over = const {}]) => {
      'id': id, 'author_id': 'a', 'is_me': false, 'kind': 'text', 'text': 'post $id', 'background': '#1f4e79', 'link': null, 'photo': null,
      'created_at': 1000, 'expires_at': 86401000, 'seen': false, 'liked': false, 'state': null, 'views': null, 'likes': null, ...over,
    };

Json photo(String state, [String? path]) => {'width': 4, 'height': 3, 'size': 9, 'thumbnail': null, 'local_path': path, 'download_state': state};

Json feedJson({String post = 's1'}) => {
      'supported': true,
      'mine': [
        story('m1', {'author_id': 'me', 'is_me': true, 'seen': true, 'state': 'failed', 'views': 0, 'likes': 0}),
        story('m2', {'author_id': 'me', 'is_me': true, 'seen': true, 'state': 'sent', 'views': 3, 'likes': 2}),
      ],
      'authors': [
        {
          'account_id': 'a', 'name': 'Alex', 'avatar_path': '/x/a.jpg', 'has_new': true,
          'stories': [
            story(post),
            story('p1', {'kind': 'photo', 'text': null, 'background': null, 'link': 'https://example.com/', 'photo': photo('failed')}),
            story('p2', {'kind': 'photo', 'text': 'sea', 'background': null, 'seen': true, 'liked': true, 'photo': photo('done', '/x/p2.jpg')}),
          ],
        },
      ],
    };

void main() {
  late StreamController<String> events;
  late List<(String, Json)> calls;
  late FutureOr<Object?> Function(String cmd, Json req) answer;

  setUp(() {
    container = ProviderContainer();
    events = StreamController<String>.broadcast();
    calls = [];
    answer = (_, _) => null;
    backend = Backend((cmd, reqJson) async {
      final req = (jsonDecode(reqJson) as Map<String, dynamic>?) ?? {};
      calls.add((cmd, req));
      return jsonEncode(await answer(cmd, req));
    }, events.stream);
  });
  tearDown(() {
    stories = UnavailableStoriesSource();
    container.dispose();
  });

  void emit(String name, Object? payload) => events.add(jsonEncode({'event': name, 'payload': payload}));

  test('colors travel as #rrggbb', () {
    expect(storyColor('#0b6b52'), 0xFF0B6B52);
    expect(storyColor('#FFFFFF'), 0xFFFFFFFF);
    for (final bad in [null, '', '0b6b52', '#fff', '#12345g', '#11223344']) {
      expect(storyColor(bad), isNull, reason: '$bad');
    }
    expect(storyHex(0xFF00000A), '#00000a');
    for (final c in kStoryBackgrounds) {
      expect(storyColor(storyHex(c)), c);
    }
  });

  group('stories', () {
    test('the feed of the core', () async {
      answer = (cmd, _) => cmd == 'stories_feed' ? feedJson() : null;
      final source = EngineStoriesSource(backend);
      expect(source.supported.value, isFalse);
      await source.refresh();
      expect(source.supported.value, isTrue);
      final f = source.feed.value;
      expect([for (final p in f.mine) (p.id, p.state, p.views, p.likes)], [('m1', StoryState.failed, 0, 0), ('m2', StoryState.sent, 3, 2)]);
      final a = f.authors.single;
      expect((a.accountId, a.name, a.avatarPath, a.hasNew), ('a', 'Alex', '/x/a.jpg', true));
      final [text, failed, done] = a.posts;
      expect((text.kind, text.text, text.background, text.state, text.views), (StoryKind.text, 'post s1', 0xFF1F4E79, null, null));
      expect((text.createdAt, text.expiresAt, text.seen), (1000, 86401000, false));
      expect((failed.kind, failed.text, failed.link, failed.localPath, failed.photoFailed), (StoryKind.photo, '', 'https://example.com/', null, true));
      expect((done.text, done.localPath, done.photoFailed, done.seen, done.liked), ('sea', '/x/p2.jpg', false, true, true));
      source.reset();
      expect((source.supported.value, source.feed.value.mine.length, source.feed.value.authors.length), (false, 0, 0));
    });

    test('a video of the core', () {
      final p = storyPostFrom(Story.fromJson(story('v1', {'kind': 'video', 'photo': {...photo('pending'), 'thumbnail': 'data:x', 'duration_ms': 9000}})));
      expect((p.kind, p.thumbnail, p.durationMs, p.isHere), (StoryKind.video, 'data:x', 9000, false));
      // A kind made up later is shown by its text, as before.
      expect(storyPostFrom(Story.fromJson(story('n1', {'kind': 'poll'}))).kind, StoryKind.text);
    });

    test('stories for everybody: what the core says, and what an older one leaves out', () async {
      answer = (_, _) => {
            'supported': true, 'can_post_public': true, 'public_durations': [86400, 172800],
            'mine': [story('m1', {'is_me': true, 'seen': true, 'state': 'sent', 'views': 7, 'likes': 0, 'public': true, 'can_like': false})],
            'authors': [
              {'account_id': 'o', 'name': 'Harbor News', 'official': 'News', 'public': true, 'has_new': true, 'stories': [story('o1', {'public': true, 'can_like': false})]},
              {'account_id': 'a', 'name': 'Alex', 'has_new': true, 'stories': [story('a1')]},
            ],
          };
      final source = EngineStoriesSource(backend);
      await source.refresh();
      final f = source.feed.value;
      expect(f.publicDurations, [86400, 172800]);
      expect((f.canPostPublic, f.mine.single.public), (true, true));
      expect([for (final a in f.authors) (a.official, a.public, a.posts.single.public, a.posts.single.canLike)], [('News', true, true, false), (null, false, false, true)]);

      answer = (cmd, _) => cmd == 'stories_feed' ? feedJson() : null;
      await source.refresh();
      expect(source.feed.value.canPostPublic, isFalse);
      expect([for (final p in source.feed.value.authors.single.posts) (p.public, p.canLike)], everyElement((false, true)));
    });

    test('posting for everybody; when it is refused the feed is read again', () async {
      Object? refused;
      answer = (cmd, req) => cmd == 'story_post' ? (refused == null ? story('n1') : throw refused) : feedJson();
      final source = EngineStoriesSource(backend);
      await source.post(const StoryDraft.text(text: 'hi', background: 0xFF0B6B52, publicFor: 172800));
      await source.post(const StoryDraft.text(text: 'hi', background: 0xFF0B6B52));
      final posts = [for (final (cmd, req) in calls) if (cmd == 'story_post') req];
      expect(posts, [
        {'kind': 'text', 'text': 'hi', 'background': '#0b6b52', 'audience': 'everyone', 'duration_seconds': 172800},
        {'kind': 'text', 'text': 'hi', 'background': '#0b6b52'},
      ]);
      calls.clear();
      refused = 'forbidden: this account does not post public stories';
      await expectLater(source.post(const StoryDraft.text(text: 'hi', background: 0xFF0B6B52, publicFor: 86400)), throwsA(isA<CoreError>()));
      expect([for (final (cmd, _) in calls) cmd], ['story_post', 'stories_feed']);
    });

    test('a change is read once more after the read under way, and an answer about the account before is dropped', () async {
      final gates = <Completer<Object?>>[];
      answer = (cmd, _) => (gates..add(Completer())).last.future;
      final source = EngineStoriesSource(backend);
      unawaited(source.refresh());
      await pumpEventQueue();
      for (var i = 0; i < 3; i++) {
        emit('stories_changed', null);
      }
      await pumpEventQueue();
      expect(gates, hasLength(1));
      source.reset();
      gates[0].complete(feedJson(post: 'old'));
      await pumpEventQueue();
      expect(source.feed.value.authors, isEmpty);
      expect(gates, hasLength(2));
      gates[1].complete(feedJson(post: 'new'));
      await pumpEventQueue();
      expect(source.feed.value.post('new'), isNotNull);
      expect(gates, hasLength(2));
    });

    test('the switch of the server is followed both ways', () async {
      var on = true;
      answer = (cmd, _) => cmd == 'stories_feed' ? (feedJson()..['supported'] = on) : null;
      final source = EngineStoriesSource(backend);
      final seen = <bool>[];
      source.supported.addListener(() => seen.add(source.supported.value));
      for (final next in [true, false, false, true]) {
        on = next;
        emit('stories_changed', null);
        await pumpEventQueue();
      }
      expect(seen, [true, false, true]);
    });

    test('what is sent to the core', () async {
      answer = (cmd, req) => switch (cmd) {
            'stories_feed' => feedJson(),
            'story_reply' => {'id': 'r1', 'conversation_id': 'c1', 'kind': 'text', 'text': req['text'], 'outgoing': true, 'status': 'pending', 'story': {'story_id': 's1', 'kind': 'text', 'text': 'post s1', 'checked': true, 'available': true}},
            'story_viewers' => {'views': 1, 'likes': 1, 'receipts': true, 'viewers': [{'account_id': 'a', 'name': 'Alex', 'avatar_path': null, 'viewed_at': 5, 'liked': true}]},
            _ => story('s1'),
          };
      final source = EngineStoriesSource(backend, convert: (p) async => p.endsWith('.heic') ? '/none/converted.png' : null);
      final post = fakePost('s1');
      await source.post(const StoryDraft.text(text: 'Hi', background: 0xFF0B6B52, link: 'https://example.com'));
      await source.post(const StoryDraft.photo(path: '/none/a.jpg'));
      await source.post(const StoryDraft.photo(path: '/none/a.heic', text: 'sea'));
      // Never through the conversion of photos.
      await source.post(const StoryDraft.video(path: '/none/v.heic', width: 720, height: 1280, thumbnail: 'data:x', text: 'sea'));
      await source.retry('m1');
      await source.delete('m1');
      await source.markSeen(post);
      await source.setLiked(post, true);
      await source.download(post);
      await source.reply(post, 'nice');
      final viewers = await source.viewers('m2');
      expect([for (final c in calls) if (c.$1 != 'stories_feed') c].map((c) => '${c.$1} ${jsonEncode(c.$2)}'), [
        'story_post {"kind":"text","text":"Hi","background":"#0b6b52","link":"https://example.com"}',
        'story_post {"kind":"photo","photo":{"path":"/none/a.jpg"}}',
        'story_post {"kind":"photo","text":"sea","photo":{"path":"/none/converted.png"}}',
        'story_post {"kind":"video","text":"sea","video":{"path":"/none/v.heic","width":720,"height":1280,"thumbnail":"data:x"}}',
        'story_retry {"story_id":"m1"}',
        'story_delete {"story_id":"m1"}',
        'story_mark_seen {"story_id":"s1"}',
        'story_like {"story_id":"s1","liked":true}',
        'story_download {"story_id":"s1"}',
        'story_reply {"story_id":"s1","text":"nice"}',
        'story_viewers {"story_id":"m2"}',
      ]);
      expect(appData.messages['r1']!.story!.storyId, 's1');
      expect((viewers.receipts, viewers.viewers.single.name, viewers.viewers.single.viewedAt, viewers.viewers.single.liked), (true, 'Alex', 5, true));
    });

    test('a posted story is posted even when the feed cannot be read after it', () async {
      answer = (cmd, _) => cmd == 'stories_feed' ? throw 'network: offline' : story('s1');
      await EngineStoriesSource(backend).post(const StoryDraft.text(text: 'Hi', background: 0xFF0B6B52));
      await expectLater(EngineStoriesSource(backend).refresh(), throwsA(isA<CoreError>()));
    });

    test('photos the core cannot read are told by their first bytes', () async {
      expect(coreReadsImage([0xFF, 0xD8, 0xFF, 0xE0]), isTrue);
      expect(coreReadsImage([0x89, 0x50, 0x4E, 0x47, 0x0D]), isTrue);
      expect(coreReadsImage([...ascii.encode('RIFF'), 0, 0, 0, 0, ...ascii.encode('WEBP')]), isTrue);
      expect(coreReadsImage([0, 0, 0, 24, ...ascii.encode('ftypheic')]), isFalse);
      expect(coreReadsImage(const []), isFalse);
      final dir = Directory.systemTemp.createTempSync('story');
      addTearDown(() => dir.deleteSync(recursive: true));
      final jpeg = File('${dir.path}/a.heic')..writeAsBytesSync([0xFF, 0xD8, 0xFF, 0xE0]);
      expect(await convertStoryPhoto(jpeg.path), isNull);
    });
  });

  testWidgets('a photo only the system can read becomes a PNG of the same picture', (tester) async {
    final dir = Directory.systemTemp.createTempSync('story');
    addTearDown(() => dir.deleteSync(recursive: true));
    const paths = MethodChannel('plugins.flutter.io/path_provider');
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(paths, (_) async => dir.path);
    addTearDown(() => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(paths, null));
    // A 2 x 1 BMP, which the core does not take either.
    final bmp = File('${dir.path}/a.bmp')
      ..writeAsBytesSync([
        ...ascii.encode('BM'), 62, 0, 0, 0, 0, 0, 0, 0, 54, 0, 0, 0, //
        40, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 1, 0, 24, 0, 0, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, //
        0, 0, 255, 0, 255, 0, 0, 0,
      ]);
    await tester.runAsync(() async {
      final out = await convertStoryPhoto(bmp.path);
      final bytes = File(out!).readAsBytesSync();
      expect(coreReadsImage(bytes), isTrue);
      expect(await imageHeaderSize(bytes), (width: 2, height: 1));
      expect(bmp.existsSync(), isTrue);
    });
  });

  group('phone confirmation', () {
    test('what the server offers, before and after there is an account', () async {
      final source = EnginePhoneConfirmSource(backend);
      answer = (cmd, _) => cmd == 'check_server'
          ? {'url': 'https://x', 'phone_confirm_enabled': true, 'phone_confirm_number': '+40700000000', 'stories_enabled': true}
          : {'enabled': true, 'our_number': '+40700000001'};
      expect((await source.available(serverUrl: 'https://x')).ourNumber, '+40700000000');
      expect((await source.available()).ourNumber, '+40700000001');
      // A server from before the feature says nothing.
      answer = (_, _) => {'url': 'https://x'};
      expect((await source.available(serverUrl: 'https://x')).enabled, isFalse);
      expect(ServerInfo.fromJson({'url': 'x'}).storiesEnabled, isFalse);
    });

    test('the state of the code', () {
      PhoneConfirmStatus of(Json j) => phoneConfirmStatusFrom(PhoneConfirmProgress.fromJson(j), '+40711111111');
      expect(of({'pending': true, 'problem': null}), PhoneConfirmStatus.pending);
      expect(of({'pending': true, 'problem': 'other_number'}), PhoneConfirmStatus.otherNumber);
      expect(of({'pending': true, 'problem': 'no_number'}), PhoneConfirmStatus.noNumber);
      expect(of({'pending': true, 'problem': 'something new'}), PhoneConfirmStatus.pending);
      expect(of({'pending': false, 'verified_phone': '+40711111111'}), PhoneConfirmStatus.confirmed);
      expect(of({'pending': false, 'verified_phone': '+40722222222'}), PhoneConfirmStatus.expired);
      expect(of({'pending': false, 'verified_phone': null}), PhoneConfirmStatus.expired);
    });

    test('start, a problem, the event, giving up', () async {
      Json status = {'pending': true, 'problem': 'no_number'};
      answer = (cmd, _) => switch (cmd) {
            'phone_confirm_start' => {'code': 'ABCD2345', 'expires_at': 9, 'our_number': '+40700000000'},
            'phone_confirm_status' => status,
            _ => null,
          };
      final source = EnginePhoneConfirmSource(backend);
      await source.refresh();
      expect(calls, isEmpty);
      final code = await source.start('+40711111111');
      expect((code.code, code.expiresAt, source.status.value), ('ABCD2345', 9, PhoneConfirmStatus.pending));
      expect('${calls.single.$1} ${jsonEncode(calls.single.$2)}', 'phone_confirm_start {"phone":"+40711111111","lang":"$currentLanguage"}');
      await source.refresh();
      expect(source.status.value, PhoneConfirmStatus.noNumber);
      emit('phone_confirmed', {'phone': '+40722222222'});
      await pumpEventQueue();
      expect(source.status.value, PhoneConfirmStatus.noNumber);
      emit('phone_confirmed', {'phone': '+40711111111'});
      await pumpEventQueue();
      expect(source.status.value, PhoneConfirmStatus.confirmed);
      status = {'pending': false};
      await source.refresh();
      expect(source.status.value, PhoneConfirmStatus.confirmed);
      await source.cancel();
      expect(source.status.value, isNull);
      expect(calls.last.$1, 'phone_confirm_cancel');
    });
  });

  group('the story a message answers', () {
    Future<void> show(WidgetTester tester, Json? quoted) async {
      store.upsertMessage(Message.fromJson({
        'id': 'm1', 'conversation_id': 'c1', 'sender_account_id': 'a', 'sender_name': 'Alex', 'outgoing': true, 'kind': 'text', 'text': '👍',
        'status': 'sent', 'sent_at': 1, 'received_at': 1, 'story': ?quoted,
      }));
      await tester.pumpWidget(UncontrolledProviderScope(
        container: container,
        child: MaterialApp(
          navigatorKey: navigatorKey,
          scaffoldMessengerKey: messengerKey,
          theme: buildTheme(ChatTokens.build(Direction.a, dark: false)),
          builder: (_, child) => L10n(lang: 'en', child: child!),
          home: const Scaffold(body: MessageRow(id: 'm1', first: true, group: false, selecting: false, selected: false, highlighted: false)),
        ),
      ));
      await tester.pump();
    }

    Json quoted(Json over) => {'story_id': 'a2', 'kind': 'text', 'text': 'by the sea', 'checked': true, 'available': true, ...over};

    Future<void> settle(WidgetTester tester) async {
      for (var i = 0; i < 6; i++) {
        await tester.pump(const Duration(milliseconds: 100));
      }
    }

    testWidgets('shows its beginning and opens that very post', (tester) async {
      stories = FakeStoriesSource(authors: [StoryAuthor(accountId: 'a', name: 'Alex', posts: [fakePost('a1'), fakePost('a2'), fakePost('a3')])]);
      await show(tester, quoted({}));
      expect(find.text(en('mobile.story.one')), findsOneWidget);
      await tester.tap(find.text('by the sea'));
      await settle(tester);
      expect(find.text('post a2'), findsOneWidget);
    });

    testWidgets('a photo without words is named; one that ended meanwhile is said to be gone', (tester) async {
      stories = FakeStoriesSource();
      await show(tester, quoted({'kind': 'photo', 'text': null}));
      await tester.tap(find.text(en('kinds.photo')));
      await settle(tester);
      expect(find.byType(StoryViewer), findsNothing);
      expect(find.text(en('mobile.story.gone')), findsOneWidget);
      await tester.pump(const Duration(seconds: 10));
    });

    testWidgets('no longer available: only that, and nothing to open', (tester) async {
      stories = FakeStoriesSource(authors: [StoryAuthor(accountId: 'a', name: 'Alex', posts: [fakePost('a2')])]);
      await show(tester, quoted({'available': false}));
      expect(find.text('by the sea'), findsNothing);
      await tester.tap(find.text(en('mobile.story.gone')));
      await settle(tester);
      expect(find.byType(StoryViewer), findsNothing);
    });

    testWidgets('an ordinary message has none', (tester) async {
      await show(tester, null);
      expect(find.byType(StoryQuoteBlock), findsNothing);
    });
  });
}
