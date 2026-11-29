// Turning the camera on during a one-to-one call that started as a voice call (calls.dart).
// Port of app/src/lib/callCamera.ts.
//
// The camera's video section is added to the call's peer connection with a "renegotiate" offer
// (the same one a desktop's shared screen uses), so the media stays on the call's DTLS-SRTP
// connection, whose fingerprint travels in the end-to-end encrypted signaling. Nobody's camera
// starts by itself: each side adds its own camera when its user asks for it.
//
// A peer on an older version would answer the offer but never show the video (its call screen
// stays a voice call). So each side says what it can do in the call's first offer / answer
// (`caps`), and the camera starts only when the peer said "camera".

/// What this client can do during a call, sent in the call's offer and its answer:
/// - "camera": shows a camera turned on during a voice call (also in group calls);
/// - "group": follows a one-to-one call into a group call when a person is added (the "move"
///   signal, calls.dart).
const callCaps = ['camera', 'group'];

bool _hasCap(Map<String, dynamic>? data, String cap) {
  final caps = data?['caps'];
  return caps is List && caps.length <= 16 && caps.contains(cap);
}

/// Whether the peer's offer / answer says it shows a camera turned on during a voice call.
/// Missing (an older version) or malformed: no.
bool peerSupportsCamera(Map<String, dynamic>? data) => _hasCap(data, 'camera');

/// Whether the peer's offer / answer says it follows the call into a group call when a person
/// is added. Missing (an older version) or malformed: no.
bool peerSupportsGroup(Map<String, dynamic>? data) => _hasCap(data, 'group');

/// Name of the group created for a call that a person was added to: everyone's name, as all of
/// them will see it (at most 100 characters, the limit of a group name).
String callGroupName(List<String> names) {
  final name = names.map((n) => n.trim()).where((n) => n.isNotEmpty).join(', ');
  if (name.isEmpty) return 'Call';
  final chars = name.runes.toList();
  return chars.length <= 100 ? name : String.fromCharCodes(chars.take(100));
}

final _groupIdRe = RegExp(r'^[0-9a-fA-F-]{36}$');
final _callIdRe = RegExp(r'^[A-Za-z0-9-]{1,64}$');

/// A "move" from the peer: the group and the group call the one-to-one call continues in.
({String groupId, String callId})? moveTarget(Map<String, dynamic>? data) {
  final groupId = data?['group_id'];
  final callId = data?['call_id'];
  if (groupId is! String || callId is! String) return null;
  if (!_groupIdRe.hasMatch(groupId) || !_callIdRe.hasMatch(callId)) return null;
  return (groupId: groupId, callId: callId);
}

/// The peer's offer arrived while ours waits for its answer (both sides changed the call at
/// once). The callee gives way (it withdraws its offer and answers the peer's); the caller keeps
/// its offer and ignores the peer's, which the callee then answers.
enum OfferClash {
  /// No offer of ours is waiting: answer the peer's.
  none,
  /// Withdraw ours, answer the peer's, offer again afterwards.
  yield_,
  /// Ignore the peer's.
  ignore,
}

OfferClash offerClash({required bool ourOfferPending, required bool outgoing}) {
  if (!ourOfferPending) return OfferClash.none;
  return outgoing ? OfferClash.ignore : OfferClash.yield_;
}

/// The call screen shows the video layout (the peer's picture full screen, ours in a corner).
bool videoLayout({required bool video, required bool cameraOn, required bool remoteCameraOn}) =>
    video || cameraOn || remoteCameraOn;
