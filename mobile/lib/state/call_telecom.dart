// Android: keeps the system's telephony framework (services/telecom.dart) in step with the call
// in progress, 1:1 or group, whatever started it. One call at a time is registered: the one-to-one
// call while there is one, otherwise the group call (ids as on iOS: the call id, or
// "g:<conversation id>").
//
// What the system does to the call comes back here: answered or hung up from a car kit or a
// headset, put on hold by a phone call (we mute; unmuting takes the call back), refused as busy
// when the phone cannot take another call. When the system does not take a call, the call goes
// on as before and is not offered again.
//
// What the system is told follows the call settings (state/call_identity.dart): the peer's or
// the group's name only with "Show who is calling"; a one-to-one call is logged in the phone's
// call log under the peer's reference only with "Calls in the phone's call history".

import 'dart:async';

import 'package:flutter_webrtc/flutter_webrtc.dart';

import '../l10n/i18n.dart';
import '../services/telecom.dart';
import 'call_identity.dart';
import 'calls.dart';
import 'group_calls.dart';

/// What the system should know about the call in progress.
/// [handle]: the peer's reference the call is logged under (null: not logged).
typedef TelecomCall = ({String id, bool incoming, bool active, bool video, bool muted, String name, String? handle});

/// The call to mirror now (null when there is none): the one-to-one call first. [handleOf]
/// gives the reference of a peer for the phone's call log (null or absent: none); group calls
/// are never logged under a reference.
TelecomCall? telecomCallOf(CallState? call, GroupCallUi? group, {required bool showNames, String? Function(String accountId)? handleOf}) {
  if (call != null) {
    return (
      id: call.callId,
      incoming: call.phase == CallPhase.incoming,
      active: call.phase == CallPhase.active,
      video: call.video,
      muted: call.muted,
      name: callScreenName(call.peerName, show: showNames),
      handle: handleOf?.call(call.peerAccountId),
    );
  }
  if (group != null) {
    return (
      id: groupCallKitId(group.conversationId),
      incoming: group.phase == GroupCallPhase.incoming,
      active: group.phase == GroupCallPhase.active,
      video: group.video,
      muted: group.muted,
      name: callScreenName(group.title, show: showNames),
      handle: null,
    );
  }
  return null;
}

/// The call registered (or being registered) with the system.
String? _id;
/// The system answered for [_id] and took it.
bool _registered = false;
bool _activeSent = false;
bool? _muted;
/// The system holds the call (the others' voices are silenced).
bool _onHold = false;
/// Whether our microphone was muted when the hold began (put back when it ends).
bool _mutedBeforeHold = false;
/// Calls the system did not take: not offered again.
final _skipped = <String>{};

/// Whether the microphone is muted after a hold began ([held]) or ended: muted while held,
/// then as it was before the hold (a call muted by its user stays muted).
bool mutedAfterHold({required bool held, required bool mutedBefore}) => held || mutedBefore;

/// Forgets the calls the system did not take once they are over. A group call has the same id
/// every time (`g:<conversation id>`): kept, the next call of that group would never be
/// offered to the system again.
void dropEndedSkips(Set<String> skipped, {required String? callId, required String? groupId}) =>
    skipped.removeWhere((id) => id != callId && id != groupId);

/// Starts following the calls (call_system.dart). Android only.
void initCallTelecom() {
  if (!Telecom.supported) return;
  Telecom.onAnswer = _answered;
  Telecom.onEnd = _ended;
  Telecom.onHold = _held;
  Telecom.onFailed = (id, incoming) {
    if (id != _id) return;
    _forget(id);
    if (incoming) unawaited(_busy(id));
  };
  callState.addListener(_sync);
  groupCallState.addListener(_sync);
}

void _forget(String id) {
  _skipped.add(id);
  if (_skipped.length > 32) _skipped.remove(_skipped.first);
  _id = null;
  _registered = false;
}

void _sync() {
  final group = groupCallState.value;
  dropEndedSkips(_skipped, callId: callState.value?.callId, groupId: group == null ? null : groupCallKitId(group.conversationId));
  final c = telecomCallOf(callState.value, group, showNames: showCallerOn(), handleOf: peerCallHandle);
  final old = _id;
  if (old != null && c?.id != old) {
    _id = null;
    _registered = false;
    unawaited(Telecom.end(old));
  }
  if (c == null || _skipped.contains(c.id)) return;
  if (_id == null) {
    _id = c.id;
    _registered = false;
    _activeSent = false;
    _onHold = false;
    _muted = c.muted;
    unawaited(_register(c));
    return;
  }
  if (!_registered) return;
  if (c.active && !_activeSent) {
    _activeSent = true;
    unawaited(Telecom.active(c.id));
  }
  if (c.muted != _muted) {
    _muted = c.muted;
    unawaited(Telecom.setMuted(c.id, c.muted));
    // Unmuted in the app while held: the call is taken back (the system makes it active),
    // and stays unmuted.
    if (!c.muted && _onHold) {
      _mutedBeforeHold = false;
      _held(c.id, false);
    }
  }
}

Future<void> _register(TelecomCall c) async {
  // The app's name for the system (its list of calling accounts).
  const label = kBrandName;
  final handle = c.handle;
  final host = handle == null ? null : callHandleHost();
  final r = c.incoming
      ? await Telecom.reportIncoming(c.id, name: c.name, video: c.video, label: label, handle: host == null ? null : handle, host: host)
      : await Telecom.startCall(c.id, name: c.name, video: c.video, label: label, handle: host == null ? null : handle, host: host);
  if (_id != c.id) {
    // The call ended (or another took its place) meanwhile.
    if (r == TelecomRegistration.registered) unawaited(Telecom.end(c.id));
    return;
  }
  switch (r) {
    case TelecomRegistration.registered:
      _registered = true;
      _sync();
    case TelecomRegistration.unavailable:
      _forget(c.id);
    case TelecomRegistration.busy:
      _forget(c.id);
      await _busy(c.id);
  }
}

/// The phone cannot take the incoming call [id] now: a one-to-one caller hears that we are busy
/// (a group call just keeps ringing here, as without the system).
Future<void> _busy(String id) async {
  if (callState.value?.callId == id) await declineBusy();
}

void _answered(String id) {
  final call = callState.value;
  if (call != null && call.callId == id) {
    if (call.phase == CallPhase.incoming) unawaited(acceptCall());
    return;
  }
  final group = groupCallState.value;
  if (group != null && groupCallKitId(group.conversationId) == id && group.phase == GroupCallPhase.incoming) {
    unawaited(joinGroupCall(group.conversationId));
  }
}

void _ended(String id) {
  if (id == _id) {
    // Already gone on the system's side.
    _id = null;
    _registered = false;
    _skipped.add(id);
  }
  final call = callState.value;
  if (call != null && call.callId == id) {
    unawaited(hangUp());
    return;
  }
  final group = groupCallState.value;
  if (group != null && groupCallKitId(group.conversationId) == id) unawaited(leaveGroupCall());
}

/// On hold (a phone call was answered) neither side hears the other: our microphone is muted
/// and the others' voices are silenced until the call is taken back. The microphone is then
/// as it was before the hold: a call we had muted stays muted.
void _held(String id, bool held) {
  if (id != _id || held == _onHold) return;
  _onHold = held;
  final call = callState.value;
  if (call != null && call.callId == id) {
    if (held) _mutedBeforeHold = call.muted;
    setCallMuted(mutedAfterHold(held: held, mutedBefore: _mutedBeforeHold));
    _silence([call.remoteStream], held);
    return;
  }
  final group = groupCallState.value;
  if (group != null && groupCallKitId(group.conversationId) == id) {
    if (held) _mutedBeforeHold = group.muted;
    setGroupMuted(mutedAfterHold(held: held, mutedBefore: _mutedBeforeHold));
    _silence([for (final p in group.peers.values) p.stream], held);
  }
}

void _silence(List<MediaStream?> streams, bool held) {
  for (final stream in streams) {
    for (final t in stream?.getAudioTracks() ?? const <MediaStreamTrack>[]) {
      t.enabled = !held;
    }
  }
}
