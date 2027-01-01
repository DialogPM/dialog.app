// Picture-in-picture of video calls (services/call_pip.dart): tells the system when a video call
// is in progress, which video the floating window shows and its shape, and handles the window's
// Mute / Hang up buttons (Android). One-to-one call first, otherwise the group call.
//
// The window shows the other side's picture: the shared screen (16:9) or the camera (9:16, a
// phone held upright). In a group call, a shared screen first, else the first camera that is on.
// A call without any video of the others (a voice call, the others' cameras off) has no window:
// the ongoing call notification stays the way back. On iOS neither has a call without captures: the
// system draws that window, so the app cannot keep it out of them (on Android it is the app's own).

import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter_webrtc/flutter_webrtc.dart';

import '../l10n/i18n.dart';
import '../services/call_pip.dart';
import 'calls.dart';
import 'group_calls.dart';

/// What the floating window shows: [stream] (its first video track), [screen]: a shared screen.
@immutable
class PipSource {
  const PipSource({required this.stream, required this.screen, required this.name, this.version = 0});
  final MediaStream stream;
  final bool screen;
  /// Whose picture it is.
  final String name;
  /// Bumped when a track was added to the same stream (the renderer binds it again).
  final int version;

  String? get trackId {
    final tracks = stream.getVideoTracks();
    return tracks.isEmpty ? null : tracks.first.id;
  }
}

/// Shape of the window: (width, height).
(int, int) pipShape({required bool screen}) => screen ? (16, 9) : (9, 16);

/// The picture for the window now, null when there is none to show.
PipSource? pipSourceOf(CallState? call, GroupCallUi? group, {bool? ios}) {
  if (call != null) {
    if (!call.inProgress || call.remoteStream == null) return null;
    if (call.privacy.protected && (ios ?? Platform.isIOS)) return null;
    if (call.remoteScreen) return PipSource(stream: call.remoteStream!, screen: true, name: call.peerName, version: call.streamVersion);
    final camera = call.videoShown && call.remoteCameraOn && call.remoteStream!.getVideoTracks().isNotEmpty;
    return camera ? PipSource(stream: call.remoteStream!, screen: false, name: call.peerName, version: call.streamVersion) : null;
  }
  if (group == null || group.phase != GroupCallPhase.active) return null;
  if (group.privacy.protected && (ios ?? Platform.isIOS)) return null;
  final peers = group.peers.values.toList();
  for (final p in peers) {
    if (p.showsScreen) return PipSource(stream: p.stream!, screen: true, name: p.name);
  }
  for (final p in peers) {
    if (p.showsVideo) return PipSource(stream: p.stream!, screen: false, name: p.name);
  }
  return null;
}

/// The window is wanted: a call whose other side sends a picture, not ringing.
bool pipWanted({required bool hasCall, required bool incoming, required bool hasPicture}) => hasCall && !incoming && hasPicture;

({bool active, bool muted, bool screen, String? trackId})? _sent;

/// Starts following the calls (call_system.dart). Android and iOS only.
void initCallPip() {
  if (!CallPip.supported) return;
  CallPip.onMute = (muted) {
    if (callState.value != null) {
      setCallMuted(muted);
    } else if (groupCallState.value != null) {
      setGroupMuted(muted);
    }
  };
  CallPip.onHangUp = () {
    if (callState.value != null) {
      unawaited(hangUp());
    } else if (groupCallState.value != null) {
      unawaited(leaveGroupCall());
    }
  };
  callState.addListener(_sync);
  groupCallState.addListener(_sync);
}

void _sync() {
  final call = callState.value;
  final group = groupCallState.value;
  final source = pipSourceOf(call, group);
  final incoming = call != null ? call.phase == CallPhase.incoming : group?.phase == GroupCallPhase.incoming;
  final active = pipWanted(hasCall: call != null || group != null, incoming: incoming, hasPicture: source != null);
  final muted = call?.muted ?? group?.muted ?? false;
  final next = (active: active, muted: muted, screen: source?.screen ?? false, trackId: active ? source?.trackId : null);
  if (next == _sent) return;
  // Nothing was ever sent and nothing is wanted: no need to wake the native side.
  if (_sent == null && !active) return;
  _sent = next;
  final (w, h) = pipShape(screen: next.screen);
  unawaited(CallPip.update(
    active: active,
    muted: muted,
    width: w,
    height: h,
    trackId: next.trackId,
    mute: tr('call.mute'),
    unmute: tr('call.unmute'),
    hangUp: tr('call.end'),
  ));
}
