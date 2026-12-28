// Media settings (port of the desktop's lib/mediaSettings.ts): the quality photos are sent in
// (standard: up to 2560 px; high: up to 4096 px, less compression; metadata is removed in both;
// videos are also shrunk to 720p in standard quality) and which received media
// download by themselves, on Wi-Fi and on mobile data. They live in the core
// (engine/media_settings.rs) and are synced to our other devices; mediaSettings mirrors them.
// Whether the phone is on mobile data is told to the core at session start, when the app comes
// back and every few minutes while it runs (services/network_type.dart has no change events).

import 'dart:async';

import 'package:flutter/foundation.dart';

import '../app/globals.dart';
import '../core/backend.dart';
import '../services/network_type.dart';

final mediaSettings = ValueNotifier<MediaSettings>(MediaSettings.defaults);

Timer? _timer;

void applyMediaSettings(MediaSettings s) => mediaSettings.value = s;

Future<void> loadMediaSettings() async {
  try {
    applyMediaSettings(await backend.getMediaSettings());
  } catch (_) {
    // Older core: the defaults (photos and voice messages always, the rest never).
    applyMediaSettings(MediaSettings.defaults);
  }
}

Future<void> setHighQuality(bool on) async => applyMediaSettings(await backend.setMediaSettings(highQuality: on));

Future<void> setAutoRule(String kind, {bool? wifi, bool? cellular}) async =>
    applyMediaSettings(await backend.setMediaSettings(kind: kind, wifi: wifi, cellular: cellular));

/// Tells the core whether the phone is on mobile data now.
Future<void> syncNetworkMetered() async {
  try {
    final cellular = await NetworkType.isCellular();
    if (cellular != mediaSettings.value.metered) applyMediaSettings(await backend.setNetworkMetered(cellular));
  } catch (_) {
    // Older core: nothing to tell.
  }
}

/// Session start: loads the settings and keeps the network kind current.
void startMediaSettings() {
  unawaited(loadMediaSettings().then((_) => syncNetworkMetered()));
  _timer?.cancel();
  _timer = Timer.periodic(const Duration(minutes: 2), (_) => unawaited(syncNetworkMetered()));
}
