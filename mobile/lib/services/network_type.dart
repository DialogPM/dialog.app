// Mobile data or not, for "use less data for calls" (state/call_audio.dart): the Android
// activity and the iOS app delegate answer on the "dialog/network" channel. Asked at every call
// quality check, so a switch between Wi-Fi and mobile data counts within seconds. Anywhere else
// (and if the question fails) the answer is "not on mobile data". The same channel tells the
// type of network and the phone's model and system for the call's statistics
// (state/call_stats.dart); unknown there when the question fails. It also says when the phone
// loses its networks and when one is back ([watch], state/network.dart).

import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

class NetworkType {
  NetworkType._();

  static const _channel = MethodChannel('dialog/network');

  /// True while this phone uses mobile data (not Wi-Fi or a cable).
  static Future<bool> isCellular() async {
    if (!Platform.isAndroid && !Platform.isIOS) return false;
    try {
      return await _channel.invokeMethod<bool>('isCellular') ?? false;
    } catch (_) {
      return false;
    }
  }

  /// From now on [onChange] is told whether the phone has a network: soon after this call, and
  /// at every change. True again while it was true: another network took over.
  static void watch(void Function(bool available) onChange) {
    if (!Platform.isAndroid && !Platform.isIOS) return;
    listen(onChange);
    unawaited(_channel.invokeMethod<void>('watch').catchError((Object _) {}));
  }

  @visibleForTesting
  static void listen(void Function(bool available) onChange) => _channel.setMethodCallHandler((call) async {
        final available = call.arguments;
        if (call.method == 'available' && available is bool) onChange(available);
      });

  /// The type of the network in use: wifi, cellular, ethernet, other or none; null if unknown.
  static Future<String?> kind() async {
    if (!Platform.isAndroid && !Platform.isIOS) return null;
    try {
      return await _channel.invokeMethod<String>('kind');
    } catch (_) {
      return null;
    }
  }

  /// The phone's model and system ("Pixel 8", "Android 14"; "iPhone15,2", "iOS 18.2"), asked
  /// once; nothing that names the phone or its owner.
  static Future<({String? model, String? os})> device() => _device ??= _askDevice();
  static Future<({String? model, String? os})>? _device;

  static Future<({String? model, String? os})> _askDevice() async {
    if (!Platform.isAndroid && !Platform.isIOS) return (model: null, os: null);
    try {
      final m = await _channel.invokeMapMethod<String, Object?>('device');
      final model = m?['model'];
      final os = m?['os'];
      return (model: model is String ? model : null, os: os is String ? os : null);
    } catch (_) {
      return (model: null, os: null);
    }
  }
}
