// Android phones without Google services (KeepAliveService.kt).
//
// No push reaches such a phone, so the app keeps its connection to the server open in the
// background (lib/state/background.dart) and a foreground service, with a notification that
// says so, keeps Android from stopping the app meanwhile. The service runs while an account is
// open and ends when the app is swiped away. No-op on other platforms and on phones that have
// Google services.

import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

class StayConnected {
  StayConnected._();

  static const _channel = MethodChannel('dialog/keepalive');

  static bool _google = true;
  static ({String title, String text, String channelName})? _wanted;

  /// False on an Android phone without usable Google services (asked once at startup).
  static bool get googleServices => _google;

  /// True when this phone needs the service to hear about messages and calls.
  static bool get needed => !kIsWeb && Platform.isAndroid && !_google;

  /// Asks the phone whether Google services are there. Never throws.
  static Future<void> init() async {
    if (kIsWeb || !Platform.isAndroid) return;
    try {
      _google = await _channel.invokeMethod<bool>('googleServices') ?? true;
    } catch (_) {
      _google = true;
    }
  }

  /// An account was opened: the service starts, if this phone needs it.
  static Future<void> start({required String title, required String text, required String channelName}) async {
    if (!needed) return;
    _wanted = (title: title, text: text, channelName: channelName);
    await _start();
  }

  /// The app is on screen again: Android may have refused the start from the background, or
  /// stopped the service since.
  static Future<void> refresh() async {
    if (_wanted != null) await _start();
  }

  /// The account was closed.
  static Future<void> stop() async {
    if (_wanted == null) return;
    _wanted = null;
    try {
      await _channel.invokeMethod<void>('stop');
    } catch (_) {}
  }

  static Future<void> _start() async {
    final w = _wanted;
    if (w == null) return;
    try {
      await _channel.invokeMethod<void>('start', {'title': w.title, 'text': w.text, 'channelName': w.channelName});
    } catch (_) {}
  }
}
