// What a call shows besides the media (port of the desktop's call extras): emoji reactions that
// float over the sender's tile for a few seconds, the active speaker of the speaker view (with
// hysteresis, so the big tile does not jump at every word), the queue of raised hands and the
// "lower your hand?" hint. Pure logic, used by state/group_calls.dart and state/calls.dart.

import 'dart:async';

import 'package:flutter/foundation.dart';

/// The reactions offered at once; the picker has the rest.
const quickReactions = ['👍', '❤️', '😂', '😮', '👏', '🎉'];

/// Reactions we send per window (the core drops more from one device: engine/group_calls.rs).
const reactionsPerWindow = 5;
const reactionWindow = Duration(seconds: 3);

/// How long a reaction floats.
const reactionShown = Duration(seconds: 3);

/// At most this many reactions float at once (the oldest go first).
const _maxShown = 12;

/// The speaker view changes its big tile only after someone else spoke this long.
const speakerHold = Duration(milliseconds: 1500);

/// Speaking this long with a raised hand suggests lowering it.
const lowerHandAfter = Duration(seconds: 5);

/// A pause this short does not end "speaking" for the hint (the levels come in every ~0.7 s).
const _speechGap = Duration(milliseconds: 1600);

/// At most `max` events in any `window`; an event is counted only when it is let through.
class BurstLimit {
  BurstLimit({this.max = reactionsPerWindow, this.window = reactionWindow});
  final int max;
  final Duration window;
  final _times = <int>[];

  bool take([int? now]) {
    final t = now ?? DateTime.now().millisecondsSinceEpoch;
    _times.removeWhere((x) => t - x >= window.inMilliseconds);
    if (_times.length >= max) return false;
    _times.add(t);
    return true;
  }
}

@immutable
class CallReaction {
  const CallReaction({required this.id, required this.sender, required this.emoji, required this.count, required this.until});

  final int id;
  /// Whose: a participant's key ("account:device"), or "me".
  final String sender;
  final String emoji;
  /// The same emoji from the same sender while it floats: "👍 ×4".
  final int count;
  final int until;

  String get label => count > 1 ? '$emoji ×$count' : emoji;
}

/// The reactions floating right now. The same emoji again from the same sender adds to the one
/// shown and restarts its time.
class CallReactions extends ValueNotifier<List<CallReaction>> {
  CallReactions() : super(const []);

  int _next = 0;
  Timer? _timer;

  void add(String sender, String emoji, {int? now}) {
    final t = now ?? DateTime.now().millisecondsSinceEpoch;
    final until = t + reactionShown.inMilliseconds;
    final list = value.where((r) => r.until > t).toList();
    final i = list.indexWhere((r) => r.sender == sender && r.emoji == emoji);
    if (i >= 0) {
      final r = list.removeAt(i);
      list.add(CallReaction(id: r.id, sender: sender, emoji: emoji, count: r.count + 1, until: until));
    } else {
      list.add(CallReaction(id: _next++, sender: sender, emoji: emoji, count: 1, until: until));
    }
    while (list.length > _maxShown) {
      list.removeAt(0);
    }
    value = list;
    if (now == null) _schedule();
  }

  /// Drops what has floated long enough.
  void expire([int? now]) {
    final t = now ?? DateTime.now().millisecondsSinceEpoch;
    final left = value.where((r) => r.until > t).toList();
    if (left.length != value.length) value = left;
  }

  void _schedule() {
    _timer?.cancel();
    if (value.isEmpty) return;
    final next = value.map((r) => r.until).reduce((a, b) => a < b ? a : b);
    final wait = next - DateTime.now().millisecondsSinceEpoch;
    _timer = Timer(Duration(milliseconds: wait < 0 ? 0 : wait + 20), () {
      expire();
      _schedule();
    });
  }

  void clear() {
    _timer?.cancel();
    _timer = null;
    if (value.isNotEmpty) value = const [];
  }

  @override
  void dispose() {
    _timer?.cancel();
    super.dispose();
  }
}

/// Who is the active speaker: someone who starts speaking takes the place only after
/// [speakerHold] of it, while the current one is quiet; the current one keeps it while speaking.
class ActiveSpeaker {
  ActiveSpeaker({this.hold = speakerHold});
  final Duration hold;
  String? current;
  String? _candidate;
  int _since = 0;

  /// [speaking]: who speaks now; [present]: everyone who may be shown (in call order).
  String? update(Iterable<String> speaking, List<String> present, int now) {
    if (current != null && !present.contains(current)) current = null;
    final talking = speaking.where(present.contains).toList();
    if (current == null) {
      current = talking.isNotEmpty ? talking.first : (present.isEmpty ? null : present.first);
      _candidate = null;
      return current;
    }
    if (talking.contains(current) || talking.isEmpty) {
      _candidate = null;
      return current;
    }
    final next = talking.first;
    if (_candidate != next) {
      _candidate = next;
      _since = now;
    } else if (now - _since >= hold.inMilliseconds) {
      current = next;
      _candidate = null;
    }
    return current;
  }
}

/// The big tile of the speaker view: the one pinned here, else a screen being shared, else the
/// active speaker.
String? mainTile({String? pinned, String? sharer, String? active, required List<String> present}) {
  if (pinned != null && present.contains(pinned)) return pinned;
  if (sharer != null && present.contains(sharer)) return sharer;
  if (active != null && present.contains(active)) return active;
  return present.isEmpty ? null : present.first;
}

/// Raised hands in the order they went up: (key, since).
List<String> handQueue(Map<String, int> hands) {
  final list = hands.entries.toList()..sort((a, b) => a.value != b.value ? a.value.compareTo(b.value) : a.key.compareTo(b.key));
  return [for (final e in list) e.key];
}

/// "Lower your hand?": once per raised hand, after [lowerHandAfter] of speaking with it up.
class LowerHandHint {
  int? _since;
  int _last = 0;
  bool _asked = false;

  /// True once, when the hint should be shown now.
  bool update({required bool handUp, required bool speaking, required int now}) {
    if (!handUp) {
      _since = null;
      _asked = false;
      return false;
    }
    if (!speaking) {
      if (_since != null && now - _last > _speechGap.inMilliseconds) _since = null;
      return false;
    }
    _last = now;
    _since ??= now;
    if (!_asked && now - _since! >= lowerHandAfter.inMilliseconds) {
      _asked = true;
      return true;
    }
    return false;
  }
}
