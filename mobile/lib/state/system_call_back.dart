// Calling back from the phone's own call history ("Calls in the phone's call history",
// state/call_identity.dart): a tap on one of our calls in iPhone's Recents or in Android's call
// log starts (or brings up) the app with the reference the call was listed under, and whether a
// video call was asked for (services/callkit.dart, services/telecom.dart).
//
// The request waits until the app is on screen, signed in, unlocked and on its main screen (it
// may have been started for it, or be behind the app lock; a call is never started from the
// background, where the microphone is refused), then the reference is resolved to an account
// (an account number is looked up like the dial pad does, an account id is used as it is), its
// direct chat is opened and the call is started there, as the chat's own call buttons do.
// Anything that does not lead to someone we can call (a group call, an unknown or blocked
// account, ourselves, calls turned off) just leaves the app open, without error messages.

import 'dart:async';

import 'package:flutter/foundation.dart';

import '../app/globals.dart';
import '../app/nav.dart';
import '../services/callkit.dart';
import '../services/telecom.dart';
import 'call_identity.dart';
import 'call_settings.dart' show callsAllowed;
import 'calls.dart';
import 'events.dart' show appInForeground;
import 'group_calls.dart' show groupCallState;

class SystemCallBack {
  ({String ref, bool video})? _pending;
  bool _home = false;
  bool _busy = false;

  /// Starts listening (main.dart); Android also asks for a request that started the app.
  void start() {
    CallKit.onCallBack = take;
    Telecom.onCallBack = take;
    if (Telecom.supported) unawaited(Telecom.takeCallBack());
  }

  /// A call-back asked for by the system; the newest request wins.
  void take(String ref, bool video) {
    _pending = (ref: ref, video: video);
    unawaited(drain());
  }

  /// The main screen is (no longer) showing: requests are handled only there.
  void home(bool showing) {
    _home = showing;
    if (showing) unawaited(drain());
  }

  /// Handles the waiting request, if the app is signed in, unlocked and on its main screen.
  Future<void> drain() async {
    final p = _pending;
    if (p == null || _busy || !_home || !appInForeground || appData.locked || appData.appState?.ready != true) return;
    _pending = null;
    _busy = true;
    try {
      await _call(p.ref, p.video);
    } catch (e) {
      debugPrint('call back: $e');
    } finally {
      _busy = false;
    }
  }

  Future<void> _call(String ref, bool video) async {
    final target = parseCallBackRef(ref);
    if (target == null) return;
    final accountId = await _accountOf(target);
    if (accountId == null || accountId == appData.appState?.account?.accountId) return;
    if (appData.contacts[accountId]?.blocked ?? false) return;
    final conv = await backend.openDirectConversation(accountId);
    store.upsertConversation(conv);
    openChat(conv.id);
    // Already in a call, or calls turned off: the chat is open, nothing more.
    if (callState.value != null || groupCallState.value != null || !callsAllowed()) return;
    await startCall(conv.id, video: video);
  }

  Future<String?> _accountOf(CallBackTarget t) async {
    final id = t.accountId;
    if (id != null) return id;
    final number = t.number;
    if (number == null) return null;
    for (final c in appData.contacts.values) {
      if (c.number == number) return c.accountId;
    }
    // Someone not in our contacts: the same lookup as the dial pad.
    final found = await backend.findAccount(number);
    if (found == null || found.isMe) return null;
    return found.accountId;
  }
}

final systemCallBack = SystemCallBack();
