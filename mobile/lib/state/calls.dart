// One-to-one voice and video calls (port of app/src/store/calls.ts): WebRTC media through
// flutter_webrtc, signaling through the core (end-to-end encrypted over the Signal sessions, see
// crates/chat-core/src/engine/calls.rs). Interoperates with the desktop app.
//
// Caller: offer to every device of the peer -> devices ring and reply "ringing" -> the first
// device that answers gets the call (its device id becomes the target of every later signal)
// and tells its sibling devices to stop ringing. ICE candidates are trickled in batches.
//
// Video: the offer carries `video: true`; both sides send a camera track on the same peer
// connection. Turning the camera off only disables the track and tells the peer with a "media"
// signal, so it shows the avatar instead of black frames.
//
// Screen sharing: the screen travels on the call's single video section (in a video call it
// takes the camera's place; in a voice call the section is added with a "renegotiate" offer).
// "media" `{screen: bool}` tells what the peer's video is; "screen" `{request: true}` asks for
// it, `{declined: true}` says no. A phone on Android shares its own screen too
// (services/screen_share.dart), by itself or when asked; elsewhere (iOS) we answer
// `unsupported: true` when asked.
//
// Camera in a voice call (call_camera.dart): either side can turn its camera on later. Its video
// section is added with a "renegotiate" offer of ours, on the same peer connection, so the call's
// encryption does not change. Each side turns on only its own camera; the peer learns it from
// "media" `{camera: true}` and can then turn on its own. Both sides announce the ability in the
// call's offer / answer (`caps: ["camera"]`): with a peer on an older version, which would never
// show the video, the camera is not started and the user is told why.
//
// Adding a person ([addToCall]): the call continues as a group call on the existing full mesh
// (group_calls.dart), in a group with exactly these people (one that exists, or a new one). We
// start the group call, tell the peer with "move" `{group_id, call_id}`, and the peer joins it by
// itself; the added person gets an ordinary group call it can decline. Each side ends the
// one-to-one call only once its pair with the other is connected in the group call, so the voice
// does not drop; if that does not happen in time the group call is left and this call goes on.
// Only with a peer that announced "group" in `caps`: an older version would drop the "move".
// On iOS the group call takes over this call's entry on the system call screen (CallKit), which
// owns the audio session: ending that entry would cut the sound of the group call.
//
// Calls without captures (call_privacy.dart, [protectCall]): either side asks, in its offer /
// answer (`protect: true`, the setting) or with "protect" `{on: true}`, and both keep the call out
// of screenshots and recordings until it ends. `caps` says "no_capture" where the device can. A
// capture seen here all the same is told with "protect" `{captured}`. When a person is
// added, the group call it continues as is kept out of them too.

import 'dart:async';
import 'dart:io';
import 'dart:math';

import 'package:flutter/foundation.dart';
import 'package:flutter_webrtc/flutter_webrtc.dart';

import '../app/globals.dart';
import '../core/backend.dart';
import '../core/models.dart';
import '../features/calls/call_rating_sheet.dart' show callEndedForRating;
import '../l10n/i18n.dart';
import '../services/auto_answer_service.dart';
import '../services/call_sounds.dart';
import '../services/callkit.dart';
import '../services/network_type.dart';
import '../services/notifications.dart';
import '../services/screen_share.dart';
import '../services/voice_fx.dart';
import '../services/security.dart';
import '../widgets/toast.dart';
import 'actions.dart' show notifyOk, sendMessage;
import 'audio_route.dart';
import 'auto_answer.dart' show autoAnswerVisibleNow, incomingPlan;
import 'call_audio.dart';
import 'call_camera.dart';
import 'call_checks.dart';
import 'call_identity.dart';
import 'call_privacy.dart';
import 'call_reactions.dart';
import 'call_rating.dart';
import 'call_settings.dart';
import 'call_setup.dart';
import 'call_stats.dart';
import 'call_video.dart';
import 'group_calls.dart'
    show
        GroupCallPhase,
        audioLevelOf,
        groupCallState,
        groupCallsOngoing,
        joinGroupCall,
        leaveGroupCall,
        protectGroupCall,
        refreshGroupCall,
        reportGroupCallCapture,
        startGroupCall;
import 'dnd.dart' show dndActive;
import 'notification_profiles.dart' show activeProfile;
import 'events.dart' show appInForeground;

/// Unanswered calls stop ringing after this long.
const _ringTimeout = Duration(seconds: 45);
/// A connection that stays down ("disconnected" / "failed") this long is given up ("Call
/// dropped"). In between, the screen says "Reconnecting…" and the caller restarts ICE (a
/// "reoffer"): a network change, a locked phone that lost Wi-Fi for a moment, etc. should not
/// end the call.
const _disconnectGrace = Duration(seconds: 20);
/// "disconnected" often recovers by itself: the restart waits this long first.
const _restartDelay = Duration(seconds: 2);
/// At most one ICE restart this often while the connection is down.
const _restartEvery = Duration(seconds: 8);
const _iceBatch = Duration(milliseconds: 120);
/// A request to see the peer's screen is given up (button enabled again) after this long.
const _askTimeout = Duration(seconds: 30);
/// A call being moved into a group call goes on as it was if the two of us are not connected
/// there after this long.
const _moveTimeout = Duration(seconds: 25);
/// How long the peer's group and its call may take to reach us after its "move".
const _moveWait = Duration(seconds: 15);
/// People added in one go (a group call holds 8 devices).
const callAddMax = 6;

enum CallPhase { outgoing, incoming, connecting, active }

@immutable
class CallState {
  final String callId;
  final String conversationId;
  final String peerAccountId;
  final String peerName;
  final String? peerAvatar;
  final bool outgoing;
  final CallPhase phase;
  /// Outgoing: the other side's device rings.
  final bool ringing;
  final bool muted;
  /// Video call (the caller asked for video).
  final bool video;
  /// Our camera is sending.
  final bool cameraOn;
  /// The peer's camera is sending.
  final bool remoteCameraOn;
  /// The peer's version shows a camera turned on during a voice call (call_camera.dart); known
  /// once the call is answered.
  final bool peerCanCamera;
  /// Our camera is being turned on (the system may be asking for permission).
  final bool cameraStarting;
  /// The peer's version follows the call into a group call when a person is added.
  final bool peerCanGroup;
  /// The call is being moved into a group call (a person was added).
  final bool moving;
  /// The peer's video is its screen, not its camera.
  final bool remoteScreenOn;
  /// We asked to see the peer's screen and wait for it.
  final bool screenAsked;
  /// We share this phone's screen (it replaces our camera on the wire).
  final bool screenOn;
  /// The peer asked to see our screen (answered with [answerScreenRequest]).
  final bool screenRequest;
  /// Bumped when a remote track arrives (the peer's screen in a voice call): the stream object
  /// may be the same, the renderer binds it again.
  final int streamVersion;
  final MediaStream? localStream;
  final MediaStream? remoteStream;
  final int startedAt;
  final int? connectedAt;
  /// Connection quality while active (call_audio.dart).
  final QualityLevel quality;
  final QualityWho? qualityWho;
  /// Our camera was stopped because the connection could not carry video.
  final bool autoCameraOff;
  /// The video we send is at a lower resolution / frame rate because of the connection.
  final bool videoReduced;
  /// Our live voice effect (services/voice_fx.dart), "none" at the start of every call.
  final String voiceEffect;
  /// AI noise reduction of our microphone (starts from the setting).
  final bool denoise;
  /// The connection of the call in progress went down and is being restored (ICE restart).
  final bool reconnecting;
  /// Whether the call is kept out of captures (call_privacy.dart).
  final CallPrivacy privacy;

  const CallState({
    required this.callId,
    required this.conversationId,
    required this.peerAccountId,
    required this.peerName,
    this.peerAvatar,
    required this.outgoing,
    required this.phase,
    this.ringing = false,
    this.muted = false,
    required this.video,
    required this.cameraOn,
    required this.remoteCameraOn,
    this.peerCanCamera = false,
    this.cameraStarting = false,
    this.peerCanGroup = false,
    this.moving = false,
    this.remoteScreenOn = false,
    this.screenAsked = false,
    this.screenOn = false,
    this.screenRequest = false,
    this.streamVersion = 0,
    this.localStream,
    this.remoteStream,
    required this.startedAt,
    this.connectedAt,
    this.quality = QualityLevel.good,
    this.qualityWho,
    this.autoCameraOff = false,
    this.videoReduced = false,
    this.voiceEffect = 'none',
    this.denoise = false,
    this.reconnecting = false,
    this.privacy = const CallPrivacy(),
  });

  bool get hasCamera => localStream?.getVideoTracks().isNotEmpty ?? false;

  bool get inProgress => phase == CallPhase.connecting || phase == CallPhase.active;

  /// The video layout: a video call, or a voice call in which a camera was turned on.
  bool get videoShown => videoLayout(video: video, cameraOn: cameraOn, remoteCameraOn: remoteCameraOn);

  /// The peer's screen is on the wire and received.
  bool get remoteScreen => remoteScreenOn && (remoteStream?.getVideoTracks().isNotEmpty ?? false);

  CallState copyWith({
    CallPhase? phase,
    bool? ringing,
    bool? muted,
    bool? cameraOn,
    bool? remoteCameraOn,
    bool? peerCanCamera,
    bool? cameraStarting,
    bool? peerCanGroup,
    bool? moving,
    bool? remoteScreenOn,
    bool? screenAsked,
    bool? screenOn,
    bool? screenRequest,
    int? streamVersion,
    MediaStream? localStream,
    MediaStream? remoteStream,
    int? connectedAt,
    QualityLevel? quality,
    QualityWho? Function()? qualityWho,
    bool? autoCameraOff,
    bool? videoReduced,
    String? voiceEffect,
    bool? denoise,
    bool? reconnecting,
    CallPrivacy? privacy,
  }) =>
      CallState(
        callId: callId,
        conversationId: conversationId,
        peerAccountId: peerAccountId,
        peerName: peerName,
        peerAvatar: peerAvatar,
        outgoing: outgoing,
        phase: phase ?? this.phase,
        ringing: ringing ?? this.ringing,
        muted: muted ?? this.muted,
        video: video,
        cameraOn: cameraOn ?? this.cameraOn,
        remoteCameraOn: remoteCameraOn ?? this.remoteCameraOn,
        peerCanCamera: peerCanCamera ?? this.peerCanCamera,
        cameraStarting: cameraStarting ?? this.cameraStarting,
        peerCanGroup: peerCanGroup ?? this.peerCanGroup,
        moving: moving ?? this.moving,
        remoteScreenOn: remoteScreenOn ?? this.remoteScreenOn,
        screenAsked: screenAsked ?? this.screenAsked,
        screenOn: screenOn ?? this.screenOn,
        screenRequest: screenRequest ?? this.screenRequest,
        streamVersion: streamVersion ?? this.streamVersion,
        localStream: localStream ?? this.localStream,
        remoteStream: remoteStream ?? this.remoteStream,
        startedAt: startedAt,
        connectedAt: connectedAt ?? this.connectedAt,
        quality: quality ?? this.quality,
        qualityWho: qualityWho != null ? qualityWho() : this.qualityWho,
        autoCameraOff: autoCameraOff ?? this.autoCameraOff,
        videoReduced: videoReduced ?? this.videoReduced,
        voiceEffect: voiceEffect ?? this.voiceEffect,
        denoise: denoise ?? this.denoise,
        reconnecting: reconnecting ?? this.reconnecting,
        privacy: privacy ?? this.privacy,
      );
}

/// The current call (null when there is none).
final callState = ValueNotifier<CallState?>(null);

/// The call screen was minimized: the app is usable and a bar on top shows the call
/// (features/calls/call_screen.dart). Back to false when the call ends.
final callMinimized = ValueNotifier<bool>(false);

void _set(CallState Function(CallState c) update) {
  final c = callState.value;
  if (c != null) callState.value = update(c);
}

// --- non-reactive session state -------------------------------------------------------------

class _Session {
  _Session(this.callId);

  final String callId;
  RTCPeerConnection? pc;
  MediaStream? stream;
  /// This phone's screen while we share it.
  MediaStream? screen;
  /// Device of the peer we talk to (known after the offer / answer).
  int? peerDevice;
  /// Remote offer of an incoming call, kept until accepted.
  String? offerSdp;
  bool remoteDescriptionSet = false;
  /// Remote candidates received before the remote description was set.
  final remoteIce = <RTCIceCandidate>[];
  /// Remote candidates accepted so far (capped at [maxRemoteIce] per call).
  int remoteIceCount = 0;
  /// Media only through our TURN relay: the peer must not learn our IP address.
  bool relay = false;
  /// Local candidates waiting to be sent (call_setup.dart holdLocalIce).
  final localIce = <Map<String, dynamic>>[];
  /// Caller: our candidates may go out while it rings (the peer's chat was accepted before this
  /// call), and our first offer is out.
  bool accepted = false;
  bool offerSent = false;
  /// Caller: the candidates sent to every device while it rang (call_setup.dart resendEarlyIce).
  final earlyIce = <Map<String, dynamic>>[];
  /// Ringing: the peer connection opened ahead of the answer ([_prepareAnswer]).
  Future<_Prepared?>? prepared;
  Timer? iceTimer;
  Timer? ringTimer;
  Timer? disconnectTimer;
  Timer? restartTimer;
  Timer? askTimer;
  /// Caller: an ICE restart offer is waiting for its answer.
  bool restartPending = false;
  /// Our renegotiation offer (the camera's video section) waits for its answer.
  bool renegotiatePending = false;
  Timer? renegotiateTimer;
  /// The group call (its conversation) this call is being moved into, until we are connected
  /// to the peer there.
  String? moveConversation;
  Timer? moveTimer;
  DateTime? lastRestart;
  void Function()? stopSound;
  bool ended = false;
  Timer? qualityTimer;
  final meter = QualityMeter();
  /// The call's statistics (state/call_stats.dart), in memory only.
  final diag = CallDiagnostics();
  /// The phone's model and system for the statistics (asked when the call starts).
  CallDevice? device;
  /// The network was asked at least once (a later switch to mobile data is told).
  bool networkKnown = false;
  /// The voice's bitrate, lowered while the connection is weak.
  final audioRate = AudioBitrate();
  /// The connection in use goes through the TURN relay (from the stats).
  bool relayed = false;
  /// This phone is on mobile data (asked at every quality check).
  bool cellular = false;
  /// Quality checks skipped while off screen (see [_checkQuality]).
  int skipped = 0;
  /// Consecutive samples with too little bandwidth for video.
  int lowBitrate = 0;
  /// The step of the video we send (call_video.dart).
  final video = VideoAdapter();
  final reactions = BurstLimit();
  /// Auto-answer (state/auto_answer.dart): this incoming call is answered without a tap, on
  /// the loudspeaker.
  bool autoAnswer = false;
  /// With [autoAnswer]: our camera is turned on for a video call.
  bool autoCamera = true;
  /// The core marked the offer for auto-answer but it could not be answered yet (the app was
  /// hidden and the auto-answer service not running): it rings, and is answered once the app
  /// is visible.
  bool autoPending = false;
  /// Our offer asked for a call without captures (otherwise the peer is told when it answers).
  bool askedInOffer = false;
  /// Ends the screen security of a call without captures.
  Future<void> Function()? unprotect;
}

/// Reactions floating at the bottom of the call screen (sender: "me" or "peer").
final callReactions = CallReactions();

_Session? _session;

String _myAccountId() => appData.appState?.account?.accountId ?? '';

Future<void> _signal(String kind, [Object? data, bool toOwnDevices = false]) async {
  final call = callState.value;
  final s = _session;
  if (call == null || s == null) return;
  try {
    await backend.callSignal(
      accountId: call.peerAccountId,
      callId: call.callId,
      kind: kind,
      data: data,
      targetDevice: toOwnDevices ? null : s.peerDevice,
      toOwnDevices: toOwnDevices,
    );
  } catch (e) {
    debugPrint('call signal $kind failed: $e');
  }
}

void _stopSound() {
  _session?.stopSound?.call();
  _session?.stopSound = null;
}

Future<void> _playSound(_Session s, Future<void Function()> Function() start) async {
  final stop = await start();
  if (_session != s || s.ended) {
    stop();
  } else {
    s.stopSound = stop;
  }
}

Future<List<Map<String, dynamic>>> _iceServers() async {
  try {
    return await backend.getIceServers();
  } catch (e) {
    debugPrint('ICE servers unavailable: $e');
    return const [];
  }
}

const _audio = {'echoCancellation': true, 'noiseSuppression': true, 'autoGainControl': true};

/// Shared with group calls (group_calls.dart).
Future<MediaStream?> callLocalMedia(bool video) => _localMedia(video);
Future<List<Map<String, dynamic>>> callIceServers() => _iceServers();
bool callHasTurn(List<Map<String, dynamic>> servers) => _hasTurn(servers);

/// "Always relay calls" is on, or the peer is not our contact ([relay]), but the server has no
/// TURN relay: the call is refused rather than connected directly. Shows why and returns true.
bool callRelayUnavailable(List<Map<String, dynamic>> servers, {bool relay = false}) {
  if (!(relayOnlyCalls() || relay) || _hasTurn(servers)) return false;
  showToast(tr('call.relayUnavailable'), error: true);
  return true;
}

/// Defense in depth when media must go through the relay: only relay candidates leave the
/// device (with the "relay" policy WebRTC gathers no others).
bool callCandidateAllowed(String? candidate, bool relayOnly) =>
    candidate != null && (!relayOnly || candidate.contains(' typ relay'));

/// Microphone, plus the camera for a video call. Without a camera the call goes on audio-only.
Future<MediaStream?> _localMedia(bool video) async {
  if (video) {
    try {
      return await navigator.mediaDevices.getUserMedia({'audio': _audio, 'video': cameraConstraints()});
    } catch (e) {
      debugPrint('camera unavailable for call: $e');
      showToast(tr('call.cameraError'));
    }
  }
  try {
    return await navigator.mediaDevices.getUserMedia({'audio': _audio, 'video': false});
  } catch (e) {
    debugPrint('microphone unavailable for call: $e');
    showToast(tr('voice.micError'), error: true);
    return null;
  }
}

void _flushLocalIce() {
  final s = _session;
  if (s == null || s.localIce.isEmpty) return;
  // Until the answer the caller does not know which device to talk to: all of them, or none.
  if (holdLocalIce(outgoing: callState.value?.outgoing == true, peerKnown: s.peerDevice != null, accepted: s.accepted, offerSent: s.offerSent)) {
    return;
  }
  final candidates = List<Map<String, dynamic>>.of(s.localIce);
  s.localIce.clear();
  if (callState.value?.outgoing == true && s.peerDevice == null) s.earlyIce.addAll(candidates);
  unawaited(_signal('ice', {'candidates': candidates}));
}

bool _hasTurn(List<Map<String, dynamic>> servers) => servers.any((srv) {
      final urls = srv['urls'];
      final list = urls is List ? urls : [urls];
      return list.any((u) => u is String && (u.startsWith('turn:') || u.startsWith('turns:')));
    });

/// A peer connection opened while the call rings, and the policy it was opened with.
typedef _Prepared = ({RTCPeerConnection pc, String policy});

/// While an incoming call rings: the servers, and the peer connection with our own candidates
/// gathering (call_setup.dart says what waits for the answer). No microphone and no camera. The
/// offer is not set yet: the plugin takes the phone's audio for the call as soon as it sees the
/// caller's track, and the ringtone still plays. Null when it cannot be done: the answer then
/// does all of it.
Future<_Prepared?> _prepareAnswer(_Session s) async {
  try {
    final servers = await backend.prepareIceServers();
    if (_session != s || s.ended) return null;
    // Refused when answered (callRelayUnavailable), with its message.
    if ((s.relay || relayOnlyCalls()) && !_hasTurn(servers)) return null;
    final policy = _icePolicy(s, servers);
    final pc = await _openPeerConnection(s, servers, policy, ahead: true);
    if (_session == s && !s.ended) return (pc: pc, policy: policy);
    await pc.close();
  } catch (e) {
    debugPrint('call: preparing the answer: $e');
  }
  return null;
}

String _icePolicy(_Session s, List<Map<String, dynamic>> servers) {
  // While the server relays the calls with strangers, a call with someone who is not our contact
  // goes through the relay only, so they cannot learn our IP address; with "Always relay calls"
  // every call is relayed.
  // Without a TURN server such calls are refused before getting here (callRelayUnavailable);
  // the core also drops any non-relay candidate we would send.
  var policy = 'all';
  if (s.relay || relayOnlyCalls()) {
    if (_hasTurn(servers)) {
      policy = 'relay';
    } else {
      debugPrint('call: relay-only requested but no TURN server is configured; connecting directly');
    }
  }
  return policy;
}

Future<RTCPeerConnection> _createPeerConnection(List<Map<String, dynamic>> servers, MediaStream stream) async {
  final s = _session!;
  final policy = _icePolicy(s, servers);
  final ready = await s.prepared;
  s.prepared = null;
  // "Always relay calls" was changed while it rang: not that connection.
  if (ready != null && ready.policy != policy) unawaited(ready.pc.close());
  final pc = ready != null && ready.policy == policy ? ready.pc : await _openPeerConnection(s, servers, policy);
  for (final track in stream.getTracks()) {
    await pc.addTrack(track, stream);
  }
  // A video call without our own camera still receives the peer's video.
  if (callState.value?.video == true && stream.getVideoTracks().isEmpty) {
    await pc.addTransceiver(
      kind: RTCRtpMediaType.RTCRtpMediaTypeVideo,
      init: RTCRtpTransceiverInit(direction: TransceiverDirection.RecvOnly),
    );
  }
  return pc;
}

/// [ahead]: candidates are gathered before there is a description (they come out with it; the
/// iOS plugin does not do it, and gathers with the answer).
Future<RTCPeerConnection> _openPeerConnection(_Session s, List<Map<String, dynamic>> servers, String policy, {bool ahead = false}) async {
  final pc = await createPeerConnection({
    'iceServers': servers,
    'sdpSemantics': 'unified-plan',
    'iceTransportPolicy': policy,
    if (ahead) 'iceCandidatePoolSize': 1,
    ..._networkChange,
  });
  pc.onIceConnectionState = (state) {
    if (state == RTCIceConnectionState.RTCIceConnectionStateConnected || state == RTCIceConnectionState.RTCIceConnectionStateCompleted) {
      s.diag.iceUp(DateTime.now().millisecondsSinceEpoch);
    }
  };
  pc.onIceCandidate = (c) {
    if (_session != s || !callCandidateAllowed(c.candidate, policy == 'relay')) return;
    s.diag.candidate(DateTime.now().millisecondsSinceEpoch);
    s.localIce.add(c.toMap() as Map<String, dynamic>);
    s.iceTimer?.cancel();
    s.iceTimer = Timer(_iceBatch, _flushLocalIce);
  };
  pc.onTrack = (e) {
    if (_session != s || e.streams.isEmpty) return;
    final remote = e.streams.first;
    _set((c) => c.copyWith(remoteStream: remote, streamVersion: c.streamVersion + 1));
  };
  pc.onConnectionState = (state) {
    if (_session != s) return;
    switch (state) {
      case RTCPeerConnectionState.RTCPeerConnectionStateConnected:
        s.disconnectTimer?.cancel();
        s.disconnectTimer = null;
        s.restartTimer?.cancel();
        s.restartTimer = null;
        final call = callState.value;
        if (call != null && call.phase != CallPhase.active) {
          _set((c) => c.copyWith(phase: CallPhase.active, connectedAt: c.connectedAt ?? DateTime.now().millisecondsSinceEpoch));
          unawaited(CallKit.connected(s.callId));
          // The audio session starts with the media: apply the chosen output again.
          unawaited(audioOutput.reapply());
        }
        if (call?.reconnecting == true) _set((c) => c.copyWith(reconnecting: false));
        s.diag.connected(DateTime.now().millisecondsSinceEpoch);
        // The network first: on mobile data the caps are low from the first second.
        unawaited(_askNetwork(s).then((c) {
          _noteNetwork(s, c);
          if (_session == s && !s.ended) return prioritizeAudio(pc, _capsOf(s), s.video.step, callState.value?.screenOn ?? false);
        }));
        s.qualityTimer ??= Timer.periodic(_qualityEvery, (_) => unawaited(_checkQuality(s)));
      case RTCPeerConnectionState.RTCPeerConnectionStateDisconnected:
        s.diag.disconnected();
        _connectionLost(s);
        if (callState.value?.phase == CallPhase.active) _set((c) => c.copyWith(reconnecting: true));
        s.restartTimer?.cancel();
        s.restartTimer = Timer(_restartDelay, () => unawaited(_restartIce(s)));
      case RTCPeerConnectionState.RTCPeerConnectionStateFailed:
        // One more chance (ICE restart) before the call is given up.
        s.diag.disconnected();
        _connectionLost(s);
        if (callState.value?.phase == CallPhase.active) _set((c) => c.copyWith(reconnecting: true));
        s.restartTimer?.cancel();
        s.restartTimer = null;
        unawaited(_restartIce(s));
      default:
        break;
    }
  };
  return pc;
}

/// The connection went down: the call ends unless it is back within [_disconnectGrace].
void _connectionLost(_Session s) {
  s.disconnectTimer ??= Timer(_disconnectGrace, () {
    if (_session == s) unawaited(_endCall('failed', notifyPeer: true, lost: true));
  });
}

/// ICE restart, by the side that made the original offer (the caller), on the same peer
/// connection and call id: a new offer ("reoffer") to the device we talk to, answered with an
/// "answer". The callee waits for it. Retried while the connection stays down.
Future<void> _restartIce(_Session s) async {
  s.restartTimer = null;
  final call = callState.value;
  final pc = s.pc;
  if (_session != s || s.ended || call == null || !call.outgoing || pc == null || s.peerDevice == null || !s.remoteDescriptionSet && !s.restartPending) {
    return;
  }
  if (call.phase != CallPhase.connecting && call.phase != CallPhase.active) return;
  final now = DateTime.now();
  final last = s.lastRestart;
  if (last != null && now.difference(last) < _restartEvery) {
    // Too soon after the last attempt: try again later while still down.
    s.restartTimer = Timer(_restartEvery - now.difference(last), () => unawaited(_restartIce(s)));
    return;
  }
  if (pc.connectionState == RTCPeerConnectionState.RTCPeerConnectionStateConnected) return;
  s.lastRestart = now;
  try {
    await pc.restartIce();
    await preferVideoCodecs(pc);
    final offer = tuned(await pc.createOffer({'iceRestart': true}));
    if (_session != s || s.ended) return;
    await pc.setLocalDescription(offer);
    if (_session != s || s.ended) return;
    // Candidates of the old generation are of no use any more; new ones wait for the answer.
    s.restartPending = true;
    s.remoteDescriptionSet = false;
    s.remoteIce.clear();
    s.remoteIceCount = 0;
    await _signal('reoffer', {'sdp': offer.sdp});
  } catch (e) {
    debugPrint('call: ICE restart failed: $e');
  }
  // Still down at the next slot: another attempt (the grace timer ends the call eventually).
  if (_session == s && !s.ended && s.disconnectTimer != null) {
    s.restartTimer?.cancel();
    s.restartTimer = Timer(_restartEvery, () => unawaited(_restartIce(s)));
  }
}

/// A new offer for the media of the call in progress (our camera's video section), on the same
/// peer connection, from either side; answered with a plain "answer". Waits for a stable
/// signaling state (an ICE restart in flight) and gives up after a few tries.
Future<void> _renegotiate(_Session s, [int attempt = 0]) async {
  s.renegotiateTimer = null;
  final pc = s.pc;
  if (_session != s || s.ended || pc == null || s.peerDevice == null) return;
  if (s.restartPending || await pc.getSignalingState() != RTCSignalingState.RTCSignalingStateStable) {
    if (attempt < 5 && _session == s && !s.ended) {
      s.renegotiateTimer = Timer(const Duration(seconds: 1), () => unawaited(_renegotiate(s, attempt + 1)));
    }
    return;
  }
  try {
    await preferVideoCodecs(pc);
    final offer = tuned(await pc.createOffer());
    if (_session != s || s.ended) return;
    await pc.setLocalDescription(offer);
    if (_session != s || s.ended) return;
    s.renegotiatePending = true;
    await _signal('renegotiate', {'sdp': offer.sdp});
  } catch (e) {
    debugPrint('call: renegotiation failed: $e');
  }
}

/// The peer's offer arrived: false when it must be ignored (ours waits for its answer and we
/// are the caller). As the callee we give way: our offer is withdrawn and made again once the
/// peer's is answered (call_camera.dart).
Future<bool> _yieldToOffer(_Session s, RTCPeerConnection pc) async {
  final pending = await pc.getSignalingState() == RTCSignalingState.RTCSignalingStateHaveLocalOffer;
  switch (offerClash(ourOfferPending: pending, outgoing: callState.value?.outgoing ?? true)) {
    case OfferClash.none:
      return true;
    case OfferClash.ignore:
      return false;
    case OfferClash.yield_:
      await pc.setLocalDescription(RTCSessionDescription('', 'rollback'));
      if (s.renegotiatePending) {
        s.renegotiatePending = false;
        s.renegotiateTimer?.cancel();
        s.renegotiateTimer = Timer(const Duration(milliseconds: 500), () => unawaited(_renegotiate(s)));
      }
      return true;
  }
}

Future<void> _applyRemoteIce() async {
  final s = _session;
  final pc = s?.pc;
  if (s == null || pc == null || !s.remoteDescriptionSet) return;
  final pending = List<RTCIceCandidate>.of(s.remoteIce);
  s.remoteIce.clear();
  for (final c in pending) {
    try {
      await pc.addCandidate(c);
    } catch (e) {
      debugPrint('bad ICE candidate: $e');
    }
  }
}

/// [local]: ended by the user here; [failed]: the connection was lost (for CallKit).
/// [moved]: the call continues as a group call, which keeps this call's entry on the system
/// call screen and the voice effects it set up.
void _cleanup({bool local = false, bool failed = false, bool moved = false}) {
  final s = _session;
  if (s == null) return;
  s.ended = true;
  s.moveTimer?.cancel();
  _stopSound();
  s.iceTimer?.cancel();
  s.ringTimer?.cancel();
  s.disconnectTimer?.cancel();
  s.restartTimer?.cancel();
  s.renegotiateTimer?.cancel();
  s.askTimer?.cancel();
  s.qualityTimer?.cancel();
  if (!moved) unawaited(VoiceFxNative.configure('none', false));
  final stream = s.stream;
  final pc = s.pc;
  final prepared = s.prepared;
  final screen = s.screen;
  s.screen = null;
  if (screen != null) unawaited(ScreenShare.stop(screen));
  _session = null;
  callReactions.clear();
  callState.value = null;
  callMinimized.value = false;
  // The ringing notification / system call screen go with the call.
  unawaited(Notifications.instance.cancelCall());
  if (!moved) unawaited(CallKit.end(s.callId, local: local, failed: failed));
  unawaited(setShowOverLockScreen(false));
  if (s.autoAnswer) unawaited(AutoAnswerService.keepScreenOn(false));
  // Released after the call screen has dropped its renderers (next frames).
  Future<void>.delayed(const Duration(milliseconds: 400), () async {
    for (final t in stream?.getTracks() ?? const <MediaStreamTrack>[]) {
      await t.stop().catchError((_) {});
    }
    await stream?.dispose().catchError((_) {});
    await pc?.close().catchError((_) {});
    // Never answered here: declined, not taken in time, or taken by another of our devices.
    await (await prepared)?.pc.close().catchError((_) {});
  });
  // The same moment later: the call screen's last frame is gone too.
  final unprotect = s.unprotect;
  s.unprotect = null;
  if (unprotect != null) Timer(const Duration(milliseconds: 400), () => unawaited(unprotect()));
}

// --- calls without captures -----------------------------------------------------------------

/// Where the call stands now; from the first request on this phone's screen security is on until
/// the call ends, whatever the user's own setting says.
void _setPrivacy(CallPrivacy? next) {
  final call = callState.value;
  final s = _session;
  if (call == null || s == null) return;
  final privacy = call.privacy.merge(next);
  _set((c) => c.copyWith(privacy: privacy));
  if (privacy.protected) s.unprotect ??= holdScreenSecurity();
}

List<String> _caps() => oneToOneCaps(inProtected: callState.value?.privacy.protected ?? false);

/// For our offer / answer: the setting is on, or it was asked while the call was set up.
Map<String, dynamic> _askNow() => {if (callState.value?.privacy.askedByMe ?? false) 'protect': true};

/// Asks that the call is kept out of captures on both sides. Before the answer the peer's device
/// is unknown: it is told once it answers.
void protectCall() {
  final call = callState.value;
  if (call == null || call.phase == CallPhase.incoming || call.privacy.askedByMe) return;
  _setPrivacy(const CallPrivacy(askedByMe: true));
  if (_session?.peerDevice != null && call.inProgress) unawaited(_signal('protect', {'on': true}));
  // Asked while the call is moving into a group call: there too.
  if (call.moving) protectGroupCall();
}

/// This phone saw a capture ("screenshot" | "recording"): told to the other side of a call that
/// should have none, or to everyone in such a group call.
void reportCallCapture(String kind) {
  if (reportGroupCallCapture(kind)) return;
  final call = callState.value;
  if (call == null || !call.privacy.protected || !call.inProgress || _session?.peerDevice == null) return;
  unawaited(_signal('protect', {'captured': kind}));
}

/// Ends the current call, records it in the conversation and optionally tells the peer.
/// [lost]: the connection went down and did not come back (ours or the peer's grace ran out):
/// "Call dropped" once it was connected, "could not connect" before.
Future<void> _endCall(String status, {required bool notifyPeer, String? reason, bool moved = false, bool lost = false}) async {
  final call = callState.value;
  final s = _session;
  if (call == null || s == null || s.ended) return;
  if (notifyPeer) await _signal('hangup', {'reason': reason ?? status});
  final now = DateTime.now().millisecondsSinceEpoch;
  final duration = call.connectedAt != null ? now - call.connectedAt! : 0;
  final finalStatus = call.connectedAt != null ? 'answered' : status;
  final dropped = lost && call.connectedAt != null;
  final end = lost
      ? (dropped ? CallEnd.dropped : CallEnd.failed)
      : status == 'failed'
          ? CallEnd.failed
          : notifyPeer
              ? CallEnd.local
              : CallEnd.remote;
  // Statistics only of a call that got as far as connecting (the others have no readings).
  final stats = call.connectedAt != null || lost ? s.diag.summary(duration, end, s.video, s.device) : null;
  _cleanup(local: notifyPeer && status != 'failed', failed: status == 'failed', moved: moved);
  // Every connected call ends here, whichever side hung up: now and then ask how it went, and
  // after a call that could not connect or dropped (at most once a day). Not when it continues
  // as a group call (the conversation is not over).
  if (!moved && (lost || callCanBeRated(connected: call.connectedAt != null, durationMs: duration))) {
    // Video if a camera was on at the end, also when it was turned on during a voice call.
    callEndedForRating(video: call.video || call.cameraOn || call.remoteCameraOn, trouble: lost, stats: stats);
  }
  try {
    await backend.recordCall(
      conversationId: call.conversationId,
      callId: call.callId,
      callerAccountId: call.outgoing ? _myAccountId() : call.peerAccountId,
      status: finalStatus,
      durationMs: duration,
      startedAt: call.startedAt,
      dropped: dropped,
    );
  } catch (e) {
    debugPrint('record call failed: $e');
  }
}

// --- public actions -------------------------------------------------------------------------

Future<void> startCall(String conversationId, {bool video = false}) async {
  if (callState.value != null || groupCallState.value != null) return;
  final conv = appData.conversations[conversationId];
  if (conv == null || conv.isGroup || conv.peerAccountId == null) return;
  if (blockedByCallSettings()) return;
  final callId = _uuid();
  // "Calls only through the Dialog server", or the server relays the calls with strangers and
  // the peer is not a contact: media through the relay only (same rule as the desktop app and
  // the core, which filters what we send the same way).
  useVideoRules(callRules());
  final s = _Session(callId)..relay = (relayStrangerCalls() && !conv.peerIsContact) || relayOnlyCalls()
    // As it was before this call: the offer itself accepts the chat (call_setup.dart).
    // The server's operator can have the candidates wait for the answer in every call.
    ..accepted = conv.accepted && callRules().earlyCandidates;
  _session = s;
  callState.value = CallState(
    callId: callId,
    conversationId: conversationId,
    peerAccountId: conv.peerAccountId!,
    peerName: conv.title,
    peerAvatar: conv.avatarPath,
    outgoing: true,
    phase: CallPhase.outgoing,
    video: video,
    cameraOn: video,
    remoteCameraOn: video,
    startedAt: DateTime.now().millisecondsSinceEpoch,
  );
  _setPrivacy(CallPrivacy(askedByMe: alwaysAskNoCapture()));
  s.diag.started(CallRole.caller, callState.value!.startedAt);
  _noteSetup(s);
  // iOS: the system knows about the call (keeps it alive with the screen locked, owns audio).
  // Named and listed in the phone's Recents as the call settings say (state/call_identity.dart).
  unawaited(CallKit.startCall(callId,
      name: callScreenName(conv.title, show: showCallerOn()), video: video, handle: peerCallHandle(conv.peerAccountId!)));
  final waited = Stopwatch()..start();
  final servers = await _iceServers();
  s.diag.waitedForServers(waited.elapsedMilliseconds);
  if (_session != s) return;
  if (callRelayUnavailable(servers, relay: s.relay)) {
    _cleanup();
    return;
  }
  waited.reset();
  final stream = await _localMedia(video);
  s.diag.waitedForMedia(waited.elapsedMilliseconds);
  if (_session != s) {
    await _release(stream);
    return;
  }
  if (stream == null) {
    _cleanup();
    return;
  }
  s.stream = stream;
  await _startVoiceFx();
  _set((c) => c.copyWith(localStream: stream, cameraOn: stream.getVideoTracks().isNotEmpty));
  // Video calls on the loudspeaker, voice calls at the ear; a headset takes it if connected.
  unawaited(audioOutput.begin(speaker: video));
  final pc = await _createPeerConnection(servers, stream);
  if (_session != s) {
    await pc.close();
    return;
  }
  s.pc = pc;
  await preferVideoCodecs(pc);
  final offer = tuned(await pc.createOffer());
  await pc.setLocalDescription(offer);
  if (_session != s) return;
  final asked = _askNow();
  s.askedInOffer = asked.isNotEmpty;
  await _signal('offer', {'sdp': offer.sdp, 'video': video, 'caps': _caps(), ...asked});
  s.offerSent = true;
  if (_session == s) _flushLocalIce();
  unawaited(_playSound(s, startRingback));
  s.ringTimer = Timer(_ringTimeout, () => unawaited(_endCall('missed', notifyPeer: true, reason: 'timeout')));
}

Future<void> acceptCall() async {
  final call = callState.value;
  final s = _session;
  final offer = s?.offerSdp;
  if (call == null || s == null || call.phase != CallPhase.incoming || offer == null) return;
  s.diag.started(CallRole.callee, DateTime.now().millisecondsSinceEpoch);
  _noteSetup(s);
  _stopSound();
  s.ringTimer?.cancel();
  _set((c) => c.copyWith(phase: CallPhase.connecting));
  _setPrivacy(CallPrivacy(askedByMe: alwaysAskNoCapture()));
  unawaited(Notifications.instance.cancelCall());
  unawaited(CallKit.answered(call.callId));
  final waited = Stopwatch()..start();
  final servers = await _iceServers();
  s.diag.waitedForServers(waited.elapsedMilliseconds);
  if (_session != s) return;
  if (callRelayUnavailable(servers, relay: s.relay)) {
    await _endCall('failed', notifyPeer: true, reason: 'relay_unavailable');
    return;
  }
  // Auto-answer without the camera: a video call is answered with the microphone only (the
  // peer is told below and sees our avatar).
  waited.reset();
  final stream = await _localMedia(call.video && (!s.autoAnswer || s.autoCamera));
  s.diag.waitedForMedia(waited.elapsedMilliseconds);
  if (_session != s) {
    await _release(stream);
    return;
  }
  if (stream == null) {
    await _endCall('failed', notifyPeer: true, reason: 'no_microphone');
    return;
  }
  s.stream = stream;
  await _startVoiceFx();
  _set((c) => c.copyWith(localStream: stream, cameraOn: stream.getVideoTracks().isNotEmpty));
  // Auto-answer: nobody holds the phone to the ear, so the loudspeaker (a headset still takes it).
  unawaited(audioOutput.begin(speaker: call.video || s.autoAnswer));
  final pc = await _createPeerConnection(servers, stream);
  if (_session != s) {
    await pc.close();
    return;
  }
  s.pc = pc;
  await pc.setRemoteDescription(RTCSessionDescription(offer, 'offer'));
  s.remoteDescriptionSet = true;
  await preferVideoCodecs(pc);
  final answer = tuned(await pc.createAnswer());
  await pc.setLocalDescription(answer);
  if (_session != s) return;
  await _signal('answer', {'sdp': answer.sdp, 'caps': _caps(), ..._askNow()});
  s.diag.answered(DateTime.now().millisecondsSinceEpoch);
  if (call.video && stream.getVideoTracks().isEmpty) unawaited(_signal('media', {'camera': false}));
  // Our other devices stop ringing.
  unawaited(_signal('hangup', {'reason': 'answered_elsewhere'}, true));
  await _applyRemoteIce();
  _flushLocalIce();
}

Future<void> declineCall() async {
  final call = callState.value;
  if (call == null || call.phase != CallPhase.incoming) return;
  unawaited(_signal('hangup', {'reason': 'declined_elsewhere'}, true));
  await _endCall('declined', notifyPeer: true, reason: 'declined');
}

/// Declines the ringing call and writes [text] to the caller, as an ordinary message in the chat
/// with them.
Future<void> declineCallWithMessage(String text) async {
  final call = callState.value;
  final message = text.trim();
  if (call == null || call.phase != CallPhase.incoming || message.isEmpty) return;
  await declineCall();
  final m = await sendMessage(conversationId: call.conversationId, text: message);
  if (m != null) notifyOk(tr('status.sent'));
}

/// The phone cannot take the ringing call now (Android: the system refused it, e.g. during an
/// emergency call, state/call_telecom.dart): the caller hears that we are busy, as when we are
/// already in a call.
Future<void> declineBusy() async {
  final call = callState.value;
  if (call == null || call.phase != CallPhase.incoming) return;
  await _signal('busy');
  await _endCall('missed', notifyPeer: false);
}

Future<void> hangUp() async {
  final call = callState.value;
  if (call == null) return;
  if (call.phase == CallPhase.incoming) return declineCall();
  // Hung up while the call was being moved into a group call: out of that one too.
  final s = _session;
  final moving = s?.moveConversation;
  if (s != null && moving != null) {
    s.moveTimer?.cancel();
    s.moveConversation = null;
    if (groupCallState.value?.conversationId == moving) unawaited(leaveGroupCall());
  }
  await _endCall(call.outgoing && call.connectedAt == null ? 'cancelled' : 'answered', notifyPeer: true);
}

/// Sends a reaction to the person we talk to (a device from before reactions drops it) and
/// shows it here. More than [reactionsPerWindow] in [reactionWindow] are dropped.
Future<void> sendCallReaction(String emoji) async {
  final call = callState.value;
  final s = _session;
  if (call == null || s == null || s.peerDevice == null || call.phase != CallPhase.active || !isSingleEmoji(emoji) || !s.reactions.take()) return;
  callReactions.add('me', emoji);
  await _signal('react', {'emoji': emoji});
}

void toggleMute() {
  final call = callState.value;
  if (call != null) setCallMuted(!call.muted);
}

/// Mutes / unmutes the microphone (call screen, or the system call screen through CallKit).
void setCallMuted(bool muted) {
  final call = callState.value;
  final stream = _session?.stream;
  if (call == null || stream == null || call.muted == muted) return;
  for (final t in stream.getAudioTracks()) {
    t.enabled = !muted;
  }
  _set((c) => c.copyWith(muted: muted));
  unawaited(CallKit.setMuted(call.callId, muted));
}

/// How loud our microphone is right now (0..1), for the rings of the call screen; null when
/// unknown or muted. Read from the connection's statistics, like who speaks in a group call:
/// nothing about the voice we send changes. (All of them: asking for the track's own makes the
/// Android plugin recreate its sender and receiver objects every time.)
Future<double?> localVoiceLevel() async {
  final pc = _session?.pc;
  final call = callState.value;
  if (pc == null || call == null || call.muted || call.phase != CallPhase.active) return null;
  try {
    for (final r in await pc.getStats()) {
      if (r.type == 'media-source' && r.values['kind'] == 'audio') return audioLevelOf(r.values);
    }
  } catch (_) {
    // Closed meanwhile.
  }
  return null;
}

const _qualityEvery = Duration(seconds: 2);

/// The bitrate limits of this call now: the voice under congestion, "use less data for calls"
/// (with this phone's network) and the relay. Applied when connected and at every quality check,
/// so a changed setting or a switch between Wi-Fi and mobile data counts within seconds.
SenderCaps _capsOf(_Session s) => SenderCaps(
      audio: s.audioRate.bitrate,
      total: peerBitrateCap(lowDataCalls(), cellular: s.cellular, relayed: s.relay || s.relayed),
    );

/// For the call's statistics: the network and the phone's model and system as the call starts
/// (a call that never connects has them too).
void _noteSetup(_Session s) {
  unawaited(_askNetwork(s));
  unawaited(NetworkType.device().then((d) => s.device = CallDevice(model: d.model, os: d.os)));
}

/// The type of the phone's network, noted in the call's statistics; true on mobile data.
Future<bool> _askNetwork(_Session s) async {
  final kind = await NetworkType.kind();
  if (kind == null) return NetworkType.isCellular();
  if (!s.ended) s.diag.network(kind);
  return kind == 'cellular';
}

/// The phone's network as last asked: a switch from Wi-Fi to mobile data during the call is
/// told with a short toast (the call goes on; "use less data" may lower its quality).
void _noteNetwork(_Session s, bool cellular) {
  final was = s.cellular;
  s.cellular = cellular;
  if (s.networkKnown && !was && cellular && _session == s && !s.ended) showToast(tr('call.switchedToMobile'));
  s.networkKnown = true;
}

/// Updates the "weak connection" notice; steps the camera down / up with the connection; while
/// our camera is on and already at the lowest step, stops it when the connection cannot carry
/// it any more (6 s below [videoMinBitrate]), so the voice stays clear.
Future<void> _checkQuality(_Session s) async {
  final pc = s.pc;
  if (_session != s || s.ended || pc == null) return;
  // Battery: with the app off screen nobody sees the notice, and without our camera there is
  // nothing to stop either; only the bitrates still follow the connection and the network, every
  // third time. The meter works on differences, so skipped samples lose nothing.
  if (!appInForeground && callState.value?.cameraOn != true && ++s.skipped % 3 != 0) return;
  final Quality q;
  try {
    q = await s.meter.sample(pc, diag: s.diag);
    _noteNetwork(s, await _askNetwork(s));
  } catch (_) {
    return;
  }
  final call = callState.value;
  if (_session != s || call == null) return;
  s.relayed = q.relayed;
  s.audioRate.update(q.level);
  final caps = _capsOf(s);
  // The video we send steps down (a camera: resolution and frame rate, a screen: frames) before
  // the camera is stopped, and back up once the connection has room again (call_video.dart).
  final sending = call.cameraOn || call.screenOn;
  if (sending) {
    s.video.update(q.level, q.outBitrate, videoBudget(caps), cpuLimited: q.cpuLimited);
  } else {
    s.video.idle();
  }
  final reduced = sending && s.video.reduced;
  unawaited(prioritizeAudio(pc, caps, s.video.step, call.screenOn));
  if (call.quality != q.level || call.qualityWho != q.who) _set((c) => c.copyWith(quality: q.level, qualityWho: () => q.who));
  if (call.videoReduced != reduced) _set((c) => c.copyWith(videoReduced: reduced));
  final low = s.video.atBottom && q.outBitrate != null && q.outBitrate! < videoMinBitrate && q.level != QualityLevel.good;
  s.lowBitrate = low ? s.lowBitrate + 1 : 0;
  // While the screen is shared the camera is not on the wire: nothing to stop.
  if (call.cameraOn && !call.screenOn && s.lowBitrate >= 3) {
    s.lowBitrate = 0;
    toggleCamera();
    _set((c) => c.copyWith(autoCameraOff: true));
  }
}

/// A new call: a fresh effect processor, with the noise reduction setting applied.
Future<void> _startVoiceFx() async {
  await VoiceFxNative.newCall();
  final denoise = prefs.callDenoise && await VoiceFxNative.configure('none', true);
  if (!prefs.callDenoise) await VoiceFxNative.configure('none', false);
  _set((c) => c.copyWith(voiceEffect: 'none', denoise: denoise));
}

/// Switches our voice effect and/or the noise reduction during the call (the other side hears
/// it at once).
Future<void> setVoiceEffect({String? effect, bool? denoise}) async {
  final call = callState.value;
  if (call == null) return;
  final e = effect ?? call.voiceEffect;
  final d = denoise ?? call.denoise;
  if (await VoiceFxNative.configure(e, d)) {
    _set((c) => c.copyWith(voiceEffect: e, denoise: d));
  } else {
    showToast(tr('voiceFx.error'), error: true);
  }
}

/// Turns our camera on in a call that has none of ours yet: a voice call (or a video call whose
/// camera was unavailable at the start). The video section is added to the call's own peer
/// connection with a "renegotiate" offer; the peer sees the picture and can turn on its own
/// camera the same way. Only for a peer that said it supports it (call_camera.dart): an older
/// version would answer and never show the video.
Future<void> _startCamera() async {
  final call = callState.value;
  final s = _session;
  if (call == null || s == null || s.ended || s.pc == null || s.stream == null || s.peerDevice == null) return;
  if (call.cameraStarting || !call.inProgress || call.screenOn) return;
  if (!call.peerCanCamera) {
    showToast(tr('call.cameraNeedsUpdate', args: {'name': call.peerName}));
    return;
  }
  _set((c) => c.copyWith(cameraStarting: true));
  MediaStream? camera;
  var added = false;
  try {
    camera = await navigator.mediaDevices.getUserMedia({'audio': false, 'video': cameraConstraints()});
    final tracks = camera.getVideoTracks();
    final pc = s.pc;
    final stream = s.stream;
    // The call ended while the system asked for the camera.
    if (_session != s || s.ended || pc == null || stream == null || tracks.isEmpty || stream.getVideoTracks().isNotEmpty) {
      await _release(camera);
      if (_session == s) _set((c) => c.copyWith(cameraStarting: false));
      return;
    }
    final track = tracks.first;
    // A section our screen was shared on (sending nothing since) carries the camera; otherwise
    // in our stream (the peer sees one stream), which also takes over a section that so far
    // only receives the peer's video.
    final idle = await _videoTransceiver(pc);
    if (idle != null && idle.sender.track == null && await idle.getDirection() == TransceiverDirection.SendRecv) {
      await idle.sender.replaceTrack(track);
    } else {
      await pc.addTrack(track, stream);
    }
    // Kept in the call's stream: the call's end stops it, the preview shows it.
    await stream.addTrack(track);
    added = true;
  } catch (e) {
    debugPrint('camera unavailable for call: $e');
    if (camera != null && !added) {
      try {
        await _release(camera);
      } catch (_) {}
    }
    if (_session == s) {
      _set((c) => c.copyWith(cameraStarting: false));
      showToast(tr('call.cameraError'));
    }
    return;
  }
  if (_session != s || s.ended) return;
  // The phone is held in front of the face now: the loudspeaker, as in a video call.
  _set((c) => c.copyWith(cameraStarting: false, cameraOn: true, autoCameraOff: false, localStream: s.stream));
  unawaited(audioOutput.preferSpeaker());
  unawaited(_signal('media', {'camera': true}));
  unawaited(_renegotiate(s));
}

void toggleCamera() {
  final call = callState.value;
  final s = _session;
  final tracks = s?.stream?.getVideoTracks() ?? const <MediaStreamTrack>[];
  if (call != null && s != null && tracks.isEmpty) {
    unawaited(_startCamera());
    return;
  }
  if (call == null || s == null || tracks.isEmpty) return;
  final on = !call.cameraOn;
  tracks.first.enabled = on;
  _set((c) => c.copyWith(cameraOn: on, autoCameraOff: false));
  // Before the answer the peer device is unknown: the state is sent once it answers.
  if (s.peerDevice != null && call.phase != CallPhase.incoming) unawaited(_signal('media', {'camera': on}));
}

Future<void> switchCamera() async {
  final tracks = _session?.stream?.getVideoTracks() ?? const <MediaStreamTrack>[];
  if (tracks.isEmpty) return;
  try {
    await Helper.switchCamera(tracks.first);
  } catch (e) {
    debugPrint('switch camera: $e');
  }
}

// --- adding a person: the call continues as a group call ------------------------------------

/// The move did not happen: this call goes on as it was.
void _moveFailed(_Session s, {required bool tell}) {
  if (_session != s || s.ended) return;
  s.moveTimer?.cancel();
  final conversationId = s.moveConversation;
  s.moveConversation = null;
  _set((c) => c.copyWith(moving: false));
  // Out of the group call we entered for it (the added person may still be ringing: the call
  // there ends when the last one leaves).
  if (conversationId != null && groupCallState.value?.conversationId == conversationId) unawaited(leaveGroupCall());
  if (tell) showToast(tr('call.addFailed'));
}

/// We are in the group call of [conversationId]: this call ends once the peer is connected
/// there ([callMovedTo]), or goes on if that takes too long.
void _awaitMove(_Session s, String conversationId, {required bool tell}) {
  s.moveConversation = conversationId;
  s.moveTimer?.cancel();
  s.moveTimer = Timer(_moveTimeout, () => _moveFailed(s, tell: tell));
}

bool _inGroupCall(String conversationId) {
  final g = groupCallState.value;
  return g != null && g.conversationId == conversationId && g.phase == GroupCallPhase.active;
}

/// Adds people to the call: it continues as a group call with them (see the top of the file).
Future<void> addToCall(List<String> accountIds) async {
  final call = callState.value;
  final s = _session;
  if (call == null || s == null || s.ended || s.peerDevice == null || call.phase != CallPhase.active || call.moving) return;
  if (!call.peerCanGroup) {
    showToast(tr('call.addNeedsUpdate', args: {'name': call.peerName}));
    return;
  }
  final added = accountIds.toSet().where((id) => id != call.peerAccountId).take(callAddMax).toList();
  if (added.isEmpty || groupCallState.value != null) return;
  _set((c) => c.copyWith(moving: true));
  final names = [
    appData.profile?.name ?? '',
    call.peerName,
    for (final id in added) appData.contacts[id]?.displayName ?? '',
  ];
  final String conversationId;
  final String groupId;
  try {
    final conv = await backend.groupForCall(accountIds: [call.peerAccountId, ...added], name: callGroupName(names));
    final gid = conv.groupId;
    if (gid == null) throw StateError('not a group');
    store.upsertConversation(conv);
    conversationId = conv.id;
    groupId = gid;
  } catch (e) {
    debugPrint('call: group for the call: $e');
    _moveFailed(s, tell: true);
    return;
  }
  if (_session != s || s.ended) return;
  // Our camera goes along if it is on; nobody else's starts by itself.
  await startGroupCall(conversationId, video: callState.value?.cameraOn == true, movingFrom: call.callId);
  // This call ended meanwhile: the group call (if we got in) simply goes on.
  if (_session != s || s.ended) return;
  final callId = groupCallState.value?.callId ?? '';
  if (!_inGroupCall(conversationId) || callId.isEmpty) {
    _moveFailed(s, tell: true);
    return;
  }
  _awaitMove(s, conversationId, tell: true);
  await _signal('move', {'group_id': groupId, 'call_id': callId});
}

/// The peer added a person: we join the group call it started and this call ends once we are
/// connected to the peer there. Only a call the peer itself started, in a group we are in.
Future<void> _followMove(_Session s, String groupId, String callId) async {
  final call = callState.value;
  if (call == null) return;
  _set((c) => c.copyWith(moving: true));
  final deadline = DateTime.now().add(_moveWait);
  String? conversationId;
  // The new group and its call arrive on their own (group messages), maybe after the "move".
  while (_session == s && !s.ended && DateTime.now().isBefore(deadline)) {
    Conversation? conv;
    for (final c in appData.conversations.values) {
      if (c.groupId == groupId) conv = c;
    }
    if (conv != null) {
      await refreshGroupCall(conv.id);
      final info = groupCallsOngoing.value[conv.id];
      if (info != null && !info.ended && info.callId == callId && info.startedBy == call.peerAccountId) {
        conversationId = conv.id;
        break;
      }
    }
    await Future<void>.delayed(const Duration(milliseconds: 400));
  }
  if (_session != s || s.ended) return;
  if (conversationId == null || groupCallState.value != null) {
    _moveFailed(s, tell: false);
    return;
  }
  showToast(tr('call.movedToGroup', args: {'name': call.peerName}));
  await joinGroupCall(conversationId, video: callState.value?.cameraOn == true, movingFrom: call.callId);
  if (_session != s || s.ended) return;
  if (!_inGroupCall(conversationId)) {
    _moveFailed(s, tell: false);
    return;
  }
  _awaitMove(s, conversationId, tell: false);
}

/// From the group call (group_calls.dart): our pair with [accountId] is connected there. If that
/// is the call this one is being moved into, this one is over (no gap in the voice).
void callMovedTo(String conversationId, String accountId) {
  final call = callState.value;
  final s = _session;
  if (call == null || s == null || s.ended || s.moveConversation != conversationId || call.peerAccountId != accountId) return;
  s.moveTimer?.cancel();
  s.moveConversation = null;
  unawaited(_endCall('answered', notifyPeer: true, reason: 'moved', moved: true));
}

/// From the group call: the user left it. If this call was being moved there, the user hung
/// up: this call ends too (a failed move clears the target first and keeps the call).
void callMoveLeft(String conversationId) {
  final s = _session;
  if (s == null || s.ended || s.moveConversation != conversationId) return;
  s.moveTimer?.cancel();
  s.moveConversation = null;
  unawaited(hangUp());
}

/// Asks the peer (a desktop) to share its screen.
void askForScreen() {
  final call = callState.value;
  final s = _session;
  if (call == null || s == null || s.peerDevice == null || call.screenAsked || call.remoteScreenOn) return;
  if (call.phase != CallPhase.connecting && call.phase != CallPhase.active) return;
  _set((c) => c.copyWith(screenAsked: true));
  unawaited(_signal('screen', {'request': true}));
  s.askTimer?.cancel();
  s.askTimer = Timer(_askTimeout, () {
    if (_session == s) _set((c) => c.copyWith(screenAsked: false));
  });
}

/// The call's video section (sending or only receiving), if it has one.
Future<RTCRtpTransceiver?> _videoTransceiver(RTCPeerConnection pc) async {
  try {
    for (final t in await pc.getTransceivers()) {
      if (t.receiver.track?.kind == 'video') return t;
    }
  } catch (e) {
    debugPrint('call: transceivers: $e');
  }
  return null;
}

/// Shares this phone's screen with the peer (Android; the system asks first). In a video call
/// the screen takes the camera's place on the wire; in a voice call a video section is added.
Future<void> startScreenShare() async {
  final call = callState.value;
  final s = _session;
  if (call == null || s == null || s.ended || s.pc == null || call.screenOn || !call.inProgress) return;
  if (!ScreenShare.supported) return;
  final capture = await ScreenShare.capture();
  if (capture is! ScreenCaptured) {
    if (capture is ScreenCaptureFailed && _session == s) showToast(tr('call.screenError'), error: true);
    return;
  }
  final stream = capture.stream;
  final track = stream.getVideoTracks().first;
  final pc = s.pc;
  if (_session != s || s.ended || pc == null || callState.value?.screenOn == true) {
    await ScreenShare.stop(stream);
    return;
  }
  s.screen = stream;
  var needOffer = false;
  try {
    final tx = await _videoTransceiver(pc);
    if (tx != null) {
      await tx.sender.replaceTrack(track);
      // A video call without our camera only receives: the section now sends too.
      final direction = await tx.getDirection();
      if (direction == TransceiverDirection.RecvOnly || direction == TransceiverDirection.Inactive) {
        await tx.setDirection(TransceiverDirection.SendRecv);
        if (s.stream != null) await tx.sender.setStreams([s.stream!]);
        needOffer = true;
      }
    } else {
      // Voice call: the video section, in our stream (the peer sees one stream).
      await pc.addTrack(track, s.stream ?? stream);
      needOffer = true;
    }
  } catch (e) {
    debugPrint('screen share: $e');
    s.screen = null;
    await ScreenShare.stop(stream);
    if (_session == s) showToast(tr('call.screenError'), error: true);
    return;
  }
  if (_session != s || s.ended) return;
  _set((c) => c.copyWith(screenOn: true, screenRequest: false));
  unawaited(_signal('media', {'screen': true}));
  if (needOffer) unawaited(_renegotiate(s));
}

/// Stops sharing our screen; in a video call the camera is back on the wire.
Future<void> stopScreenShare() async {
  final call = callState.value;
  final s = _session;
  if (call == null || s == null || !call.screenOn) return;
  final stream = s.screen;
  s.screen = null;
  _set((c) => c.copyWith(screenOn: false));
  if (stream != null) unawaited(ScreenShare.stop(stream));
  final pc = s.pc;
  if (pc == null || s.ended) return;
  // The video section stays (sending nothing in a voice call) for a later share or the camera.
  final camera = s.stream?.getVideoTracks().firstOrNull;
  try {
    await (await _videoTransceiver(pc))?.sender.replaceTrack(camera);
  } catch (e) {
    debugPrint('call: camera back after screen share: $e');
  }
  unawaited(_signal('media', {'screen': false}));
}

/// Answers the peer's request to see our screen: shares it, or says no (also when the system's
/// dialog was cancelled).
Future<void> answerScreenRequest(bool share) async {
  if (callState.value?.screenRequest != true) return;
  _set((c) => c.copyWith(screenRequest: false));
  if (share) await startScreenShare();
  if (callState.value != null && callState.value?.screenOn != true) unawaited(_signal('screen', {'declined': true}));
}

Future<void> _release(MediaStream? stream) async {
  if (stream == null) return;
  for (final t in stream.getTracks()) {
    await t.stop();
  }
  await stream.dispose();
}

// --- incoming signals -----------------------------------------------------------------------

/// Well-formed remote candidates, within the per-call budget of [s].
List<RTCIceCandidate> _candidatesOf(_Session s, Map<String, dynamic>? data) {
  final list = data?['candidates'];
  if (list is! List) return const [];
  final out = <RTCIceCandidate>[];
  for (final raw in list) {
    if (s.remoteIceCount >= maxRemoteIce) break;
    final c = cleanCandidate(raw);
    if (c == null) continue;
    s.remoteIceCount++;
    out.add(RTCIceCandidate(c.candidate, c.sdpMid, c.sdpMLineIndex));
  }
  return out;
}

String? _sdpOf(Map<String, dynamic>? data) {
  final sdp = data?['sdp'];
  if (sdp is! String) return null;
  if (!validSdp(sdp)) {
    debugPrint('call: remote SDP rejected');
    return null;
  }
  return sdp;
}

Future<void> _recordMissed(CallSignalEvent ev, {String status = 'missed'}) async {
  try {
    await backend.recordCall(
      conversationId: ev.conversationId!,
      callId: ev.callId,
      callerAccountId: ev.accountId,
      status: status,
      durationMs: 0,
      startedAt: DateTime.now().millisecondsSinceEpoch,
    );
  } catch (_) {}
}

Future<void> handleCallSignal(CallSignalEvent ev) async {
  final call = callState.value;
  final s = _session;
  final current = call != null && s != null && call.callId == ev.callId ? call : null;

  if (ev.fromMe) {
    // Answered or declined on another of our devices: stop ringing here.
    if (current?.phase == CallPhase.incoming && (ev.kind == 'hangup' || ev.kind == 'answer')) _cleanup();
    if (current == null && (ev.kind == 'hangup' || ev.kind == 'answer')) _endOrphanSystemCall(ev.callId);
    return;
  }

  switch (ev.kind) {
    case 'offer':
      final sdp = _sdpOf(ev.data);
      if (sdp == null || ev.conversationId == null) return;
      // The same offer again (resent, or delivered twice): we are already handling it.
      if (call?.callId == ev.callId) return;
      // Glare: we are calling this peer while they call us. Both sides decide the same way:
      // the lower call id wins. The winner ignores the other offer (the peer switches to it);
      // the loser drops its own call silently and rings for the winner's.
      if (call != null && s != null && call.outgoing && call.phase == CallPhase.outgoing && call.peerAccountId == ev.accountId) {
        if (call.callId.compareTo(ev.callId) < 0) return;
        // Stops the peer's other devices from ringing for our call; the device that called us
        // ignores it (another call id).
        await _signal('hangup', {'reason': 'glare'});
        if (_session == s) _cleanup();
      }
      if (callState.value != null || groupCallState.value != null) {
        // Already in a call: tell the caller we are busy.
        try {
          await backend.callSignal(accountId: ev.accountId, callId: ev.callId, kind: 'busy', targetDevice: ev.deviceId);
        } catch (_) {}
        await _recordMissed(ev);
        return;
      }
      // Declined on the notification or the system call screen before the offer arrived.
      if (_pendingDecline.remove(ev.callId)) {
        try {
          await backend.callSignal(accountId: ev.accountId, callId: ev.callId, kind: 'hangup', data: {'reason': 'declined'}, targetDevice: ev.deviceId);
          // Our other devices stop ringing.
          await backend.callSignal(accountId: ev.accountId, callId: ev.callId, kind: 'hangup', data: {'reason': 'declined_elsewhere'}, toOwnDevices: true);
        } catch (_) {}
        unawaited(CallKit.end(ev.callId));
        // We refused it ourselves: a declined call, not a missed one (no missed-call notice).
        await _recordMissed(ev, status: 'declined');
        return;
      }
      final conv = appData.conversations[ev.conversationId];
      final contact = appData.contacts[ev.accountId];
      final video = ev.data?['video'] == true;
      useVideoRules(callRules());
      final ns = _Session(ev.callId)
        ..peerDevice = ev.deviceId
        ..offerSdp = sdp
        ..relay = ev.relay;
      _session = ns;
      final peerName = conv?.title ?? contact?.displayName ?? '';
      callState.value = CallState(
        callId: ev.callId,
        conversationId: ev.conversationId!,
        peerAccountId: ev.accountId,
        peerName: peerName,
        peerAvatar: conv?.avatarPath ?? contact?.avatarPath,
        outgoing: false,
        phase: CallPhase.incoming,
        ringing: true,
        video: video,
        cameraOn: video,
        remoteCameraOn: video,
        peerCanCamera: peerSupportsCamera(ev.data),
        peerCanGroup: peerSupportsGroup(ev.data),
        startedAt: DateTime.now().millisecondsSinceEpoch,
      );
      _setPrivacy(ev.privacy);
      unawaited(_signal('ringing'));
      ns.ringTimer = Timer(_ringTimeout, () => unawaited(_endCall('missed', notifyPeer: false)));
      _expectedCalls.remove(ev.callId)?.cancel();
      // Auto-answer (Android only; state/auto_answer.dart): answered here without ringing when
      // the app is on screen, as a tap on Answer would. Otherwise it rings as any call, with
      // the notification below, the app brings itself to the front (_bringAutoCallUp), and the
      // call is answered once the app is visible (answerWaitingAutoCall). Never answered with
      // the app off screen.
      final plan = incomingPlan(
        autoAnswer: ev.autoAnswer,
        autoAnswerVideo: ev.autoAnswerVideo,
        video: video,
        android: AutoAnswerService.supported,
        visible: autoAnswerVisibleNow(),
      );
      ns.autoCamera = plan.camera;
      if (plan.answer) {
        if (_pendingAnswer == ev.callId) _pendingAnswer = null;
        await _autoAccept(ns);
        return;
      }
      ns.autoPending = plan.whenVisible;
      // Not when it was answered already (below): the answer does the same at once.
      if (_pendingAnswer != ev.callId && callRules().prepareRinging) ns.prepared = _prepareAnswer(ns);
      // "Show who is calling" off (state/call_identity.dart): the lock screen must not show who
      // is calling.
      final showCaller = showCallerOn() && peerName.trim().isNotEmpty;
      final title = showCaller ? tr(video ? 'call.incomingVideoTitle' : 'call.incomingTitle') : kBrandName;
      final body = showCaller ? peerName : tr('call.incomingTitle');
      // iOS rings through CallKit: reported by the VoIP push already (then only updated), or
      // now. No second ringtone or notification then. The handle lists the caller in the
      // phone's Recents when the call history setting is on.
      final callKitName = callScreenName(peerName, show: showCaller);
      final handle = peerCallHandle(ev.accountId);
      var viaCallKit = CallKit.known.contains(ev.callId);
      if (viaCallKit) {
        unawaited(CallKit.update(ev.callId, name: callKitName, video: video, handle: handle));
      } else {
        viaCallKit = await CallKit.reportIncoming(ev.callId, name: callKitName, video: video, handle: handle);
      }
      // Ended meanwhile: _cleanup took the call off CallKit too. Or auto-answered meanwhile (the
      // app came to the front): no ringtone or notification for a call in progress.
      if (_session != ns || ns.ended || ns.autoAnswer) return;
      if (!viaCallKit) {
        unawaited(_playSound(ns, startRingtone));
        if (!appInForeground) {
          final shown = Platform.isAndroid
              ? Notifications.instance.showIncomingCall(
                  callId: ev.callId,
                  title: title,
                  body: body,
                  answerLabel: tr('call.accept'),
                  declineLabel: tr('call.decline'),
                )
              : Notifications.instance.showSimple(title, body);
          // Auto-answer: after the notification (the native side checks that it shows), the app
          // comes to the front by itself and answers there (answerWaitingAutoCall).
          unawaited(plan.bringUp ? shown.then((_) => _bringAutoCallUp(ns)) : shown);
        }
      }
      // Answered on the notification or the system call screen before the offer arrived.
      if (_pendingAnswer == ev.callId) {
        _pendingAnswer = null;
        unawaited(setShowOverLockScreen(true));
        unawaited(acceptCall());
      }
    case 'ringing':
      if (current?.outgoing == true) _set((c) => c.copyWith(ringing: true));
    case 'answer':
      if (current != null && s != null && s.renegotiatePending && !s.restartPending && ev.deviceId == s.peerDevice && current.inProgress) {
        // Answer to our renegotiation (our camera's video section).
        final sdp = _sdpOf(ev.data);
        final pc = s.pc;
        if (sdp == null || pc == null) return;
        s.renegotiatePending = false;
        try {
          await pc.setRemoteDescription(RTCSessionDescription(sdp, 'answer'));
          // The video sender is new: voice keeps its priority over it.
          unawaited(prioritizeAudio(pc, _capsOf(s), s.video.step, callState.value?.screenOn ?? false));
        } catch (e) {
          debugPrint('call: renegotiation answer rejected: $e');
        }
        return;
      }
      if (current != null && current.outgoing && s != null && s.restartPending && ev.deviceId == s.peerDevice) {
        // Answer to our ICE restart.
        final sdp = _sdpOf(ev.data);
        final pc = s.pc;
        if (sdp == null || pc == null) return;
        s.restartPending = false;
        try {
          await pc.setRemoteDescription(RTCSessionDescription(sdp, 'answer'));
        } catch (e) {
          debugPrint('call: restart answer rejected: $e');
          return;
        }
        if (_session != s) return;
        s.remoteDescriptionSet = true;
        await _applyRemoteIce();
        _flushLocalIce();
        return;
      }
      if (current == null || !current.outgoing || current.phase != CallPhase.outgoing || s == null) return;
      final sdp = _sdpOf(ev.data);
      final pc = s.pc;
      if (sdp == null || pc == null) return;
      s.peerDevice = ev.deviceId;
      if (resendEarlyIce(s.earlyIce.length)) s.localIce.insertAll(0, s.earlyIce);
      s.earlyIce.clear();
      s.diag.answered(DateTime.now().millisecondsSinceEpoch);
      _stopSound();
      s.ringTimer?.cancel();
      _set((c) => c.copyWith(phase: CallPhase.connecting, peerCanCamera: peerSupportsCamera(ev.data), peerCanGroup: peerSupportsGroup(ev.data)));
      _setPrivacy(ev.privacy);
      // Asked while the call was ringing.
      if (current.privacy.askedByMe && !s.askedInOffer) unawaited(_signal('protect', {'on': true}));
      if (current.video && callState.value?.cameraOn == false) unawaited(_signal('media', {'camera': false}));
      await pc.setRemoteDescription(RTCSessionDescription(sdp, 'answer'));
      s.remoteDescriptionSet = true;
      await _applyRemoteIce();
      _flushLocalIce();
    case 'reoffer':
      // The caller restarts ICE on the call in progress (same peer connection).
      if (current == null || s == null || current.outgoing || ev.deviceId != s.peerDevice) return;
      if (current.phase != CallPhase.connecting && current.phase != CallPhase.active) return;
      final sdp = _sdpOf(ev.data);
      final pc = s.pc;
      if (sdp == null || pc == null) return;
      // The caller restarts at most every [_restartEvery]: anything faster is not ours.
      final now = DateTime.now();
      final last = s.lastRestart;
      if (last != null && now.difference(last) < const Duration(seconds: 4)) return;
      s.lastRestart = now;
      // New candidates (with a fresh budget) wait until the new description is set.
      s.remoteDescriptionSet = false;
      s.remoteIce.clear();
      s.remoteIceCount = 0;
      try {
        // Our renegotiation offer gives way to the caller's restart.
        await _yieldToOffer(s, pc);
        await pc.setRemoteDescription(RTCSessionDescription(sdp, 'offer'));
        await preferVideoCodecs(pc);
        final answer = tuned(await pc.createAnswer());
        if (_session != s || s.ended) return;
        await pc.setLocalDescription(answer);
        if (_session != s || s.ended) return;
        s.remoteDescriptionSet = true;
        await _signal('answer', {'sdp': answer.sdp});
      } catch (e) {
        debugPrint('call: restart offer rejected: $e');
        if (_session == s) s.remoteDescriptionSet = true;
        return;
      }
      await _applyRemoteIce();
      _flushLocalIce();
    case 'renegotiate':
      // The media of the call in progress changed (the peer's screen or camera in a voice
      // call): a new offer from the device we talk to, on the same peer connection, answered
      // like a restart.
      if (current == null || s == null || ev.deviceId != s.peerDevice) return;
      if (current.phase != CallPhase.connecting && current.phase != CallPhase.active) return;
      final sdp = _sdpOf(ev.data);
      final pc = s.pc;
      if (sdp == null || pc == null) return;
      try {
        // An offer of ours is waiting for its answer (an ICE restart, or our camera): as the
        // caller we keep it and the peer gives way; as the callee we give way.
        if (!await _yieldToOffer(s, pc)) return;
        await pc.setRemoteDescription(RTCSessionDescription(sdp, 'offer'));
        await preferVideoCodecs(pc);
        final answer = tuned(await pc.createAnswer());
        if (_session != s || s.ended) return;
        await pc.setLocalDescription(answer);
        if (_session != s || s.ended) return;
        await _signal('answer', {'sdp': answer.sdp});
      } catch (e) {
        debugPrint('call: renegotiation offer rejected: $e');
        return;
      }
      unawaited(prioritizeAudio(pc, _capsOf(s), s.video.step, callState.value?.screenOn ?? false));
      await _applyRemoteIce();
      _flushLocalIce();
    case 'ice':
      if (current == null || s == null) return;
      // Before the answer, only candidates from the device we will talk to matter.
      if (s.peerDevice != null && ev.deviceId != s.peerDevice) return;
      s.remoteIce.addAll(_candidatesOf(s, ev.data));
      await _applyRemoteIce();
    case 'media':
      if (current == null || s == null || ev.deviceId != s.peerDevice) return;
      final camera = ev.data?['camera'];
      if (camera is bool) {
        // A voice call: the screen changes to the peer's picture, say why.
        if (camera && !current.remoteCameraOn && !current.video && current.inProgress) {
          showToast(tr('call.peerCameraStarted', args: {'name': current.peerName}));
        }
        _set((c) => c.copyWith(remoteCameraOn: camera));
      }
      final screen = ev.data?['screen'];
      if (screen is bool) {
        if (screen) s.askTimer?.cancel();
        _set((c) => c.copyWith(remoteScreenOn: screen, screenAsked: screen ? false : null));
      }
    case 'screen':
      if (current == null || s == null || ev.deviceId != s.peerDevice) return;
      if (ev.data?['request'] == true) {
        if (!ScreenShare.supported) {
          // iOS cannot share its screen.
          unawaited(_signal('screen', {'declined': true, 'unsupported': true}));
        } else if (current.screenOn) {
          // Already shared: say so again.
          unawaited(_signal('media', {'screen': true}));
        } else {
          _set((c) => c.copyWith(screenRequest: true));
        }
      } else if (ev.data?['declined'] == true && current.screenAsked) {
        s.askTimer?.cancel();
        _set((c) => c.copyWith(screenAsked: false));
        final key = ev.data?['unsupported'] == true ? 'call.screenUnsupported' : 'call.screenDeclined';
        showToast(tr(key, args: {'name': current.peerName}));
      }
    case 'protect':
      if (current == null || s == null || ev.deviceId != s.peerDevice) return;
      _setPrivacy(ev.privacy);
      final captured = ev.data?['captured'];
      if (captured == 'screenshot' || captured == 'recording') {
        showToast(tr('system.$captured', args: {'actor': current.peerName}));
      }
    case 'react':
      if (current == null || s == null || ev.deviceId != s.peerDevice || !current.inProgress) return;
      final emoji = cleanReaction(ev.data);
      if (emoji != null) callReactions.add('peer', emoji);
    case 'move':
      // The peer added a person: the call continues as a group call.
      if (current == null || s == null || ev.deviceId != s.peerDevice || current.phase != CallPhase.active) return;
      if (current.moving || groupCallState.value != null) return;
      final target = moveTarget(ev.data);
      if (target != null) unawaited(_followMove(s, target.groupId, target.callId));
    case 'busy':
      if (current != null && current.outgoing && current.phase == CallPhase.outgoing) {
        showToast(tr('call.busy', args: {'name': current.peerName}));
        await _endCall('busy', notifyPeer: false);
      }
    case 'hangup':
      if (current == null || s == null) {
        // The caller gave up before its offer reached us: the system call screen (shown by
        // the push) must not keep ringing, or open a call with no one on the other side.
        _endOrphanSystemCall(ev.callId);
        return;
      }
      // Once connected, only the device we talk to can end the call.
      if (s.peerDevice != null && ev.deviceId != s.peerDevice && current.phase != CallPhase.incoming) return;
      final reason = ev.data?['reason'] is String ? ev.data!['reason'] as String : '';
      if (current.outgoing && reason == 'calls_disabled') {
        // The peer turned calls off (their core answers for them).
        showToast(tr('call.callsDisabledBy', args: {'name': current.peerName}));
        await _endCall('unavailable', notifyPeer: false);
        return;
      }
      if (current.outgoing && reason == 'need_permission') {
        // The peer has not accepted our conversation and our first calls are used up: the
        // call did not ring there. Say why, or it looks like nobody answered.
        showToast(tr('call.needPermissionBy', args: {'name': current.peerName}));
      }
      // The peer gave up on a connection that stayed down: dropped for us too.
      if (reason == 'failed' && current.inProgress) {
        await _endCall('failed', notifyPeer: false, lost: true);
        return;
      }
      final status = current.outgoing
          ? (reason == 'declined' ? 'declined' : 'missed')
          : current.phase == CallPhase.incoming
              ? 'missed'
              : 'answered';
      // The peer is already connected to us in the group call this one was being moved into.
      final moving = s.moveConversation;
      final moved = reason == 'moved' && moving != null && _inGroupCall(moving);
      if (moved) {
        s.moveTimer?.cancel();
        s.moveConversation = null;
      }
      await _endCall(status, notifyPeer: false, moved: moved);
  }
}

/// The one-to-one call in progress was answered by auto-answer (its notification says so).
bool get callAutoAnswered => _session?.autoAnswer ?? false;

/// Answers [s] by itself (auto-answer), only with the app on screen: one short tone, so whoever
/// is near the phone hears that it opened a call, then the same path as a tap on Answer (call
/// screen, camera per the setting). The call stays over the lock screen and the screen stays on
/// until it ends (_cleanup), so the call is never running unseen.
Future<void> _autoAccept(_Session s) async {
  s.autoAnswer = true;
  s.autoPending = false;
  unawaited(setShowOverLockScreen(true));
  unawaited(AutoAnswerService.keepScreenOn(true));
  unawaited(playAutoAnswerTone());
  await acceptCall();
}

/// A ringing auto-answer call while the app is hidden: the app is brought to the front, over
/// the lock screen. If Android refuses (no "display over other apps"), the call goes on ringing
/// as any call, with its notification (full-screen over the lock screen, a banner otherwise).
Future<void> _bringAutoCallUp(_Session s) async {
  if (_session != s || s.ended || !s.autoPending || appInForeground) return;
  final up = await AutoAnswerService.bringToFront(s.callId);
  debugPrint('auto-answer: ${up ? 'bringing the call to the front' : 'cannot come to the front; ringing'}');
}

/// The app became visible (the incoming-call notification's full-screen intent brought it up
/// over the lock screen, or someone opened it): a call that rings although the core marked it
/// for auto-answer is answered now.
Future<void> answerWaitingAutoCall() async {
  final s = _session;
  final call = callState.value;
  if (s == null || call == null || !s.autoPending || call.phase != CallPhase.incoming || s.ended) return;
  if (!autoAnswerVisibleNow()) return;
  _stopSound();
  await _autoAccept(s);
}

// --- pushes, notification actions and CallKit (state/push_handling.dart) ---------------------

/// Answered before the offer was fetched (notification action, CallKit, cold start).
String? _pendingAnswer;

/// Calls on the system call screen (CallKit) still waiting for their offer.
final _systemCallWatch = <String, Timer>{};

/// Ends [callId] on the system call screen if no call with this id is set up within [after]:
/// the caller hung up before its offer reached us, or the offer was too old and dropped by the
/// core. Answered, it would otherwise show a running timer with no one on the other side.
void watchSystemCall(String callId, Duration after) {
  if (!CallKit.known.contains(callId)) return;
  _systemCallWatch.remove(callId)?.cancel();
  _systemCallWatch[callId] = Timer(after, () {
    _systemCallWatch.remove(callId);
    if (callState.value?.callId == callId) return;
    _endOrphanSystemCall(callId);
  });
}

/// A call we never set up (no offer) ended: the system call screen and a pending answer go.
void _endOrphanSystemCall(String callId) {
  _systemCallWatch.remove(callId)?.cancel();
  final answered = _pendingAnswer == callId;
  if (answered) _pendingAnswer = null;
  unawaited(CallKit.end(callId, failed: answered));
}

/// Declined before the offer was fetched.
final _pendingDecline = <String>{};

/// Calls of another account on this phone shown by CallKit: answering opens the accounts list.
final _otherAccountCalls = <String>{};

/// Call pushes waiting for their offer (fallback notification if it does not come).
final _expectedCalls = <String, Timer>{};

void markOtherAccountCall(String callId) => _otherAccountCalls.add(callId);

/// "answer", "decline", or "" (notification tapped) for the call [callId], from an
/// incoming-call notification or the system call screen.
Future<void> handleCallAction(String action, String callId) async {
  if (callId.isEmpty) return;
  final call = callState.value;
  final current = call != null && call.callId == callId ? call : null;
  if (_otherAccountCalls.remove(callId)) {
    unawaited(CallKit.end(callId));
    // The call is for another account: show the accounts on this phone.
    if (action == 'answer') Notifications.instance.onOpenProfiles?.call();
    return;
  }
  switch (action) {
    case 'answer':
      if (current?.phase == CallPhase.incoming) {
        // Over the lock screen only for a call that is really ringing (an "answer" for an
        // unknown id must not leave the app showing over the keyguard).
        unawaited(setShowOverLockScreen(true));
        await acceptCall();
      } else if (current == null) {
        _pendingAnswer = callId;
        // The offer has a few seconds to arrive, or the call is over.
        watchSystemCall(callId, const Duration(seconds: 10));
        try {
          await backend.pushWake();
        } catch (_) {}
      }
    case 'decline':
      if (current != null) {
        await hangUp();
      } else {
        _pendingDecline.add(callId);
        if (_pendingAnswer == callId) _pendingAnswer = null;
      }
    default:
      // Notification tapped (or full-screen intent): the app shows the ringing call.
      unawaited(setShowOverLockScreen(current != null));
  }
}

/// The core silenced a call (it became a missed call): the generic notification is not needed.
void cancelExpectedCall(String callId) => _expectedCalls.remove(callId)?.cancel();

/// A call push arrived for the open account: the offer should follow. If it does not within a
/// few seconds (fetch failed), a generic incoming-call notification still tells the user.
void expectCall(String callId) {
  if (callId.isEmpty || callState.value?.callId == callId || CallKit.known.contains(callId)) return;
  _expectedCalls.remove(callId)?.cancel();
  _expectedCalls[callId] = Timer(const Duration(seconds: 10), () {
    _expectedCalls.remove(callId);
    // Calls turned off: the core never delivers the offer and the caller is told.
    // A notification profile that lets only some calls ring: the call may be one of those it
    // silences (the core would have announced it as missed), so no generic ring.
    final profile = activeProfile();
    final profileQuiet = profile != null && !profile.callsFromEveryone;
    if (callState.value?.callId == callId || appInForeground || dndActive() || profileQuiet || !callsAllowed() || !Platform.isAndroid) return;
    unawaited(Notifications.instance.showIncomingCall(
      callId: callId,
      title: kBrandName,
      body: tr('call.incomingTitle'),
      answerLabel: tr('call.accept'),
      declineLabel: tr('call.decline'),
    ));
  });
}

/// Random UUID v4 for the call id.
String _uuid() {
  final r = _rng;
  final b = List<int>.generate(16, (_) => r.nextInt(256));
  b[6] = (b[6] & 0x0f) | 0x40;
  b[8] = (b[8] & 0x3f) | 0x80;
  final h = b.map((x) => x.toRadixString(16).padLeft(2, '0')).join();
  return '${h.substring(0, 8)}-${h.substring(8, 12)}-${h.substring(12, 16)}-${h.substring(16, 20)}-${h.substring(20)}';
}

final _rng = Random.secure();

/// Android: keep gathering candidates during the call, so a network change (Wi-Fi <-> mobile
/// data) moves the call to the new network without waiting for an ICE restart.
const _networkChange = {'continualGatheringPolicy': 'gather_continually'};
