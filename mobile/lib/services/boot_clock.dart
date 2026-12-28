// How long the app was away, for the app lock and for hidden accounts that close by themselves.
//
// The time of day can be changed by whoever holds the phone, so the time away is taken from the
// system's clock since boot, which nobody can set and which goes on while the phone sleeps
// (Dart's own Stopwatch stops then). Where it cannot be read the time of day is used, and one
// that went backwards counts as a long time: the lock comes on.

import 'dart:ffi';
import 'dart:io';

import 'package:flutter/foundation.dart';

// CLOCK_BOOTTIME of Android's kernel; CLOCK_MONOTONIC_RAW of Apple's systems.
const _androidClock = 7;
const _appleClock = 4;

/// Reads a clock into a `timespec`: two C longs, seconds and nanoseconds.
Duration? Function()? _open() {
  final id = Platform.isAndroid ? _androidClock : (Platform.isIOS || Platform.isMacOS ? _appleClock : null);
  if (id == null) return null;
  final libc = DynamicLibrary.process();
  final read = libc.lookupFunction<Int Function(Int, Pointer<Long>), int Function(int, Pointer<Long>)>('clock_gettime');
  final malloc = libc.lookupFunction<Pointer<Long> Function(Size), Pointer<Long> Function(int)>('malloc');
  // Kept for as long as the app runs.
  final time = malloc(2 * sizeOf<Long>());
  if (time == nullptr) return null;
  return () => read(id, time) == 0 ? Duration(seconds: time[0], microseconds: time[1] ~/ 1000) : null;
}

final Duration? Function()? _read = () {
  try {
    return _open();
  } catch (e) {
    debugPrint('boot clock: $e');
    return null;
  }
}();

/// Time since the phone was started, sleep included; null where it cannot be read.
Duration? sinceBoot() => _read?.call();

/// A moment, to tell later how long ago it was.
@immutable
class Moment {
  const Moment(this.wall, this.boot);
  Moment.now() : this(DateTime.now(), sinceBoot());

  final DateTime wall;
  final Duration? boot;

  /// What a time that cannot be told counts as: longer than any limit.
  static const unknown = Duration(days: 36500);

  /// The time from this moment to [now].
  Duration until(Moment now) {
    final a = boot, b = now.boot;
    final passed = a != null && b != null ? b - a : now.wall.difference(wall);
    return passed.isNegative ? unknown : passed;
  }
}
