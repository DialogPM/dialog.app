// Work that only counts with the app on screen from its start to its end: the speed tests of
// voice to text and of translation. In the background the system slows the app down or stops it,
// and a fast phone would seem slow.

import 'dart:async';

import 'package:flutter/foundation.dart';

final foreground = Foreground();

class Foreground {
  bool _visible = true;

  /// How many times the app was left.
  int _left = 0;
  Completer<void>? _back;

  /// The app came on screen or left it.
  void visible(bool visible) {
    if (visible == _visible) return;
    _visible = visible;
    if (visible) {
      _back?.complete();
      _back = null;
    } else {
      _left++;
    }
  }

  /// The result of [run] with the app on screen all the while; any other is thrown away, also if
  /// it failed, and [run] is called again once the app is back.
  Future<T> whole<T>(Future<T> Function() run) async {
    while (true) {
      if (!_visible) await (_back ??= Completer<void>()).future;
      final left = _left;
      try {
        final r = await run();
        if (left == _left) return r;
      } catch (_) {
        if (left == _left) rethrow;
      }
      debugPrint('the app was left during a test');
    }
  }

  @visibleForTesting
  void debugReset() {
    _visible = true;
    _back = null;
  }
}
