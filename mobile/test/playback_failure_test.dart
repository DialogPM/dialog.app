// A voice or video message that cannot be played says so, and one whose file is gone from the
// device can be downloaded again.

import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/features/conversation/attachments.dart';
import 'package:chatapp/features/conversation/message_bubble.dart';
import 'package:chatapp/features/conversation/video_note.dart';
import 'package:chatapp/features/conversation/video_viewer.dart';
import 'package:chatapp/features/conversation/voice.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/services/media.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';
import 'package:chatapp/widgets/ui.dart';

Message _message(String kind, String path) => Message.fromJson({
      'id': 'm1', 'conversation_id': 'c1', 'sender_account_id': 'me', 'outgoing': true, 'kind': kind, 'text': null, 'sent_at': 1, 'status': 'sent',
      'attachments': [
        {
          'id': 'a1', 'file_name': 'v', 'mime': kind == 'voice' ? 'audio/mp4' : 'video/mp4', 'size': 10, 'kind': kind, 'duration_ms': 4000,
          'download_state': 'done', 'local_path': path,
        },
      ],
    });

void main() {
  const paths = MethodChannel('plugins.flutter.io/path_provider');
  late Directory temp;
  late List<String> calls;

  // One folder for all: the app asks for it once.
  setUpAll(() => temp = Directory.systemTemp.createTempSync('playback-test'));
  tearDownAll(() => temp.deleteSync(recursive: true));

  Future<void> pump(WidgetTester tester, Widget Function(BuildContext) child) async {
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(paths, (_) async => temp.path);
    calls = [];
    container = ProviderContainer();
    backend = Backend((cmd, req) async {
      calls.add(cmd);
      if (cmd == 'export_media') {
        // What a copy that broke off leaves behind.
        File((jsonDecode(req) as Map)['dest'] as String? ?? '${temp.path}/none').writeAsBytesSync([1]);
        throw 'invalid: not a media file of this app';
      }
      return 'null';
    }, const Stream.empty());
    await tester.pumpWidget(UncontrolledProviderScope(
      container: container,
      child: MaterialApp(
        navigatorKey: navigatorKey,
        scaffoldMessengerKey: messengerKey,
        theme: buildTheme(ChatTokens.build(Direction.a, dark: false)),
        builder: (_, child) => L10n(lang: 'en', child: child!),
        home: Scaffold(body: Builder(builder: child)),
      ),
    ));
    await tester.pump();
  }

  /// Files are written and deleted for real: outside the test's own clock.
  Future<void> settle(WidgetTester tester) async {
    for (var i = 0; i < 15; i++) {
      await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 10)));
      await tester.pump(const Duration(milliseconds: 50));
    }
  }

  Widget voice(BuildContext context, String path) {
    final m = _message('voice', path);
    final c = BubbleColors(context.tk, true);
    return VoicePlayer(message: m, a: m.attachments.first, playBg: c.playBg, playFg: c.playFg, waveOn: c.waveOn, waveOff: c.waveOff, meta: c.meta);
  }

  testWidgets('a voice message whose file is gone says so and is downloaded again', (tester) async {
    await pump(tester, (c) => voice(c, '${temp.path}/gone.m4a'));
    await tester.tap(find.bySemanticsLabel('Play').first);
    await settle(tester);
    expect(find.text('Could not open this media'), findsOneWidget);
    await tester.tap(find.text('Download'));
    await settle(tester);
    expect(calls, contains('download_attachment'));
    expect(temp.listSync(recursive: true).whereType<File>(), isEmpty, reason: 'no part of a copy stays behind');
  });

  testWidgets('a voice message that is here but does not play only says so', (tester) async {
    final file = File('${temp.path}/here.m4a')..writeAsBytesSync([1]);
    addTearDown(file.deleteSync);
    await pump(tester, (c) => voice(c, file.path));
    await tester.tap(find.bySemanticsLabel('Play').first);
    await settle(tester);
    expect(find.text('Could not open this media'), findsOneWidget);
    expect(find.text('Download'), findsNothing);
  });

  testWidgets('a video message whose file is gone is downloaded again', (tester) async {
    final m = _message('video', '${temp.path}/gone.mp4');
    final a = m.attachments.first;
    await pump(
      tester,
      (_) => NoteCircle(
        size: 200,
        durationMs: 4000,
        poster: const SizedBox(),
        open: () => exportMedia(a.localPath!, 'note.mp4'),
        onFailed: () => showPlaybackFailure(m, a, tr('mobile.videoFailed')),
      ),
    );
    await tester.tap(find.byType(NoteCircle));
    await settle(tester);
    await tester.tap(find.text('Download'));
    await settle(tester);
    expect(calls, contains('download_attachment'));
  });

  testWidgets('a video whose file is gone is downloaded again', (tester) async {
    final m = _message('video', '${temp.path}/gone.mp4');
    await pump(tester, (c) => TextButton(onPressed: () => openVideoViewer(c, m, m.attachments.first), child: const Text('open')));
    await tester.tap(find.text('open'));
    await settle(tester);
    expect(find.byType(VideoViewer), findsNothing);
    await tester.tap(find.text('Download'));
    await settle(tester);
    expect(calls, contains('download_attachment'));
  });
}
