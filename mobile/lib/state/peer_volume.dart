// How loud each participant of a group call is for us: only on this phone, only for this call
// (dropped when it ends), nobody else is told. The volume is put on the audio tracks we receive
// from them, again whenever their stream is replaced (a pair rebuilt, the media server back).

import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter_webrtc/flutter_webrtc.dart';

import 'group_calls.dart';

/// Twice the normal loudness at most.
const kMaxPeerVolume = 2.0;

@immutable
class PeerVolume {
  const PeerVolume({this.level = 1, this.muted = false});

  /// 1 is as sent.
  final double level;
  final bool muted;

  double get effective => muted ? 0 : level;
}

/// By participant key ([GroupPeer.key]); those not in it are as sent.
final peerVolumes = ValueNotifier<Map<String, PeerVolume>>(const {});

/// What each track was last told, by track id.
final _applied = <String, double>{};
bool _listening = false;

@visibleForTesting
Future<void> Function(double volume, MediaStreamTrack track) applyVolume = Helper.setVolume;

void setPeerVolume(String key, PeerVolume v) {
  if (groupCallState.value == null) return;
  if (!_listening) {
    _listening = true;
    groupCallState.addListener(_sync);
  }
  peerVolumes.value = {...peerVolumes.value, key: PeerVolume(level: v.level.clamp(0, kMaxPeerVolume), muted: v.muted)};
  _sync();
}

void _sync() {
  final call = groupCallState.value;
  if (call == null) {
    groupCallState.removeListener(_sync);
    _listening = false;
    _applied.clear();
    peerVolumes.value = const {};
    return;
  }
  for (final e in peerVolumes.value.entries) {
    for (final track in call.peers[e.key]?.stream?.getAudioTracks() ?? const <MediaStreamTrack>[]) {
      final id = track.id, volume = e.value.effective;
      if (id == null || _applied[id] == volume) continue;
      _applied[id] = volume;
      unawaited(applyVolume(volume, track).catchError((Object err) {
        debugPrint('group call: volume of a participant: $err');
        _applied.remove(id);
      }));
    }
  }
}
