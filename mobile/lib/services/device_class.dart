// How much this device can carry. A cheap phone (3 GB of memory or less) keeps fewer decrypted
// files and decoded images in memory, decodes images at the size they are shown, and has the
// core check passwords one derivation at a time (crates/chat-core/src/device.rs). Everything
// else is the same on every device.
//
// The phone says it at startup (DialogActivity.kt / AppDelegate.swift, channel "dialog/device");
// one that does not answer is a normal one. [deviceClassOverride] is where a setting would put
// the user's own choice.

import 'dart:convert';
import 'dart:io';
import 'dart:math';

import 'package:flutter/foundation.dart';
import 'package:flutter/painting.dart';
import 'package:flutter/services.dart';

import '../core/backend.dart' show Invoker;
import 'network_type.dart';

enum DeviceClass { normal, lowMemory }

const _channel = MethodChannel('dialog/device');

DeviceClass _detected = DeviceClass.normal;
bool _weakest = false;

/// Taken instead of what the phone said, when set. Followed by [applyDeviceClass].
DeviceClass? deviceClassOverride;

DeviceClass get deviceClass => deviceClassOverride ?? _detected;
bool get lowMemoryDevice => deviceClass == DeviceClass.lowMemory;

/// Of the low-memory devices, the ones with 2 GB or less (Android only): their camera starts at
/// the smallest useful picture (state/call_video.dart).
bool get weakestDevice => lowMemoryDevice && _weakest;

/// The phone's model as it names itself ("SM-A125F", "iPhone12,1"), for the server's rules by model
/// (core/call_rules.dart); null when it does not say.
String? phoneModel;

/// Whether an Android phone's chip encodes VP9 itself (its list of codecs has such an encoder);
/// asked with the first video call. False elsewhere, and when the phone does not answer.
Future<bool> hardwareVp9Encoder() => _ask('hardwareVp9Encoder');

/// Asks the phone. Never throws.
Future<void> detectDeviceClass() async {
  if (kIsWeb || !(Platform.isAndroid || Platform.isIOS)) return;
  await readDeviceClass();
}

@visibleForTesting
Future<void> readDeviceClass() async {
  try {
    _detected = await _channel.invokeMethod<bool>('lowMemory') == true ? DeviceClass.lowMemory : DeviceClass.normal;
  } catch (_) {
    _detected = DeviceClass.normal;
  }
  _weakest = await _ask('veryLowMemory');
  phoneModel = (await NetworkType.device()).model;
}

/// A yes-or-no question to the phone; one that does not know it (iOS has neither) says no.
Future<bool> _ask(String method) async {
  try {
    return await _channel.invokeMethod<bool>(method) == true;
  } catch (_) {
    return false;
  }
}

/// Decoded images kept in memory on a low-memory device (Flutter keeps 1000, up to 100 MB).
const kLowMemoryImageCacheBytes = 30 * 1024 * 1024;
const kLowMemoryImageCacheCount = 150;
const _imageCacheBytes = 100 * 1024 * 1024;
const _imageCacheCount = 1000;

/// Puts the device class into effect: the limits of the image cache, and the core, which is
/// told through [invoke] before it starts. Never throws.
Future<void> applyDeviceClass(Invoker invoke) async {
  final low = lowMemoryDevice;
  PaintingBinding.instance.imageCache
    ..maximumSizeBytes = low ? kLowMemoryImageCacheBytes : _imageCacheBytes
    ..maximumSize = low ? kLowMemoryImageCacheCount : _imageCacheCount;
  try {
    await invoke('set_low_memory', jsonEncode({'on': low}));
  } catch (e) {
    debugPrint('device class: $e');
  }
}

/// Decoded images are never larger than this on their longest side (enough for the lightbox).
const kMaxDisplaySide = 4096;

/// [kMaxDisplaySide], or the longest side of the screen (in pixels) on a low-memory device.
int get maxDisplaySide {
  if (!lowMemoryDevice) return kMaxDisplaySide;
  var side = 0.0;
  for (final d in PlatformDispatcher.instance.displays) {
    side = max(side, d.size.longestSide);
  }
  // A display that does not say its size: a common one.
  return side < 1 ? 1600 : min(side.ceil(), kMaxDisplaySide);
}

/// The width to decode an image at for a box of [width] x [height] logical pixels that it covers
/// (BoxFit.cover). [ratio]: the image's width / height, when known. [normal]: the width used
/// where memory is no concern, never exceeded.
int coverDecodeWidth({required int normal, required double width, required double height, required double devicePixelRatio, double? ratio}) {
  if (!lowMemoryDevice) return normal;
  // A wide image fills the height of the box and is cut at the sides.
  final shown = ratio == null || ratio <= 0 ? width : max(width, height * ratio);
  return min(normal, max(1, (shown * devicePixelRatio).ceil()));
}
