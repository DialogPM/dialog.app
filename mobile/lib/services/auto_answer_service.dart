// Android: the foreground service of auto-answer (native side:
// android/app/src/main/kotlin/pm/dialog/chat/AutoAnswerService.kt, channel "dialog/auto_answer").
//
// Android gives an app in the background the microphone and camera only through a foreground
// service of that type started while the app was visible. The service is started when the user
// turns auto-answer on and each time the app comes to the foreground (state/auto_answer.dart);
// it keeps that access while the phone is locked, so a call that goes on after the app is left
// or the screen goes off keeps its sound and picture, and it keeps the connection open so the
// offer arrives at once. A call is never answered by itself while the app is off screen
// (state/auto_answer.dart): the app is brought up first, by [AutoAnswerService.bringToFront]
// when "display over other apps" is granted, otherwise by the incoming-call notification's
// full-screen intent (which Android turns into a mere banner while the phone is in use). A call
// that becomes active while the app is hidden runs under this service instead of the
// ongoing-call service (state/call_system.dart), which cannot be started from the background.
//
// Also: the runtime permissions it needs, the partial wake lock held from an auto-answered offer
// to the end of its call, and the battery settings screen. Every method is a no-op off Android.

import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

class AutoAnswerService {
  AutoAnswerService._();

  static const _channel = MethodChannel('dialog/auto_answer');

  static bool get supported => !kIsWeb && Platform.isAndroid;

  /// The user tapped "Hang up" on the notification of a call running under the service.
  static void Function()? onHangUp;

  static bool _listening = false;

  /// What the app last asked for: the service is meant to run (it may still have been refused).
  static bool _wanted = false;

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
      debugPrint('auto-answer service $method: $e');
      return null;
    }
  }

  /// Starts (or updates) the service. Only works while the app is visible. False when Android
  /// refused it or the microphone is not allowed.
  static Future<bool> start({required String title, required String text, required String channelName, required bool video}) async {
    _wanted = true;
    return await _invoke<bool>('start', {'title': title, 'text': text, 'channelName': channelName, 'video': video}) ?? false;
  }

  static Future<void> stop() async {
    if (!_wanted) return;
    _wanted = false;
    await _invoke<void>('stop');
  }

  /// The service runs in the foreground (with the microphone type).
  static Future<bool> running() async => await _invoke<bool>('running') ?? false;

  /// A call in progress while the app is hidden runs under the service. False when it is not
  /// running (the ongoing-call service is used then).
  static Future<bool> inCall({required String title, required String text, required String hangUp}) async =>
      await _invoke<bool>('inCall', {'title': title, 'text': text, 'hangUp': hangUp}) ?? false;

  /// The call ended: the notification says again that auto-answer is on.
  static Future<void> idle() => _invoke<void>('idle');

  /// Keeps the CPU awake for [d] (bounded natively); [Duration.zero] releases it.
  static Future<void> wake(Duration d) => _invoke<void>('wake', d.inMilliseconds);

  /// Asks for the microphone, and the camera when [video]. True when granted.
  static Future<bool> requestPermissions({required bool video}) async => await _invoke<bool>('permissions', video) ?? !supported;

  /// The incoming-call notification may open the app over the lock screen (full-screen intent;
  /// Android 14+ lets the user withdraw it). Without it an auto-answer call only rings while the
  /// phone is locked, because a call is never answered with the app off screen.
  static Future<bool> fullScreenAllowed() async => await _invoke<bool>('fullScreenAllowed') ?? true;

  /// Opens the system page where full-screen notifications are allowed for the app.
  static Future<void> openFullScreenSettings() => _invoke<void>('fullScreenSettings');

  /// "Display over other apps" is granted (or not needed, before Android 10): the app may bring
  /// its call screen to the front by itself ([bringToFront]).
  static Future<bool> overlayAllowed() async => await _invoke<bool>('overlayAllowed') ?? !supported;

  /// Opens the system page where "display over other apps" is allowed. Since Android 11 that is
  /// the list of all apps, where the user taps this one.
  static Future<void> openOverlaySettings() => _invoke<bool>('overlaySettings');

  /// Android 15+ greys out "display over other apps" for an app installed from a file until the
  /// user allows restricted settings in the app's info page. True on Android 15+ for an app
  /// installed from a file while the permission is missing (whether the user already lifted the
  /// block cannot be read); always false for store installs.
  static Future<bool> overlayRestricted() async => await _invoke<bool>('overlayRestricted') ?? false;

  /// Opens the app's info page (where "Allow restricted settings" is, in its ⋮ menu).
  static Future<void> openAppInfo() => _invoke<void>('appInfo');

  /// Brings the app to the front for the ringing auto-answer call [callId], over the lock screen
  /// with the screen on, whatever the phone is doing; the call is then answered on screen. The
  /// incoming-call notification must already show. False when Android does not allow it (no
  /// "display over other apps"): the call then rings as any call.
  static Future<bool> bringToFront(String callId) async => await _invoke<bool>('bringToFront', callId) ?? false;

  /// Keeps the screen on while an auto-answered call is on it (off again when it ends).
  static Future<void> keepScreenOn(bool on) => _invoke<void>('keepScreenOn', on);

  /// Opens the system's battery settings of the app (no direct exemption request).
  static Future<void> openBatterySettings() => _invoke<void>('batterySettings');
}
