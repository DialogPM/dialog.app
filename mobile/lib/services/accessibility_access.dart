// Android: the apps with accessibility access that can read what Dialog shows, and the system
// page where that access is turned off (DialogActivity.kt, channel "dialog/security"). The rules
// are in state/accessibility_access.dart. Nothing on iOS and the web: there no app can read
// another one's screen this way.

import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

import '../state/accessibility_access.dart';

const _channel = MethodChannel('dialog/security');

class AccessibilityAccess {
  static bool get supported => !kIsWeb && Platform.isAndroid;

  /// The apps that can read Dialog's screen now, given the screen security setting
  /// ([protectionOn]); empty where not [supported] or when the list cannot be read.
  static Future<List<AccessibilityApp>> readers({required bool protectionOn}) async {
    if (!supported) return const [];
    try {
      final res = await _channel.invokeMethod<Map<dynamic, dynamic>>('accessibilityServices');
      if (res == null) return const [];
      final sdk = res['sdk'] is int ? res['sdk'] as int : 0;
      final services = res['services'] is List ? res['services'] as List : const [];
      final apps = [
        for (final s in services)
          if (s is Map) AccessibilityApp.fromMap(s),
      ];
      return accessibilityAppsThatCanRead(apps, sdk: sdk, protectionOn: protectionOn);
    } catch (_) {
      return const [];
    }
  }

  /// Opens the system's accessibility settings, where an app's access is turned off.
  static Future<void> openSettings() async {
    if (!supported) return;
    try {
      await _channel.invokeMethod<void>('openAccessibilitySettings');
    } catch (_) {}
  }
}
