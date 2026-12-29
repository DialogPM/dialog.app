// Starting a voice recording: a start that fails resets the audio session and is tried once more
// with a new recorder (services/microphone.dart), alone and in the composer's recorder.

import 'dart:async';
import 'dart:io';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/features/conversation/voice.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/services/microphone.dart';
import 'package:chatapp/state/inline_playback.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:record/record.dart';

class _Recorder implements AudioRecorder {
  _Recorder(this.number, this.steps, this.fails);
  final int number;
  final List<String> steps;
  final bool fails;

  @override
  Future<bool> hasPermission({bool request = true}) async => true;
  @override
  Future<void> start(RecordConfig config, {required String path}) async {
    steps.add('start$number');
    if (fails) throw PlatformException(code: 'record', message: 'Failed to start recording', details: 'setActive: 561017449');
  }

  @override
  Stream<Amplitude> onAmplitudeChanged(Duration interval) => const Stream.empty();
  @override
  Future<String?> stop() async => null;
  @override
  Future<void> cancel() async {}
  @override
  Future<void> dispose() async => steps.add('dispose$number');
  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  const channel = MethodChannel('dialog/video');
  late List<String> steps;
  late List<Object?> errors;

  setUp(() {
    steps = [];
    errors = [];
    debugMicSession = true;
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger.setMockMethodCallHandler(channel, (call) async {
      steps.add(call.method);
      if ((call.arguments as Map)['error'] case final Object e) errors.add(e);
      return true;
    });
  });
  tearDown(() {
    debugMicSession = false;
    debugNewRecorder = AudioRecorder.new;
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger.setMockMethodCallHandler(channel, null);
  });

  Future<void> run({required int failures, bool Function()? wanted}) {
    var n = 0;
    return startMicrophone(
      start: () async {
        steps.add('start');
        if (n++ < failures) throw const FileSystemException('no', '/private/path');
      },
      renew: () => steps.add('renew'),
      wanted: wanted,
    );
  }

  test('a start that works touches nothing else', () async {
    await run(failures: 0);
    expect(steps, ['micPrepare', 'start']);
  });

  test('a start that fails is tried once more after a reset', () async {
    await run(failures: 1);
    expect(steps, ['micPrepare', 'start', 'micReset', 'renew', 'start']);
    expect(errors, ['FileSystemException'], reason: 'no path in the log');
  });

  test('the second failure is the end', () async {
    await expectLater(run(failures: 5), throwsA(isA<FileSystemException>()));
    expect(steps, ['micPrepare', 'start', 'micReset', 'renew', 'start', 'micGiveUp']);
  });

  test('let go meanwhile: no second try, and the session is not left open', () async {
    await expectLater(run(failures: 1, wanted: () => !steps.contains('micReset')), throwsA(isA<FileSystemException>()));
    expect(steps, ['micPrepare', 'start', 'micReset', 'micGiveUp']);
  });

  test('a native side that fails does not stop the recording', () async {
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(channel, (_) async => throw PlatformException(code: 'x'));
    await run(failures: 1);
    expect(steps, ['start', 'renew', 'start']);
  });

  group('in the composer', () {
    late Directory temp;
    setUpAll(() => temp = Directory.systemTemp.createTempSync('mic-test'));
    tearDownAll(() => temp.deleteSync(recursive: true));

    Future<int> record(WidgetTester tester, {required int failures}) async {
      tester.binding.defaultBinaryMessenger
          .setMockMethodCallHandler(const MethodChannel('plugins.flutter.io/path_provider'), (_) async => temp.path);
      container = ProviderContainer();
      var made = 0, closed = 0;
      debugNewRecorder = () => _Recorder(++made, steps, made <= failures);
      await tester.pumpWidget(UncontrolledProviderScope(
        container: container,
        child: MaterialApp(
          theme: buildTheme(ChatTokens.build(Direction.a, dark: false)),
          home: L10n(
            lang: 'en',
            child: Scaffold(body: VoiceRecorder(conversationId: 'c1', onCancel: () => closed++, onSend: (_, _) {})),
          ),
        ),
      ));
      for (var i = 0; i < 15; i++) {
        await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 10)));
        await tester.pump(const Duration(milliseconds: 20));
      }
      return closed;
    }

    testWidgets('the recorder goes on after one failure, and what was playing is paused', (tester) async {
      var paused = 0;
      takePlayback('other', () => paused++);
      expect(await record(tester, failures: 1), 0);
      expect(steps, ['micPrepare', 'start1', 'micReset', 'dispose1', 'start2']);
      expect(errors, ['record'], reason: 'the code, not the message or the details');
      expect(paused, 1);
      await tester.pumpWidget(const SizedBox());
      await tester.pump(const Duration(seconds: 1));
    });

    testWidgets('it closes after two', (tester) async {
      expect(await record(tester, failures: 2), 1);
      expect(steps, ['micPrepare', 'start1', 'micReset', 'dispose1', 'start2', 'micGiveUp']);
      await tester.pumpWidget(const SizedBox());
      await tester.pump(const Duration(seconds: 10));
    });
  });
}
