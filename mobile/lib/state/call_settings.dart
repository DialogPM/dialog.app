// Call privacy settings (port of the desktop's call settings): "Allow calls" turns every call of
// this account off (the core does not ring and tells callers we do not accept calls), "relay
// only" sends every call through the TURN relay so no peer learns our IP address. The settings
// live in the core and are synced to our other devices; callSettings mirrors them. "Use less data
// for calls" is synced the same way and applied as bitrate caps (state/call_audio.dart).

import 'package:flutter/foundation.dart';

import '../app/globals.dart';
import '../core/backend.dart';
import '../l10n/i18n.dart';
import '../widgets/toast.dart';

final callSettings = ValueNotifier<CallSettings>(CallSettings.defaults);

void applyCallSettings(CallSettings s) => callSettings.value = s;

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
