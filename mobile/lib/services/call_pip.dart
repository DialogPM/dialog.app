// The system's picture-in-picture window during a video call (channel "dialog/pip"):
//
// - Android 8+ (android/app/src/main/kotlin/pm/dialog/chat/CallPip.kt): leaving the app during a
//   video call shrinks it into a floating window over other apps, with Mute and Hang up buttons
//   (automatically on Android 12+, with Home or Recents before). The app itself is drawn in it:
//   while it is open the call overlay shows only the other side's video (CallPipView).
// - iOS 15+ (ios/Runner/AppDelegate.swift, CallPictureInPicture): the other side's video, taken
//   from its WebRTC track ([trackId]), goes on in a floating window when the app goes to the
//   background. iOS draws it itself; it has no buttons of its own.
//
// Driven by state/call_pip.dart. Every method is a no-op elsewhere or when the system refuses.

import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

class CallPip {
  CallPip._();

  static const _channel = MethodChannel('dialog/pip');

  /// The floating window is open (the app is shown in it, on Android).
  static final open = ValueNotifier<bool>(false);

  /// Mute / unmute pressed in the window (Android).
  static void Function(bool muted)? onMute;

  /// Hang up pressed in the window (Android).
  static void Function()? onHangUp;

  static bool get supported => !kIsWeb && (Platform.isAndroid || Platform.isIOS);

  static bool _listening = false;

  static void _listen() {
    if (_listening) return;
    _listening = true;
    _channel.setMethodCallHandler((call) async {
      switch (call.method) {
        case 'changed':
          open.value = call.arguments == true;
        case 'mute':
          onMute?.call(call.arguments == true);
        case 'hangUp':
          onHangUp?.call();
      }
      return null;
    });
  }

  /// [active]: a video call is on screen, leaving the app opens the window. [width] / [height]:
  /// the shape of the video shown in it. [trackId]: the remote video track it shows (iOS).
  static Future<void> update({
    required bool active,
    required bool muted,
    int width = 9,
    int height = 16,
    String? trackId,
    required String mute,
    required String unmute,
    required String hangUp,
  }) async {
    if (!supported) return;
    _listen();
    try {
      await _channel.invokeMethod<void>('update', {
        'active': active,
        'muted': muted,
        'width': width,
        'height': height,
        'trackId': trackId,
        'mute': mute,
        'unmute': unmute,
        'hangUp': hangUp,
      });
    } catch (e) {
      debugPrint('pip update: $e');
    }
  }
}
