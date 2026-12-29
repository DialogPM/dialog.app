// Starting a recording with the microphone (voice messages, the sample of the anonymized voice).
//
// On iPhones the whole app shares one audio session, and what a camera, a player or a call left
// in it can make the recorder refuse to start until the app is restarted. So a start that fails
// is tried once more: the audio session is set up again from scratch and a new recorder is used.
// The native side (NoteRecorder in AppDelegate.swift, on "dialog/video") also waits for a video
// message that is still being closed, leaves the session of a call alone, and writes why a start
// failed to the system log.

import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:record/record.dart';

const _channel = MethodChannel('dialog/video');

/// Makes the recorders; tests put a stand-in here.
@visibleForTesting
AudioRecorder Function() debugNewRecorder = AudioRecorder.new;

/// Tests run on a computer, with a stand-in for the native side.
@visibleForTesting
bool debugMicSession = false;

AudioRecorder newRecorder() => debugNewRecorder();

/// Runs [start]. When it throws, the audio session is reset, [renew] replaces the recorder and
/// [start] runs once more; what the second try throws is thrown. With [wanted] false meanwhile
/// (let go, left the chat) there is no second try and the first error is thrown.
Future<void> startMicrophone({
  required Future<void> Function() start,
  required void Function() renew,
  bool Function()? wanted,
}) async {
  await _session('micPrepare');
  try {
    if (wanted?.call() ?? true) await start();
    return;
  } catch (e) {
    debugPrint('microphone: ${_short(e)}');
    await _session('micReset', e);
    // Whoever still holds the microphone gets a moment to let go of it.
    if (!_hasSession) await Future<void>.delayed(const Duration(milliseconds: 250));
    if (!(wanted?.call() ?? true)) {
      await _session('micGiveUp', e);
      rethrow;
    }
  }
  renew();
  try {
    await start();
  } catch (e) {
    debugPrint('microphone, second try: ${_short(e)}');
    await _session('micGiveUp', e);
    rethrow;
  }
}

bool get _hasSession => debugMicSession || (!kIsWeb && Platform.isIOS);

/// What goes to the system log: the code of a plugin's error, and of anything else only its type.
/// The words of either may have a path in them.
String _short(Object e) => e is PlatformException ? e.code : '${e.runtimeType}';

/// Never holds a recording up for long, and never fails it.
Future<void> _session(String method, [Object? error]) async {
  if (!_hasSession) return;
  try {
    await _channel.invokeMethod<Object?>(method, {if (error != null) 'error': _short(error)}).timeout(const Duration(seconds: 3));
  } catch (e) {
    debugPrint('$method: ${_short(e)}');
  }
}
