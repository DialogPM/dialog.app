// Two settings of the phone apps about what the system learns of our calls (Settings → Privacy,
// calls), kept on this device:
//
// - "Show who is calling": the person's name (a group call: the group's) on the system call
//   screen (CallKit, Telecom), on the incoming-call and missed-call notifications and on the
//   outgoing call. Off: "Dialog" there, as before. Message notifications keep their own
//   setting (notification previews).
// - "Calls in the phone's call history": one-to-one calls are listed in the phone's own list of
//   calls (iPhone Recents, Android's call log) under a reference to the peer (their account
//   number when we know it, else their account id), so they can be called back from there
//   (state/system_call_back.dart). Group calls are listed (iPhone) under the app's name only
//   and cannot be called back. Off: nothing reaches that list.
//
// Each is the user's choice when they made one, else the default of the server's operator
// (`defaults` of its /v1/info, through the core's call settings, kept in prefs from the last
// connection), else on. The native sides keep the two values in effect themselves (a VoIP push
// can start the app before Dart runs).

import 'dart:async';

import 'package:flutter/foundation.dart';

import '../app/globals.dart';
import '../brand.g.dart';
import '../core/backend.dart';
import '../services/callkit.dart';
import '../services/telecom.dart';
import 'call_settings.dart';
import 'prefs.dart';

/// A setting of the person's own (null: not chosen), else the server's default, else on.
bool effectiveCallSetting(bool? choice, bool? serverDefault) => choice ?? serverDefault ?? true;

/// "Show who is calling" in effect.
bool showCallerOn([Prefs? p]) {
  final x = p ?? prefs;
  return effectiveCallSetting(x.callShowCaller, x.serverCallShowCaller);
}

/// "Calls in the phone's call history" in effect (whether this phone can do it aside).
bool systemHistoryOn([Prefs? p]) {
  final x = p ?? prefs;
  return effectiveCallSetting(x.callSystemHistory, x.serverCallSystemHistory);
}

/// What the system shows for a call: [name] when "Show who is calling" is on and there is one,
/// otherwise the app's name.
String callScreenName(String? name, {required bool show, String brand = kBrandName}) {
  final n = name?.trim() ?? '';
  return show && n.isNotEmpty ? n : brand;
}

final _numberRe = RegExp(r'^[1-9]\d{15}$');
final _uuidRe = RegExp(r'^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$');

/// The reference a one-to-one call is listed under in the phone's call history: the peer's
/// account number when known, else their account id; null when the history is off (the system
/// then gets the app's name only).
String? callHandleRef({required bool history, String? number, required String accountId}) {
  if (!history) return null;
  final n = number?.replaceAll(RegExp(r'\s'), '') ?? '';
  if (_numberRe.hasMatch(n)) return n;
  return accountId.isEmpty ? null : accountId;
}

/// The handle of a call with [accountId] for the system, as the settings are now.
String? peerCallHandle(String accountId) =>
    callHandleRef(history: systemHistoryOn(), number: appData.contacts[accountId]?.number, accountId: accountId);

/// Host of the server of the open account (Android logs our calls as `sip:<reference>@<host>`).
String? callHandleHost() {
  final url = appData.appState?.account?.serverUrl ?? '';
  final host = Uri.tryParse(url)?.host ?? '';
  return host.isEmpty ? null : host;
}

/// Whom a call-back from the phone's call history is for: an account number or an account id.
typedef CallBackTarget = ({String? number, String? accountId});

/// Reads what the system hands back for a call-back: the reference we listed the call under,
/// possibly as a "sip:" address (Android) or with spaces or dashes added by the phone. Null for
/// anything else (a group call, listed under the app's name).
CallBackTarget? parseCallBackRef(String raw) {
  var s = raw.trim();
  final colon = s.indexOf(':');
  if (colon > 0 && RegExp(r'^[a-zA-Z][a-zA-Z0-9+.-]*$').hasMatch(s.substring(0, colon))) s = s.substring(colon + 1);
  final at = s.indexOf('@');
  if (at >= 0) s = s.substring(0, at);
  try {
    s = Uri.decodeComponent(s).trim();
  } catch (_) {
    return null;
  }
  if (_uuidRe.hasMatch(s)) return (number: null, accountId: s.toLowerCase());
  final digits = s.replaceAll(RegExp(r'[\s\u00a0.()\-]'), '');
  if (_numberRe.hasMatch(digits)) return (number: digits, accountId: null);
  return null;
}

/// Whether this phone can list our calls in its own call history (iPhone: always; Android 10+
/// with the telephony framework; elsewhere never).
final systemHistorySupported = ValueNotifier<bool>(CallKit.supported);

({bool show, bool history})? _sent;

/// Starts following the settings (main.dart): the server's defaults are kept in prefs, and the
/// values in effect go to the native side whenever they change.
void initCallIdentity() {
  if (!CallKit.supported && !Telecom.supported) return;
  callSettings.addListener(_keepServerDefaults);
  container.listen<Prefs>(prefsProvider, (_, p) => _push(p));
  _push(prefs);
  if (Telecom.supported) {
    unawaited(Telecom.historySupported().then((v) => systemHistorySupported.value = v));
  }
}

void _keepServerDefaults() {
  final CallSettings c = callSettings.value;
  // The stand-in of a core that could not say: the defaults kept from before stay.
  if (identical(c, CallSettings.defaults)) return;
  final p = prefs;
  if (p.serverCallShowCaller == c.defaultShowCaller && p.serverCallSystemHistory == c.defaultSystemHistory) return;
  prefsNotifier.update((x) => x.copyWith(serverCallShowCaller: c.defaultShowCaller, serverCallSystemHistory: c.defaultSystemHistory));
}

void _push(Prefs p) {
  final next = (show: showCallerOn(p), history: systemHistoryOn(p));
  if (next == _sent) return;
  _sent = next;
  unawaited(CallKit.setSystemPrefs(showCaller: next.show, history: next.history));
  unawaited(Telecom.setSystemPrefs(showCaller: next.show, history: next.history));
}
