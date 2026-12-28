// Video messages: what is recognized and sent as one, how it is named, and the recorder in the
// composer with a stand-in for the native side.

import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/features/conversation/composer.dart';
import 'package:chatapp/features/conversation/message_bubble.dart';
import 'package:chatapp/features/conversation/video_note.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/services/media.dart';
import 'package:chatapp/services/note_recorder.dart';
import 'package:chatapp/services/video_frame.dart';
import 'package:chatapp/state/inline_playback.dart';
import 'package:chatapp/state/video_note_drafts.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';
import 'package:chatapp/util/chat_export.dart';
import 'package:chatapp/util/format.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

Json _message({Object? note = true, String id = 'm1', String? path, String? text, Json? replyTo}) => {
      'id': id,
      'conversation_id': 'c1',
      'sender_account_id': 'ana',
      'sender_name': 'Ana',
      'outgoing': false,
      'kind': 'video',
      'text': text,
      'attachments': [
        {
          'id': 'a-$id', 'mime': 'video/mp4', 'file_name': 'v.mp4', 'size': 2000000, 'duration_ms': 9000, 'width': 480, 'height': 480,
          'download_state': path == null ? 'pending' : 'done', 'local_path': path, 'note': ?note,
        },
      ],
      'reply_to': replyTo,
      'status': 'delivered',
      'sent_at': 1,
      'received_at': 2,
      'deleted': false,
      'forwarded': false,
    };

final _conv = Conversation.fromJson({
  'id': 'c1', 'kind': 'direct', 'title': 'Ana', 'peer_account_id': 'ana', 'unread_count': 0,
  'archived': false, 'pinned': false, 'disappearing_seconds': 0, 'blocked': false, 'updated_at': 1,
});

void main() {
  test('a message is a video message when its first attachment says so', () {
    expect(Message.fromJson(_message()).isVideoNote, isTrue);
    expect(Message.fromJson(_message(note: false)).isVideoNote, isFalse);
    expect(Message.fromJson(_message(note: null)).isVideoNote, isFalse, reason: 'older core');
    expect(Message.fromJson({..._message(), 'attachments': <Json>[]}).isVideoNote, isFalse);
    final second = _message(note: false);
    (second['attachments'] as List).add((_message(id: 'm2')['attachments'] as List).single);
    expect(Message.fromJson(second).isVideoNote, isFalse);
  });

  test('it is named a video message; an ordinary video keeps its name', () {
    expect(previewText('video', null, 'en', note: true), 'Video message');
    expect(previewText('video', null, 'ro', note: true), 'Mesaj video');
    expect(previewText('video', null, 'en'), 'Video');
    expect(previewText('voice', null, 'en', note: true), 'Voice message');
    final last = MessagePreview.fromJson({'id': 'm', 'kind': 'video', 'note': true});
    expect(previewText(last.kind, last.text, 'en', note: last.note), 'Video message');
    expect(MessagePreview.fromJson({'id': 'm', 'kind': 'video'}).note, isFalse);
    expect(QuotedMessage.fromJson({'id': 'm', 'kind': 'video', 'note': true}).note, isTrue);
  });

  test('the exported chat says video message, in quotes too', () {
    final quote = {'id': 'x', 'sender_name': 'You', 'kind': 'video', 'note': true};
    final r = buildTranscript(_conv, [Message.fromJson(_message(replyTo: quote)), Message.fromJson(_message(note: false))], 'en', withMedia: false);
    expect(r.text, contains('Ana: > You: Video message\n[Video message]\n'));
    expect(r.text, contains('Ana: [Video]\n'));
  });

  test('what goes out', () {
    final att = VideoNoteDraft(bytes: Uint8List.fromList([1, 2, 3]), durationMs: 60180, width: 480, height: 480, thumbnail: 'data:x').toAttachment().toJson();
    expect(att['file_name'], endsWith('.mp4'));
    expect(att..remove('file_name'), {
      'data_base64': 'AQID', 'mime': 'video/mp4', 'kind': 'video', 'note': true, 'duration_ms': 60000, 'width': 480, 'height': 480, 'thumbnail': 'data:x',
    });
    const video = OutgoingAttachment(path: 'p', fileName: 'a.mp4', mime: 'video/mp4', kind: 'video');
    expect(video.toJson().containsKey('note'), isFalse);
  });

  test('one plays at a time', () {
    final stopped = <String>[];
    takePlayback('a', () => stopped.add('a'));
    takePlayback('a', () => stopped.add('a'));
    expect(stopped, isEmpty);
    takePlayback('b', () => stopped.add('b'));
    releasePlayback('a');
    expect(stopped, ['a']);
    pausePlayback();
    pausePlayback();
    expect(stopped, ['a', 'b']);
  });

  group('on a phone', () {
    late Directory temp;
    late List<String> native;
    late List<Json> sent;
    String? path;
    const channel = MethodChannel('dialog/video');
    const paths = MethodChannel('plugins.flutter.io/path_provider');

    /// Recordings on disk, empty folders left out.
    List<File> onDisk() => temp.listSync(recursive: true).whereType<File>().toList();

    Future<void> pump(WidgetTester tester, Widget child) => tester.pumpWidget(UncontrolledProviderScope(
          container: container,
          child: MaterialApp(
            theme: buildTheme(ChatTokens.build(Direction.a, dark: false)),
            home: L10n(lang: 'en', child: Scaffold(body: child)),
          ),
        ));

    /// Files are read and deleted for real: outside the test's own clock.
    Future<void> settle(WidgetTester tester) async {
      for (var i = 0; i < 15; i++) {
        await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 10)));
        await tester.pump(const Duration(milliseconds: 20));
      }
    }

    void setUpNative(WidgetTester tester) {
      native = [];
      sent = [];
      path = null;
      setVideoNoteDraft('c1', null);
      final messenger = tester.binding.defaultBinaryMessenger;
      messenger.setMockMethodCallHandler(paths, (_) async => temp.path);
      messenger.setMockMethodCallHandler(channel, (call) async {
        native.add(call.method);
        switch (call.method) {
          case 'notePermission' || 'noteStop' || 'notePause' || 'noteResume':
            return true;
          case 'noteStart':
            path = (call.arguments as Map)['path'] as String;
            File(path!).writeAsBytesSync([7, 7, 7]);
            return {'texture': 1, 'width': 480, 'height': 480, 'front': true};
          case 'noteFlip':
            return {'texture': 1, 'width': 480, 'height': 480, 'front': false};
          case 'frame':
            return {'jpeg': Uint8List.fromList([1]), 'width': 480, 'height': 480, 'durationMs': 1500};
        }
        return null;
      });
      container = ProviderContainer();
      backend = Backend((cmd, req) async {
        if (cmd != 'send_message') return 'null';
        sent.add(jsonDecode(req) as Json);
        return jsonEncode(_message());
      }, const Stream.empty());
      store.upsertConversation(_conv);
    }

    // One folder for all: the app asks for it once.
    setUpAll(() => temp = Directory.systemTemp.createTempSync('note-test'));
    tearDownAll(() => temp.deleteSync(recursive: true));
    setUp(() {
      debugVideoFrames = debugRecordNotes = true;
    });
    tearDown(() {
      debugVideoFrames = debugRecordNotes = false;
    });

    // The clock of the recording is a real one.
    Future<void> record(WidgetTester tester) => tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 800)));

    Widget composer() => Column(children: [const Spacer(), Composer(conv: _conv)]);
    final button = find.byKey(const ValueKey('record-video-note'));

    testWidgets('held and let go: sent as a video message, no file left', (tester) async {
      setUpNative(tester);
      await pump(tester, composer());
      final finger = await tester.startGesture(tester.getCenter(button));
      await tester.pump(const Duration(milliseconds: 600));
      await settle(tester);
      expect(find.byType(VideoNoteRecorder), findsOneWidget);
      expect(onDisk().single.path, path, reason: 'in the folder of temporary copies, which every start empties');
      expect(path, contains('/dialog-tmp/media-open/'));
      await record(tester);
      await finger.up();
      await settle(tester);
      expect(native, ['notePermission', 'noteStart', 'noteStop', 'frame']);
      expect(onDisk(), isEmpty);
      final att = (sent.single['attachments'] as List).single as Json;
      expect((att['kind'], att['note'], att['data_base64'], att['duration_ms']), ('video', true, base64Encode([7, 7, 7]), 1500));
      expect(att['thumbnail'], startsWith('data:image/jpeg'));
      expect(find.byType(VideoNoteRecorder), findsNothing);
    });

    testWidgets('slid aside: nothing is sent or left', (tester) async {
      setUpNative(tester);
      await pump(tester, composer());
      final finger = await tester.startGesture(tester.getCenter(button));
      await tester.pump(const Duration(milliseconds: 600));
      await settle(tester);
      await record(tester);
      await finger.moveBy(const Offset(-130, 0));
      await settle(tester);
      await finger.up();
      expect(native.last, 'noteCancel');
      expect(onDisk(), isEmpty);
      expect(sent, isEmpty);
      expect(videoNoteDrafts.value, isEmpty);
    });

    testWidgets('locked with a tap: the other camera, then stopped to watch', (tester) async {
      setUpNative(tester);
      await pump(tester, composer());
      await tester.tap(button);
      await settle(tester);
      await tester.tap(find.byTooltip('Switch camera'));
      await settle(tester);
      await record(tester);
      await tester.tap(find.byTooltip('Stop and watch'));
      await settle(tester);
      expect(native, contains('noteFlip'));
      expect(onDisk(), isEmpty, reason: 'a draft is kept in memory');
      expect(find.byType(VideoNoteDraftBar), findsOneWidget);
      expect(sent, isEmpty);
      await tester.tap(find.byTooltip('Send'));
      await settle(tester);
      expect(sent, hasLength(1));
      expect(videoNoteDrafts.value, isEmpty);
    });

    testWidgets('leaving the app gives the recording up', (tester) async {
      setUpNative(tester);
      await pump(tester, composer());
      await tester.tap(button);
      await settle(tester);
      await record(tester);
      for (final s in [AppLifecycleState.inactive, AppLifecycleState.hidden, AppLifecycleState.paused]) {
        tester.binding.handleAppLifecycleStateChanged(s);
      }
      for (final s in [AppLifecycleState.hidden, AppLifecycleState.inactive, AppLifecycleState.resumed]) {
        tester.binding.handleAppLifecycleStateChanged(s);
      }
      await settle(tester);
      expect(native.last, 'noteCancel');
      expect(onDisk(), isEmpty);
      expect(find.byType(VideoNoteRecorder), findsNothing);
      expect(videoNoteDrafts.value, isEmpty);
    });

    testWidgets('the button gives way to what is written', (tester) async {
      setUpNative(tester);
      await pump(tester, composer());
      expect(button, findsOneWidget);
      await tester.enterText(find.byType(TextField), 'hi');
      await tester.pump();
      expect(button, findsNothing);
      await tester.pumpWidget(const SizedBox());
      await tester.pump(const Duration(seconds: 5));
    });

    testWidgets('shown as a circle, also with a quote above and on a small screen', (tester) async {
      setUpNative(tester);
      tester.view.physicalSize = const Size(320, 568);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      store.upsertMessage(Message.fromJson(_message(id: 'n1')));
      store.upsertMessage(Message.fromJson(_message(id: 'n2', replyTo: {'id': 'n1', 'sender_name': 'You', 'kind': 'video', 'note': true})));
      store.upsertMessage(Message.fromJson(_message(id: 'v', note: false)));
      await pump(
        tester,
        ListView(children: [
          for (final id in ['n1', 'n2', 'v']) MessageRow(id: id, first: true, group: false, selecting: false, selected: false, highlighted: id == 'n1'),
        ]),
      );
      await tester.pump();
      expect(tester.takeException(), isNull);
      expect(tester.getSize(find.byType(VideoNoteBubble).first), const Size(192, 192));
      expect(find.byType(VideoNoteBubble), findsNWidgets(2));
      expect(find.text('Video message'), findsOneWidget, reason: 'the quote');
      expect(find.text('0:09'), findsWidgets);
    });

    testWidgets('a crash while recording: the sweep at the start removes the file', (tester) async {
      setUpNative(tester);
      await tester.runAsync(() async {
        final f = await newRecordingFile('note.mp4');
        f.writeAsBytesSync([1]);
        await sweepTempMedia(const Duration(days: 30));
        expect(f.existsSync(), isTrue, reason: 'in use');
        await wipeAppTemp();
        expect(f.existsSync(), isFalse);
      });
    });
  });
}
