// The Bluetooth pipe between two phones, for messages without internet: a thin wrapper over the
// native side (NearbyLink.kt, NearbyLink.swift), which moves bytes and knows nothing of what
// they mean. When it runs and what goes through it: state/nearby.dart.

import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:geolocator/geolocator.dart';

/// What the native side reports.
sealed class NearbyEvent {
  const NearbyEvent();

  static NearbyEvent? parse(Object? raw) {
    if (raw is! Map) return null;
    String? str(String k) => raw[k] is String ? raw[k] as String : null;
    final link = str('linkId');
    final peer = str('peerId');
    switch (raw['type']) {
      case 'power':
        return NearbyPower(str('power') ?? 'unsupported');
      case 'found' when peer != null:
        return NearbyFound(peer);
      case 'link' when link != null:
        return NearbyLinkOpen(link, outgoing: raw['role'] == 'central', peerId: peer);
      case 'data' when link != null && raw['data'] is Uint8List:
        return NearbyData(link, raw['data'] as Uint8List);
      case 'closed' when link != null:
        return NearbyLinkGone(link, str('reason') ?? 'disconnected', peerId: peer);
    }
    return null;
  }
}

/// "on" | "off" | "unauthorized" | "unsupported"
class NearbyPower extends NearbyEvent {
  const NearbyPower(this.power);
  final String power;
}

/// A phone with the app is in range (at most every 10 s for each).
class NearbyFound extends NearbyEvent {
  const NearbyFound(this.peerId);
  final String peerId;
}

class NearbyLinkOpen extends NearbyEvent {
  const NearbyLinkOpen(this.linkId, {required this.outgoing, this.peerId});
  final String linkId;

  /// We connected to the other phone (Bluetooth's "central").
  final bool outgoing;
  final String? peerId;
}

class NearbyData extends NearbyEvent {
  const NearbyData(this.linkId, this.data);
  final String linkId;
  final Uint8List data;
}

/// A link closed, or an attempt that never became one ended ([linkId] is then new to us).
class NearbyLinkGone extends NearbyEvent {
  const NearbyLinkGone(this.linkId, this.reason, {this.peerId});
  final String linkId;
  final String reason;
  final String? peerId;
}

class NearbyRadio {
  NearbyRadio();

  static const _channel = MethodChannel('dialog/nearby');
  static const _events = EventChannel('dialog/nearby/events');

  static bool get platformSupported => !kIsWeb && (Platform.isAndroid || Platform.isIOS);

  /// Android shows a question that turns Bluetooth on; on iOS only the user can do it.
  bool get canEnable => Platform.isAndroid;

  Stream<NearbyEvent> get events => _events.receiveBroadcastStream().map(NearbyEvent.parse).where((e) => e != null).cast<NearbyEvent>();

  /// The same words as [NearbyPower.power]. Never asks the user for anything.
  Future<String> power() async {
    final m = await _channel.invokeMapMethod<Object?, Object?>('state') ?? const {};
    if (m['supported'] != true) return 'unsupported';
    return m['power'] is String ? m['power'] as String : 'unsupported';
  }

  Future<bool> requestPermission() async => await _channel.invokeMethod<bool>('requestPermission') ?? false;
  Future<bool> requestEnable() async => await _channel.invokeMethod<bool>('requestEnable') ?? false;

  /// On iOS this shows the permission prompt if the user was never asked.
  Future<void> start({bool advertise = true, bool scan = true}) => _channel.invokeMethod('start', {'advertise': advertise, 'scan': scan});
  Future<void> stop() => _channel.invokeMethod('stop');
  Future<void> connect(String peerId) => _channel.invokeMethod('connect', {'peerId': peerId});

  /// Completes once the other phone has the bytes; throws when the link closed first.
  Future<void> send(String linkId, Uint8List data) => _channel.invokeMethod('send', {'linkId': linkId, 'data': data});
  Future<void> close(String linkId) => _channel.invokeMethod('close', {'linkId': linkId});

  static bool? _wantsLocation;

  /// Android 11 and older, where a scan counts as reading the location: the permission asked
  /// for is the location one, and nothing is found while the phone's Location switch is off.
  Future<bool> scanNeedsLocation() async => _wantsLocation ??= Platform.isAndroid && await _androidSdk() <= 30;

  /// The phone's Location switch keeps this phone from finding others.
  Future<bool> locationOff() async {
    try {
      return await scanNeedsLocation() && !await Geolocator.isLocationServiceEnabled();
    } catch (_) {
      return false;
    }
  }

  /// Unknown counts as recent: then nothing is said about the location.
  static Future<int> _androidSdk() async {
    try {
      final r = await Process.run('getprop', ['ro.build.version.sdk']);
      return int.tryParse('${r.stdout}'.trim()) ?? 99;
    } catch (_) {
      return 99;
    }
  }
}
