// Hidden accounts close by themselves (back to the start screen) according to their own
// setting, kept in their encrypted data (chat-core engine/sensitive.rs): after some time in the
// background, when the app lock comes on, or only with "Switch account". Listed accounts are
// never closed by this. Same rules as the desktop app (app/src/lib/hiddenClose.ts).

import 'dart:async';

import 'package:flutter/foundation.dart';

import '../app/globals.dart';
import '../services/boot_clock.dart';
import 'calls.dart' show callState;
import 'profiles.dart' show switchAccount;

@immutable
class HiddenCloseState {
  const HiddenCloseState({this.hidden = false, this.policy = 'bg60', this.options = const []});

  /// The open account is saved on this phone and hidden from the start screen.
  final bool hidden;

  /// "bg0" | "bg60" | "bg300" | "lock" | "manual"
  final String policy;
  final List<String> options;
}

final hiddenClose = ValueNotifier<HiddenCloseState>(const HiddenCloseState());

/// Seconds in the background after which [policy] closes the account (null: not by time).
int? backgroundSeconds(String policy) => switch (policy) {
  'bg0' => 0,
  'bg60' => 60,
  'bg300' => 300,
  _ => null,
};

/// Whether an account hidden [hidden] with [policy] closes after [away] in the background.
bool closesAfter(bool hidden, String policy, Duration away) {
  final secs = backgroundSeconds(policy);
  return hidden && secs != null && away >= Duration(seconds: secs);
}

/// Whether the app lock coming on closes the account instead.
bool closesOnLock(bool hidden, String policy) => hidden && policy == 'lock';

/// Reads whether the open account is hidden and its policy (start of a session, and after
/// "Show this account on the start screen" changes).
Future<void> loadHiddenClose() async {
  try {
    final current = await backend.currentProfile();
    final hc = await backend.getHiddenClose();
    hiddenClose.value = HiddenCloseState(hidden: current.registered && !current.visible, policy: hc.policy, options: hc.options);
  } catch (e) {
    debugPrint('hidden close: $e');
  }
}

Future<void> setHiddenClosePolicy(String policy) async {
  final hc = await backend.setHiddenClose(policy);
  final s = hiddenClose.value;
  hiddenClose.value = HiddenCloseState(hidden: s.hidden, policy: hc.policy, options: hc.options);
}

Moment? _hiddenAt;
Timer? _timer;
bool _closing = false;

/// Closes the open hidden account now: back to the start screen (it stays on this phone).
/// Never during a call (that would hang it up): then at the next return to the app.
Future<void> closeHiddenNow() async {
  if (_closing || !hiddenClose.value.hidden || callState.value != null) return;
  _closing = true;
  _timer?.cancel();
  try {
    await switchAccount();
    hiddenClose.value = const HiddenCloseState();
  } finally {
    _closing = false;
  }
}

/// The app went to the background.
void hiddenCloseOnHidden() {
  _hiddenAt ??= Moment.now();
  final s = hiddenClose.value;
  final secs = backgroundSeconds(s.policy);
  if (!s.hidden || secs == null) return;
  _timer?.cancel();
  if (secs == 0) {
    unawaited(closeHiddenNow());
  } else {
    // Fires only while the system lets the app run in the background; otherwise the check at
    // the return to the app ([hiddenCloseOnVisible]) does it.
    _timer = Timer(Duration(seconds: secs), () => unawaited(closeHiddenNow()));
  }
}

/// The app is back. Returns true when the account is being closed (the caller then skips the
/// app lock: the start screen asks for a password anyway).
bool hiddenCloseOnVisible() {
  _timer?.cancel();
  _timer = null;
  final at = _hiddenAt;
  _hiddenAt = null;
  final s = hiddenClose.value;
  if (at != null && closesAfter(s.hidden, s.policy, at.until(Moment.now())) && callState.value == null) {
    unawaited(closeHiddenNow());
    return true;
  }
  return false;
}
