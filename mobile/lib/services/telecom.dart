// Android: calls registered with the system's telephony framework as a self-managed calling app
// (native side: android/app/src/main/kotlin/pm/dialog/chat/TelecomCalls.kt, channel
// "dialog/telecom"), Android 8+. The system then knows a call of ours is in progress: car and
// headset Bluetooth buttons answer and hang up, an answered phone call puts ours on hold, and an
// incoming call is refused as busy when the phone cannot take another one (an emergency call).
//
// Driven from state/call_telecom.dart, which mirrors the call in progress. Every method is a
// no-op off Android or when the system refuses (the call then goes on as before: its foreground
// service and the app's own audio routing).
//
// "Calls in the phone's call history" (state/call_identity.dart, Android 10+): our calls are
// then logged in the phone's call log under an address naming the peer
// (sip:<account number or id>@<server host>), and a call placed from that log reaches the app
// as [onCallBack].

import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

/// What the system said about a call we registered.
enum TelecomRegistration {
  /// The system knows the call.
  registered,

  /// Not registered (older Android, no telephony framework, refused): the call goes on without.
  unavailable,

  /// An incoming call the phone cannot take now (an emergency call is in progress).
  busy,
}

class Telecom {
  Telecom._();

  static const _channel = MethodChannel('dialog/telecom');

  /// A car kit, a headset or the system answered the call [callId].
  static void Function(String callId)? onAnswer;

  /// The system ended (or rejected) the call [callId].
  static void Function(String callId)? onEnd;

  /// The system put the call on hold (a phone call was answered) or took it back.
  static void Function(String callId, bool held)? onHold;

  /// The system could not create the call after all; [incoming]: the caller should hear busy.
  static void Function(String callId, bool incoming)? onFailed;

  /// A call was placed from the phone's call log: [handle] is the peer's reference it was
  /// logged with, [video] whether a video call was asked for.
  static void Function(String handle, bool video)? onCallBack;

  static bool get supported => !kIsWeb && Platform.isAndroid;

  static bool _listening = false;

  static void _listen() {
    if (_listening) return;
    _listening = true;
    _channel.setMethodCallHandler((call) async {
      final args = call.arguments is Map ? Map<String, dynamic>.from(call.arguments as Map) : const <String, dynamic>{};
      // A call-back from the phone's call log is waiting on the native side.
      if (call.method == 'callBackPending') {
        unawaited(takeCallBack());
        return null;
      }
      final callId = args['call_id'] as String? ?? '';
      if (callId.isEmpty) return null;
      switch (call.method) {
        case 'answer':
          onAnswer?.call(callId);
        case 'end':
          onEnd?.call(callId);
        case 'hold':
          onHold?.call(callId, args['held'] == true);
        case 'failed':
          onFailed?.call(callId, args['incoming'] == true);
      }
      return null;
    });
  }

  static Future<Object?> _invoke(String method, [Map<String, Object?>? args]) async {
    if (!supported) return null;
    _listen();
    try {
      return await _channel.invokeMethod<Object?>(method, args);
    } catch (e) {
      debugPrint('telecom $method: $e');
      return null;
    }
  }

  static TelecomRegistration _registration(Object? r) => switch (r) {
        true => TelecomRegistration.registered,
        'busy' => TelecomRegistration.busy,
        _ => TelecomRegistration.unavailable,
      };

  /// An outgoing call placed in the app ([label]: the name of the app's account in the system;
  /// [handle] and [host]: the peer's reference and the server's host it is logged under, null
  /// when calls stay out of the phone's call log).
  static Future<TelecomRegistration> startCall(String callId,
          {required String name, required bool video, required String label, String? handle, String? host}) async =>
      _registration(await _invoke(
          'startCall', {'call_id': callId, 'name': name, 'video': video, 'label': label, 'handle': ?handle, 'host': ?host}));

  /// An incoming call that rings in the app.
  static Future<TelecomRegistration> reportIncoming(String callId,
          {required String name, required bool video, required String label, String? handle, String? host}) async =>
      _registration(await _invoke(
          'reportIncoming', {'call_id': callId, 'name': name, 'video': video, 'label': label, 'handle': ?handle, 'host': ?host}));

  /// The two call settings in effect (state/call_identity.dart), kept by the native side;
  /// [history] has the system log our calls (the app's account is registered again).
  static Future<void> setSystemPrefs({required bool showCaller, required bool history}) =>
      _invoke('setSystemPrefs', {'show_caller': showCaller, 'history': history});

  /// Whether this phone can list our calls in its call log (Android 10+ with the telephony
  /// framework).
  static Future<bool> historySupported() async => await _invoke('historySupported') == true;

  /// Takes the call placed from the phone's call log that is waiting, if any, and hands it to
  /// [onCallBack] (also asked once at start: the app may have been started for it).
  static Future<void> takeCallBack() async {
    final r = await _invoke('takeCallBack');
    if (r is! Map) return;
    final handle = r['handle'];
    if (handle is String && handle.isNotEmpty) onCallBack?.call(handle, r['video'] == true);
  }

  /// The call is answered / connected: it carries the audio now.
  static Future<void> active(String callId) => _invoke('active', {'call_id': callId});

  /// Mute changed in the app (unmuting a held call takes it back).
  static Future<void> setMuted(String callId, bool muted) => _invoke('setMuted', {'call_id': callId, 'muted': muted});

  static Future<void> update(String callId, {required String name, required bool video}) =>
      _invoke('update', {'call_id': callId, 'name': name, 'video': video});

  /// The call is over. [reason]: local, remote, missed, rejected, busy or failed.
  static Future<void> end(String callId, {String reason = 'local'}) => _invoke('end', {'call_id': callId, 'reason': reason});
}
