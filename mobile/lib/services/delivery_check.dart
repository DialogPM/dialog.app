// What the phone says about the settings that can hold back messages and calls, for the page
// "Why am I not getting messages?" (features/settings/delivery_page.dart), and the way to the
// system pages where they are changed. Read on the phone and never sent anywhere. Native side:
// DeliveryCheck.kt, DeliveryCheck in AppDelegate.swift.

import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

/// How the system treats a notification channel (Android 8+).
enum ChannelState { ok, silent, off }

/// The phone's answers. Null: the phone cannot tell (another platform, an older version, an
/// error), and then nothing is claimed about it.
class DeliverySystem {
  const DeliverySystem({
    this.notifications,
    this.messagesChannel,
    this.callsChannel,
    this.batteryExempt,
    this.backgroundRestricted,
    this.dataSaver,
    this.fullScreen,
    this.doNotDisturb,
    this.vendor,
    this.style,
    this.backgroundRefresh,
    this.lowPower,
  });

  /// The system lets the app show notifications.
  final bool? notifications;
  final ChannelState? messagesChannel;
  final ChannelState? callsChannel;
  final bool? batteryExempt;

  /// Android restricts what the app does in the background (the user's choice in the battery
  /// settings, or the "restricted" standby bucket).
  final bool? backgroundRestricted;

  /// Data Saver holds back the app's background data.
  final bool? dataSaver;

  /// Android 14+: incoming calls may cover the screen.
  final bool? fullScreen;

  /// The phone's own do not disturb (Android; iOS does not tell apps about Focus).
  final bool? doNotDisturb;

  /// Maker of a phone known to stop apps in the background with settings of its own.
  final String? vendor;

  /// iOS: banners, the lock screen and sounds are all on.
  final bool? style;
  final bool? backgroundRefresh;
  final bool? lowPower;

  factory DeliverySystem.fromMap(Map<Object?, Object?> m) {
    bool? flag(String k) => m[k] is bool ? m[k] as bool : null;
    ChannelState? channel(String k) => ChannelState.values.where((s) => s.name == m[k]).firstOrNull;
    final vendor = m['vendor'];
    return DeliverySystem(
      notifications: flag('notifications'),
      messagesChannel: channel('messagesChannel'),
      callsChannel: channel('callsChannel'),
      batteryExempt: flag('batteryExempt'),
      backgroundRestricted: flag('backgroundRestricted'),
      dataSaver: flag('dataSaver'),
      fullScreen: flag('fullScreen'),
      doNotDisturb: flag('doNotDisturb'),
      vendor: vendor is String && vendor.isNotEmpty ? vendor : null,
      style: flag('style'),
      backgroundRefresh: flag('backgroundRefresh'),
      lowPower: flag('lowPower'),
    );
  }
}

/// System pages the native side opens; when one is missing on a phone, the app's own page in
/// the system settings opens instead.
enum DeliveryPageTarget { notifications, messagesChannel, callsChannel, appInfo, dataSaver, fullScreen, doNotDisturb, vendor }

class DeliveryCheck {
  DeliveryCheck._();

  static const _channel = MethodChannel('dialog/delivery');

  static bool get supported => !kIsWeb && (Platform.isAndroid || Platform.isIOS);

  static Future<DeliverySystem> read({@visibleForTesting MethodChannel channel = _channel}) async {
    try {
      return DeliverySystem.fromMap(await channel.invokeMapMethod<Object?, Object?>('read') ?? const {});
    } catch (_) {
      return const DeliverySystem();
    }
  }

  /// False when nothing could be opened.
  static Future<bool> open(DeliveryPageTarget target) async {
    try {
      return await _channel.invokeMethod<bool>('open', target.name) ?? false;
    } catch (_) {
      return false;
    }
  }
}
