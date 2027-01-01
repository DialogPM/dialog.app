// Call privacy settings (port of the desktop's call settings): "Allow calls" turns every call of
// this account off (the core does not ring and tells callers we do not accept calls), "relay
// only" sends every call through the TURN relay so no peer learns our IP address. The settings
// live in the core and are synced to our other devices; callSettings mirrors them. "Use less data
// for calls" is synced the same way and applied as bitrate caps (state/call_audio.dart).

import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter_webrtc/flutter_webrtc.dart' show WebRTC;

import '../app/globals.dart';
import '../core/backend.dart';
import '../core/call_rules.dart';
import '../l10n/i18n.dart';
import '../services/device_class.dart' show phoneModel;
import '../widgets/toast.dart';

final callSettings = ValueNotifier<CallSettings>(CallSettings.defaults);

void applyCallSettings(CallSettings s) {
  callSettings.value = s;
  unawaited(applyEchoRule(s.rules));
}

/// How the server's operator wants calls to be set up.
CallRules callRules() => callSettings.value.rules;

/// Android: a phone of a listed model leaves its own echo cancellation and noise suppression off,
/// and the call library does both. The library takes this once, before it is used for anything:
/// after a call in this run of the app a change waits for the next start, when these settings are
/// read from the core before any call.
Future<void> applyEchoRule(CallRules rules, {bool? android}) async {
  if (!(android ?? (!kIsWeb && Platform.isAndroid)) || WebRTC.initialized || !rules.softwareEcho(phoneModel)) return;
  try {
    await WebRTC.initialize(options: {'androidUseHardwareAudioProcessing': false});
  } catch (e) {
    debugPrint('software echo cancellation: $e');
  }
}

bool callsAllowed() => callSettings.value.allowCalls;

/// Every call goes through the TURN relay only (the user's choice or the server's policy).
bool relayOnlyCalls() => callSettings.value.callsRelayOnly;

/// The user's own relay-only choice, whatever the server's policy for calls: direct file
/// transfers follow it.
bool ownRelayOnly() => callSettings.value.relayOnly;

/// The server's operator has calls with people who are not our contacts go through the TURN
/// relay only (the core's `relay_strangers`, from the server's settings; off by default).
bool relayStrangerCalls() => callSettings.value.relayStrangers;

/// "Use less data for calls" (applied by the call states as bitrate caps).
LowData lowDataCalls() => callSettings.value.lowData;

Future<void> loadCallSettings() async {
  try {
    applyCallSettings(await backend.getCallSettings());
  } catch (_) {
    // Older core: the defaults (calls on, direct allowed).
    applyCallSettings(CallSettings.defaults);
  }
}

Future<void> setCallSettings({bool? allowCalls, bool? relayOnly, LowData? lowData, CallsFrom? callsFrom}) async =>
    applyCallSettings(await backend.setCallSettings(allowCalls: allowCalls, relayOnly: relayOnly, lowData: lowData, callsFrom: callsFrom));

/// Calls are off: tells the user where to turn them on. Returns false when calls are allowed.
bool blockedByCallSettings() {
  if (callsAllowed()) return false;
  showToast(tr('call.callsOffHint'));
  return true;
}
