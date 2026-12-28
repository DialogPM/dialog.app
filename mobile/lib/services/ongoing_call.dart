// Android: a call in progress runs a foreground service (native side:
// android/app/src/main/kotlin/pm/dialog/chat/CallService.kt, channel "dialog/call_service").
// Without it Android cuts the microphone and camera of an app in the background (screen locked)
// and may freeze or kill the process: the call goes silent, then drops. The service shows an
// ongoing "Call in progress" notification with "Hang up"; tapping it opens the app.
//
// Also the proximity wake lock of voice calls (screen off at the ear, app not paused).
//
// Every method is a no-op off Android.

import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

class OngoingCall {
  OngoingCall._();

  static const _channel = MethodChannel('dialog/call_service');

  /// The user tapped "Hang up" on the notification.
  static void Function()? onHangUp;

  static bool get supported => !kIsWeb && Platform.isAndroid;

  static bool _listening = false;

  static Future<T?> _invoke<T>(String method, [Object? args]) async {
    if (!supported) return null;
    if (!_listening) {
      _listening = true;
      _channel.setMethodCallHandler((call) async {
        if (call.method == 'hangUp') onHangUp?.call();
        return null;
      });
    }
    try {
      return await _channel.invokeMethod<T>(method, args);
    } catch (e) {
      debugPrint('call service $method: $e');
      return null;
    }
  }

  /// Starts (or updates) the foreground service of the call in progress.
  static Future<void> start({
    required String title,
    required String text,
    required String hangUp,
    required String channelName,
    required bool video,
  }) =>
      _invoke('start', {'title': title, 'text': text, 'hangUp': hangUp, 'channelName': channelName, 'video': video});

  static Future<void> stop() => _invoke('stop');

  /// The user left the app during the call: the call notification drops down once as a banner.
  static Future<void> alert() => _invoke('alert');

  /// Screen off when the phone is at the ear (voice call on the earpiece).
  static Future<void> setProximity(bool on) => _invoke('setProximity', on);

  /// Screen sharing: adds (or removes) the screen capture type of the service, which Android 14
  /// requires once the user agreed to the capture and before it starts. False when there is no
  /// call service or Android refused it.
  static Future<bool> screenCapture(bool on) async => await _invoke<bool>('screenCapture', on) ?? false;
}
