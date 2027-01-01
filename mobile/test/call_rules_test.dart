// The server's rules for calls (core/call_rules.dart): what is read, which phones a rule means, and
// what it changes in video and in the voice.

import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/call_rules.dart';
import 'package:chatapp/services/device_class.dart';
import 'package:chatapp/state/call_settings.dart';
import 'package:chatapp/state/call_video.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:flutter_webrtc/flutter_webrtc.dart' show WebRTC;

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  test('a model, or its beginning', () {
    for (final (pattern, model) in [
      ('SM-A125F', 'SM-A125F'), ('sm-a125f', 'SM-A125F'), ('SM-A12*', 'SM-A125F'), ('SM-A12*', 'sm-a12'), (' Pixel 8 ', 'Pixel 8'),
      ('iPhone12,1', 'iPhone12,1'), ('iPhone12,*', 'iPhone12,8'), ('*', 'anything'), ('moto g(7) *', 'moto g(7) play'),
    ]) {
      expect(modelMatches(pattern, model), isTrue, reason: '$pattern $model');
    }
    for (final (pattern, model) in [
      ('SM-A12', 'SM-A125F'), ('SM-A12*', 'SM-A135F'), ('A125*', 'SM-A125F'), ('Pixel 8', 'Pixel 8 Pro'), ('iPhone1,*', 'iPhone12,1'), ('.*', 'x'), ('*', null), ('x', ''),
    ]) {
      expect(modelMatches(pattern, model), isFalse, reason: '$pattern $model');
    }
  });

  test('missing or wrong values are the defaults', () {
    for (final j in [null, 'x', 7, <Object>[], <String, Object?>{}, {'prepare_ringing': 0, 'early_candidates': null, 'video_models': 'x', 'echo_models': {'a': 1}, 'no_capture': 'no'}]) {
      expect(CallRules.fromJson(j), const CallRules(), reason: '$j');
    }
    expect(CallSettings.fromJson({}), CallSettings.defaults);
    final r = CallRules.fromJson({
      'prepare_ringing': false, 'early_candidates': false, 'no_capture': false, 'consent_seconds': 60,
      'video_models': [{'model': 'A*', 'no_vp9': true, 'start': '480'}, {'model': 'B', 'start': '1080'}, {'no_vp9': true}, 3],
      'echo_models': ['P*', 4],
    });
    expect(r, const CallRules(prepareRinging: false, earlyCandidates: false, noCapture: false, echoModels: ['P*'],
        videoModels: [VideoModelRule('A*', noVp9: true, step: 1), VideoModelRule('B')]));
    expect(CallSettings.fromJson({'rules': {'no_capture': false}}), isNot(CallSettings.defaults), reason: 'a change is seen');
  });

  test('every rule that names the phone counts', () {
    const r = CallRules(videoModels: [VideoModelRule('SM-A1*', step: 1), VideoModelRule('SM-A125F', noVp9: true), VideoModelRule('SM-*', step: 0), VideoModelRule('Pixel*', step: 2)]);
    expect(r.videoFor('SM-A125F'), (noVp9: true, step: 1));
    expect(r.videoFor('SM-G991B'), (noVp9: false, step: 0));
    expect(r.videoFor('Pixel 8').step, 2);
    expect(r.videoFor(null), (noVp9: false, step: 0));
  });

  test('video: a rule restricts and never gives more', () async {
    const device = MethodChannel('dialog/device');
    final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    messenger.setMockMethodCallHandler(device, (c) async => c.method == 'hardwareVp9Encoder');
    phoneModel = 'SM-A125F';
    addTearDown(() {
      messenger.setMockMethodCallHandler(device, null);
      phoneModel = null;
      deviceClassOverride = null;
      useVideoRules(const CallRules());
    });
    Object? height() => (cameraConstraints()['mandatory']! as Map)['minHeight'];

    useVideoRules(const CallRules());
    expect((await vp9OnThisPhone(VideoPlatform.android), captureStep, height()), (true, 0, '720'));
    useVideoRules(const CallRules(videoModels: [VideoModelRule('SM-A12*', noVp9: true, step: 1)]));
    expect((await vp9OnThisPhone(VideoPlatform.android), captureStep, height()), (false, 1, '480'));
    expect(await vp9OnThisPhone(VideoPlatform.other), isFalse);
    expect(VideoAdapter().step, 1);
    useVideoRules(const CallRules(videoModels: [VideoModelRule('Pixel*', noVp9: true, step: 2)]));
    expect((await vp9OnThisPhone(VideoPlatform.android), captureStep), (true, 0), reason: 'another phone');

    // A phone short of memory is not let up, and goes further down.
    deviceClassOverride = DeviceClass.lowMemory;
    useVideoRules(const CallRules(videoModels: [VideoModelRule('*', step: 0)]));
    expect(captureStep, 1);
    useVideoRules(const CallRules(videoModels: [VideoModelRule('*', step: 2)]));
    expect(captureStep, 2);
    messenger.setMockMethodCallHandler(device, (c) async => false);
    expect(await vp9OnThisPhone(VideoPlatform.android), isFalse, reason: 'no encoder in the chip, whatever the rules');
  });

  test('echo: a listed phone sets the library up once, before anything uses it', () async {
    const channel = MethodChannel('FlutterWebRTC.Method');
    final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    final options = <Object?>[];
    messenger.setMockMethodCallHandler(channel, (c) async {
      if (c.method == 'initialize') options.add((c.arguments as Map)['options']);
      return null;
    });
    phoneModel = 'Pixel 8';
    WebRTC.initialized = false;
    addTearDown(() {
      messenger.setMockMethodCallHandler(channel, null);
      phoneModel = null;
      WebRTC.initialized = false;
    });
    const listed = CallRules(echoModels: ['SM-*', 'pixel*']);
    await applyEchoRule(const CallRules(), android: true);
    await applyEchoRule(const CallRules(echoModels: ['SM-*']), android: true);
    await applyEchoRule(listed, android: false);
    expect(options, isEmpty);
    await applyEchoRule(listed, android: true);
    await applyEchoRule(listed, android: true);
    expect(options, [{'androidUseHardwareAudioProcessing': false}]);
    // In use already: the next start.
    options.clear();
    WebRTC.initialized = true;
    await applyEchoRule(listed, android: true);
    expect(options, isEmpty);
  });
}
