// Voice messages and video messages play inside the chat, one at a time: starting one pauses the
// one that was playing (features/conversation/voice.dart, video_note.dart).

import 'package:flutter/foundation.dart';

Object? _owner;
VoidCallback? _pause;

/// [owner] is about to play; whoever was playing is paused. [pause] is how to stop [owner].
void takePlayback(Object owner, VoidCallback pause) {
  final before = _owner == owner ? null : _pause;
  _owner = owner;
  _pause = pause;
  before?.call();
}

/// [owner] went away.
void releasePlayback(Object owner) {
  if (_owner != owner) return;
  _owner = null;
  _pause = null;
}

/// Something else needs the sound (a recording starts).
void pausePlayback() {
  final pause = _pause;
  _owner = null;
  _pause = null;
  pause?.call();
}
