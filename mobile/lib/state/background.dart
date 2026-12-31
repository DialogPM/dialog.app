// Battery: while the app is in the background and not in a call, the core closes its server
// connection (whose ping every 25 s keeps the phone's radio awake) and pushes bring new messages
// and calls (chat-core engine/net.rs set_background). During a call the connection stays open,
// in the background too: the call's signaling goes through it. Builds without push keep the
// connection open as well (nothing else would bring new messages), and so does a phone with
// auto-answer on (state/auto_answer.dart): the offer must arrive with the screen off and be
// answered at once, without waiting for a push.

import 'dart:async';

import '../app/globals.dart';
import '../services/push.dart';
import 'auto_answer.dart' show autoAnswerOnline;
import 'calls.dart';
import 'group_calls.dart';

bool _hidden = false;
bool? _sent;

/// Follows calls starting and ending (called once at startup).
void initBackgroundNetworking() {
  callState.addListener(_apply);
  groupCallState.addListener(_apply);
  autoAnswerOnline.addListener(_apply);
}

/// The app was hidden (true) or shown again (false).
void setAppHidden(bool hidden) {
  _hidden = hidden;
  _apply();
  // Presence: hidden means the user is not looking at the app, so they do not show online
  // (also during a call in the background).
  try {
    unawaited(backend.setPresenceActive(!hidden).catchError((Object _) {}));
  } catch (_) {}
}

/// Whether push works here is known now (it is not yet when the app has just started): an app
/// that was left meanwhile suspends its connection after all.
void pushAvailabilityKnown() {
  if (_hidden) _apply();
}

void _apply() {
  final inCall = callState.value != null || groupCallState.value != null;
  // Without push (no Firebase configuration in this build, or Google services missing) nothing
  // would wake the app for new messages: the connection then stays open in the background.
  final background = _hidden && !inCall && Push.instance.available && !autoAnswerOnline.value;
  if (background == _sent) return;
  _sent = background;
  try {
    // No account open (locked, signed out): nothing to suspend; retried at the next change.
    unawaited(backend.setBackground(background).catchError((Object _) => _sent = null));
  } catch (_) {
    _sent = null;
  }
}
