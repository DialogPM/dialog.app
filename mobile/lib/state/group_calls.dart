// Group voice and video calls (port of app/src/store/groupCalls.ts): full mesh, one WebRTC peer
// connection per pair of participants, no media server; large calls (`GroupCallInfo.sfu`) go
// through the media server instead, with end-to-end encrypted frames (group_calls_sfu.dart).
// Signaling and the participant list
// come from the core (crates/chat-core/src/engine/group_calls.rs). Interoperates with the
// desktop app.
//
// The device with the smaller (account_id, device_id) makes the offer of a pair, so late
// joiners and people already in the call never offer to each other at the same time.
//
// In the call (end-to-end encrypted signals through the core, see its module docs): raised
// hands (part of everyone's presence, so who joins later sees them in order), emoji reactions,
// asking someone to mute (they mute themselves; nobody unmutes anyone) and, for group admins,
// taking someone out of the call. Joining a call that already has `auto_mute_from` others in it
// starts muted. The layout (grid or speaker) is remembered on this device; a pinned tile is not.
//
// Calls without captures (call_privacy.dart, [protectGroupCall]): anyone in the call asks, and
// every device that can keeps the call out of screenshots and recordings until it ends. Who can,
// and that it was asked, comes with the core's participant list, so also to who joins later. A
// one-to-one call without captures that continues here brings that along. A capture seen here all
// the same is told to everyone in the call.

import 'dart:async';
import 'dart:convert';
import 'dart:io' show ContentType, HttpClient;

import 'package:flutter/foundation.dart';
import 'package:flutter_webrtc/flutter_webrtc.dart';

import '../app/globals.dart';
import '../core/backend.dart';
import '../core/models.dart';
import '../l10n/i18n.dart';
import '../services/call_sounds.dart';
import '../services/callkit.dart';
import '../services/network_type.dart';
import '../services/notifications.dart';
import '../services/screen_share.dart';
import '../services/security.dart';
import '../services/voice_fx.dart';
import '../util/conference.dart';
import '../widgets/toast.dart';
import 'audio_route.dart';
import 'call_audio.dart';
import 'call_video.dart';
import 'call_camera.dart';
import 'call_checks.dart';
import 'call_identity.dart';
import 'call_privacy.dart';
import 'call_reactions.dart';
import 'call_settings.dart';
import 'group_call_sfu_logic.dart';
import 'calls.dart'
    show callCandidateAllowed, callHasTurn, callIceServers, callLocalMedia, callMoveLeft, callMovedTo, callRelayUnavailable, callState;
import 'events.dart' show appInForeground;

part 'group_calls_sfu.dart';

/// Above this many participants the UI suggests audio only (each pair carries its own video).
const videoSuggestedMax = 4;
const _iceBatch = Duration(milliseconds: 120);
const _heartbeatEvery = Duration(seconds: 10);
const _statsEvery = Duration(milliseconds: 700);
/// A pair that stays down this long is rebuilt from scratch (new peer connection). Before that,
/// the offerer restarts ICE on the same connection (an offer with `restart: true`).
const _disconnectGrace = Duration(seconds: 20);
/// "disconnected" often recovers by itself: the restart waits this long first.
const _restartDelay = Duration(seconds: 2);
/// At most one ICE restart of a pair this often.
const _restartEvery = Duration(seconds: 8);
const _maxPairRetries = 3;
const _speakingLevel = 0.04;

enum GroupCallPhase { incoming, joining, active }

@immutable
class GroupPeer {
  final String key;
  final String accountId;
  final int deviceId;
  final String name;
  final String? avatar;
  final MediaStream? stream;
  final bool cameraOn;
  /// Their video is their screen (a computer shares it), not their camera.
  final bool screenOn;
  final bool connected;
  /// The pair was connected and went down: being restored ("Reconnecting…" on the tile).
  final bool reconnecting;
  final bool speaking;
  /// Large call: their stream tag on the media server (null: they send nothing there).
  final String? tag;
  /// Large call: their app is too old to take part ("needs an update" on the tile).
  final bool outdated;

  const GroupPeer({
    required this.key,
    required this.accountId,
    required this.deviceId,
    required this.name,
    this.avatar,
    this.stream,
    this.cameraOn = true,
    this.screenOn = false,
    this.connected = false,
    this.reconnecting = false,
    this.speaking = false,
    this.tag,
    this.outdated = false,
  });

  bool get _hasVideo => stream?.getVideoTracks().isNotEmpty ?? false;
  bool get showsVideo => cameraOn && _hasVideo;
  /// Their screen is on the wire and received (also in a voice call).
  bool get showsScreen => screenOn && _hasVideo;

  GroupPeer copyWith({MediaStream? stream, bool clearStream = false, bool? cameraOn, bool? screenOn, bool? connected, bool? reconnecting, bool? speaking}) => GroupPeer(
        key: key,
        accountId: accountId,
        deviceId: deviceId,
        name: name,
        avatar: avatar,
        stream: clearStream ? null : (stream ?? this.stream),
        cameraOn: cameraOn ?? this.cameraOn,
        screenOn: screenOn ?? this.screenOn,
        connected: connected ?? this.connected,
        reconnecting: reconnecting ?? this.reconnecting,
        speaking: speaking ?? this.speaking,
        tag: tag,
        outdated: outdated,
      );

  /// Large call: what the participant list says now (the tag, an old app), what we receive.
  GroupPeer withTag(String? tag, {required bool outdated, MediaStream? stream, required bool connected}) => GroupPeer(
        key: key,
        accountId: accountId,
        deviceId: deviceId,
        name: name,
        avatar: avatar,
        stream: tag == null ? null : (stream ?? this.stream),
        cameraOn: cameraOn,
        screenOn: screenOn,
        connected: connected,
        reconnecting: connected ? false : reconnecting,
        speaking: speaking,
        tag: tag,
        outdated: outdated,
      );
}

@immutable
class GroupCallUi {
  final String conversationId;
  final String callId;
  final String title;
  final String? avatar;
  final bool video;
  final GroupCallPhase phase;
  final bool muted;
  final bool cameraOn;
  /// Our camera is being turned on (the system may be asking for permission).
  final bool cameraStarting;
  /// We share this phone's screen (it replaces our camera on the wire).
  final bool screenOn;
  final bool speaking;
  final MediaStream? localStream;
  final Map<String, GroupPeer> peers;
  final int? joinedAt;
  final int maxParticipants;
  /// Our live voice effect (services/voice_fx.dart), "none" at the start of every call.
  final String voiceEffect;
  /// AI noise reduction of our microphone (starts from the setting).
  final bool denoise;
  /// Devices ("account:device") that record the call right now (from every `group_call` event).
  final Set<String> recordingKeys;
  /// Names of the people who record, each once (for the banner of the call screen).
  final List<String> recorderNames;
  /// Raised hands: key ("me" for ours) -> since (the core's clock; orders the queue).
  final Map<String, int> hands;
  /// Our own hand is raised.
  final bool handUp;
  /// Whether the call is kept out of captures, and who cannot (call_privacy.dart).
  final GroupPrivacy privacy;
  /// People who ask us, the conference's organiser, to keep it out of captures (account, name).
  final List<(String, String)> captureRequests;
  /// Names of those who record and wait for us to agree: until then our microphone, camera and
  /// screen send nothing, and the core leaves the call after a while.
  final List<String> consentTo;
  /// We are a group admin: we may take someone out of the call.
  final bool canRemove;
  /// Speaker view (one big tile and a strip) instead of the grid.
  final bool speakerView;
  /// The tile pinned as the big one of the speaker view (local only).
  final String? pinned;
  /// Who speaks, as the speaker view shows it (state/call_reactions.dart `ActiveSpeaker`).
  final String? activeSpeaker;
  /// The video we send to someone is at a lower resolution / frame rate (call_video.dart).
  final bool videoReduced;
  /// A large call through the media server (group_calls_sfu.dart).
  final bool sfu;
  /// Large call: the recent speakers (participant keys), dominant first.
  final List<String> speakerOrder;

  const GroupCallUi({
    required this.conversationId,
    required this.callId,
    required this.title,
    this.avatar,
    required this.video,
    required this.phase,
    this.muted = false,
    required this.cameraOn,
    this.cameraStarting = false,
    this.screenOn = false,
    this.speaking = false,
    this.localStream,
    this.peers = const {},
    this.joinedAt,
    this.maxParticipants = 8,
    this.voiceEffect = 'none',
    this.denoise = false,
    this.recordingKeys = const {},
    this.recorderNames = const [],
    this.hands = const {},
    this.handUp = false,
    this.privacy = const GroupPrivacy(),
    this.captureRequests = const [],
    this.consentTo = const [],
    this.canRemove = false,
    this.speakerView = false,
    this.pinned,
    this.activeSpeaker,
    this.videoReduced = false,
    this.sfu = false,
    this.speakerOrder = const [],
  });

  bool get hasCamera => localStream?.getVideoTracks().isNotEmpty ?? false;

  GroupCallUi copyWith({
    String? callId,
    GroupCallPhase? phase,
    bool? muted,
    bool? cameraOn,
    bool? cameraStarting,
    bool? screenOn,
    bool? speaking,
    MediaStream? localStream,
    Map<String, GroupPeer>? peers,
    int? joinedAt,
    String? voiceEffect,
    bool? denoise,
    Set<String>? recordingKeys,
    List<String>? recorderNames,
    Map<String, int>? hands,
    bool? handUp,
    GroupPrivacy? privacy,
    List<(String, String)>? captureRequests,
    List<String>? consentTo,
    bool? canRemove,
    bool? speakerView,
    String? pinned,
    bool clearPinned = false,
    String? activeSpeaker,
    bool? videoReduced,
    bool? sfu,
    int? maxParticipants,
    List<String>? speakerOrder,
  }) =>
      GroupCallUi(
        conversationId: conversationId,
        callId: callId ?? this.callId,
        title: title,
        avatar: avatar,
        video: video,
        phase: phase ?? this.phase,
        muted: muted ?? this.muted,
        cameraOn: cameraOn ?? this.cameraOn,
        cameraStarting: cameraStarting ?? this.cameraStarting,
        screenOn: screenOn ?? this.screenOn,
        speaking: speaking ?? this.speaking,
        localStream: localStream ?? this.localStream,
        peers: peers ?? this.peers,
        joinedAt: joinedAt ?? this.joinedAt,
        maxParticipants: maxParticipants ?? this.maxParticipants,
        voiceEffect: voiceEffect ?? this.voiceEffect,
        denoise: denoise ?? this.denoise,
        recordingKeys: recordingKeys ?? this.recordingKeys,
        recorderNames: recorderNames ?? this.recorderNames,
        hands: hands ?? this.hands,
        handUp: handUp ?? this.handUp,
        privacy: privacy ?? this.privacy,
        captureRequests: captureRequests ?? this.captureRequests,
        consentTo: consentTo ?? this.consentTo,
        canRemove: canRemove ?? this.canRemove,
        speakerView: speakerView ?? this.speakerView,
        pinned: clearPinned ? null : (pinned ?? this.pinned),
        activeSpeaker: activeSpeaker ?? this.activeSpeaker,
        videoReduced: videoReduced ?? this.videoReduced,
        sfu: sfu ?? this.sfu,
        speakerOrder: speakerOrder ?? this.speakerOrder,
      );
}

/// The group call of this device (ringing or joined), null when there is none.
final groupCallState = ValueNotifier<GroupCallUi?>(null);

/// The group call screen was minimized: the app is usable and a bar on top shows the call
/// (features/calls/group_call_screen.dart). Back to false when the call ends.
final groupCallMinimized = ValueNotifier<bool>(false);

/// Calls in progress by conversation (for the "Join" banner).
final groupCallsOngoing = ValueNotifier<Map<String, GroupCallInfo>>(const {});

/// Reactions floating over the tiles of the group call (sender: a participant's key, or "me").
final groupCallReactions = CallReactions();

void _set(GroupCallUi Function(GroupCallUi c) update) {
  final c = groupCallState.value;
  if (c != null) groupCallState.value = update(c);
}

void _setPeer(String key, GroupPeer Function(GroupPeer p) update) {
  _set((c) {
    final p = c.peers[key];
    if (p == null) return c;
    return c.copyWith(peers: {...c.peers, key: update(p)});
  });
}

void _setOngoing(GroupCallInfo info) {
  final next = Map<String, GroupCallInfo>.of(groupCallsOngoing.value);
  if (info.ended) {
    next.remove(info.conversationId);
  } else {
    next[info.conversationId] = info;
  }
  groupCallsOngoing.value = next;
}

/// Same rule as the core: the smaller (account, device) offers.
bool isGroupOfferer(String aAccount, int aDevice, String bAccount, int bDevice) {
  final c = aAccount.compareTo(bAccount);
  if (c != 0) return c < 0;
  return aDevice < bDevice;
}

// --- non-reactive session state -------------------------------------------------------------

class _Pair {
  _Pair(this.key, this.accountId, this.deviceId, this.pc, this.offerer, this.relay);
  final String key;
  final String accountId;
  final int deviceId;
  final RTCPeerConnection pc;
  final bool offerer;
  final bool relay;
  bool remoteDescriptionSet = false;
  final remoteIce = <RTCIceCandidate>[];
  int remoteIceCount = 0;
  final localIce = <Map<String, dynamic>>[];
  Timer? iceTimer;
  Timer? disconnectTimer;
  Timer? restartTimer;
  /// Offerer: an ICE restart offer is waiting for its answer.
  bool restartPending = false;
  DateTime? lastRestart;
  bool closed = false;
  /// The other side shows a camera turned on during a voice call (its offer / answer said so).
  bool camera = false;
  final meter = QualityMeter();
  /// The voice's bitrate to this peer, lowered while the connection is weak.
  final audioRate = AudioBitrate();
  /// The step of the video we send to this peer (call_video.dart).
  final video = VideoAdapter();
  /// The connection in use goes through the TURN relay (from the stats).
  bool relayed = false;
}

class _Session {
  _Session(this.conversationId, this.callId);
  final String conversationId;
  String callId;
  String? meAccount;
  int? meDevice;
  MediaStream? stream;
  /// This phone's screen while we share it.
  MediaStream? screen;
  List<Map<String, dynamic>>? servers;
  final pairs = <String, _Pair>{};
  final retries = <String, int>{};
  Timer? heartbeat;
  Timer? stats;
  Timer? quality;
  /// This phone is on mobile data (asked at every quality check).
  bool cellular = false;
  /// The network was asked at least once (a later switch to mobile data is told).
  bool networkKnown = false;
  void Function()? stopSound;
  bool ended = false;
  /// The one-to-one call (its id) that continues here (a person was added to it): on iOS this
  /// call keeps that call's entry on the system call screen instead of making its own.
  String? movedFrom;
  /// Ends the screen security of a call without captures.
  Future<void> Function()? unprotect;
  /// The core was asked, as we entered, for a call without captures.
  bool asked = false;
  final reactions = BurstLimit();
  final speaker = ActiveSpeaker();
  final lowerHand = LowerHandHint();
  /// A large call: the connection to the media server and the frame keys.
  _Sfu? sfu;
}

_Session? _session;

/// The id CallKit (iOS) knows the call of [s] by.
String _kitId(_Session s) => s.movedFrom ?? groupCallKitId(s.conversationId);

/// Whether the system call screen's call [callKitId] is the group call we are in: its own
/// (`g:` and the conversation id), or a one-to-one call that continued here and is over.
bool groupCallOwnsKit(String callKitId) {
  if (callKitId.startsWith('g:')) return true;
  final s = _session;
  return s != null && s.movedFrom == callKitId && callState.value?.callId != callKitId;
}

String _keyOf(String account, int device) => '$account:$device';

/// Id of a group call for CallKit (iOS): one call per conversation on this device.
String groupCallKitId(String conversationId) => 'g:$conversationId';

/// Name of a group call on the system call screen: the group only with "Show who is calling"
/// (state/call_identity.dart). Group calls keep the app's name as their handle: the phone's
/// call history cannot call a group back.
String _callKitName(String conversationId) => callScreenName(appData.conversations[conversationId]?.title, show: showCallerOn());

({String name, String? avatar}) _peerName(String accountId, String conversationId) {
  final d = appData;
  if (accountId == d.appState?.account?.accountId) return (name: tr('common.you'), avatar: d.profile?.avatarPath);
  final contact = d.contacts[accountId];
  GroupMember? member;
  for (final m in d.groups[conversationId]?.members ?? const <GroupMember>[]) {
    if (m.accountId == accountId) member = m;
  }
  return (name: contact?.displayName ?? member?.displayName ?? '', avatar: contact?.avatarPath ?? member?.avatarPath);
}

Future<void> _signal(_Pair pair, String kind, [Object? data]) => _signalTo(pair.accountId, pair.deviceId, kind, data);

Future<void> _signalTo(String accountId, int deviceId, String kind, [Object? data]) async {
  final s = _session;
  if (s == null) return;
  try {
    await backend.groupCallSignal(
      conversationId: s.conversationId,
      callId: s.callId,
      accountId: accountId,
      deviceId: deviceId,
      kind: kind,
      data: data,
    );
  } catch (e) {
    debugPrint('group call signal $kind failed: $e');
  }
}

void _flushLocalIce(_Pair pair) {
  if (pair.localIce.isEmpty || pair.closed) return;
  final candidates = List<Map<String, dynamic>>.of(pair.localIce);
  pair.localIce.clear();
  unawaited(_signal(pair, 'ice', {'candidates': candidates}));
}

void _closePair(_Pair pair) {
  pair.closed = true;
  pair.iceTimer?.cancel();
  pair.disconnectTimer?.cancel();
  pair.restartTimer?.cancel();
  if (_session?.pairs[pair.key] == pair) _session?.pairs.remove(pair.key);
  unawaited(pair.pc.close().catchError((_) {}));
}

Future<_Pair?> _newPair(String accountId, int deviceId, bool relay) async {
  final s = _session;
  final stream = s?.stream;
  final servers = s?.servers;
  if (s == null || stream == null || servers == null || s.meAccount == null) return null;
  final key = _keyOf(accountId, deviceId);
  // Pairs with people who are not our contacts go through the relay only (no IP address leak);
  // with "Calls only through the Dialog server" every pair does (_enter refuses the call when
  // there is no TURN server).
  var policy = 'all';
  if (relay || relayOnlyCalls()) {
    if (callHasTurn(servers)) {
      policy = 'relay';
    } else {
      debugPrint('group call: relay-only requested but no TURN server is configured');
    }
  }
  final pc = await createPeerConnection({'iceServers': servers, 'sdpSemantics': 'unified-plan', 'iceTransportPolicy': policy, ..._networkChange});
  final offerer = isGroupOfferer(s.meAccount!, s.meDevice!, accountId, deviceId);
  for (final track in stream.getTracks()) {
    await pc.addTrack(track, stream);
  }
  // Without our camera the pair still has a video section, also in a voice call: it receives
  // the others' video and the screen a computer shares, and carries our camera when we turn it
  // on later (no new offer). It is named after our stream, so that what we send on it reaches
  // the other side in the stream of our voice.
  if (offerer && stream.getVideoTracks().isEmpty) {
    await pc.addTransceiver(
      kind: RTCRtpMediaType.RTCRtpMediaTypeVideo,
      init: RTCRtpTransceiverInit(direction: TransceiverDirection.SendRecv, streams: [stream]),
    );
  }
  final pair = _Pair(key, accountId, deviceId, pc, offerer, relay);
  if (_session != s) {
    await pc.close();
    return null;
  }
  pc.onIceCandidate = (c) {
    if (_session != s || pair.closed || !callCandidateAllowed(c.candidate, policy == 'relay')) return;
    pair.localIce.add(c.toMap() as Map<String, dynamic>);
    pair.iceTimer?.cancel();
    pair.iceTimer = Timer(_iceBatch, () => _flushLocalIce(pair));
  };
  pc.onTrack = (e) {
    if (_session != s || pair.closed || e.streams.isEmpty) return;
    final remote = e.streams.first;
    _setPeer(key, (p) => p.copyWith(stream: remote));
  };
  pc.onConnectionState = (state) {
    if (_session != s || pair.closed) return;
    switch (state) {
      case RTCPeerConnectionState.RTCPeerConnectionStateConnected:
        pair.disconnectTimer?.cancel();
        pair.disconnectTimer = null;
        pair.restartTimer?.cancel();
        pair.restartTimer = null;
        _setPeer(key, (p) => p.copyWith(connected: true, reconnecting: false));
        unawaited(audioOutput.reapply());
        unawaited(prioritizeAudio(pc, _capsOf(s, pair), pair.video.step, groupCallState.value?.screenOn ?? false));
        // A one-to-one call with this person that is being moved here is over now.
        _movedHere(s, accountId);
      case RTCPeerConnectionState.RTCPeerConnectionStateDisconnected:
        _setPeer(key, (p) => p.copyWith(connected: false, reconnecting: p.connected || p.reconnecting));
        pair.disconnectTimer ??= Timer(_disconnectGrace, () => _rebuildPair(pair));
        if (pair.offerer) {
          pair.restartTimer?.cancel();
          pair.restartTimer = Timer(_restartDelay, () => unawaited(_restartPair(pair)));
        }
      case RTCPeerConnectionState.RTCPeerConnectionStateFailed:
        _setPeer(key, (p) => p.copyWith(connected: false, reconnecting: p.connected || p.reconnecting));
        // One ICE restart first (the offerer makes it, the other side waits for it); the pair
        // is rebuilt if it is still down after the grace period.
        pair.disconnectTimer ??= Timer(_disconnectGrace, () => _rebuildPair(pair));
        if (pair.offerer) {
          pair.restartTimer?.cancel();
          unawaited(_restartPair(pair));
        }
      default:
        break;
    }
  };
  s.pairs[key] = pair;
  final who = _peerName(accountId, s.conversationId);
  _set((c) => c.copyWith(peers: {
        ...c.peers,
        key: GroupPeer(
          key: key,
          accountId: accountId,
          deviceId: deviceId,
          name: who.name,
          avatar: who.avatar,
          cameraOn: c.peers[key]?.cameraOn ?? c.video,
          screenOn: c.peers[key]?.screenOn ?? false,
        ),
      }));
  return pair;
}

/// The one-to-one call that continues here is connected here: it ends, and this call keeps its
/// entry on the system call screen under the group's name.
void _movedHere(_Session s, String accountId) {
  final from = s.movedFrom;
  if (from == null || callState.value?.callId != from) return;
  callMovedTo(s.conversationId, accountId);
  unawaited(CallKit.update(from, name: _callKitName(s.conversationId), video: groupCallState.value?.video ?? false));
}

/// The pair's video section, if it has one.
Future<RTCRtpTransceiver?> _videoSection(_Pair pair) async {
  try {
    for (final t in await pair.pc.getTransceivers()) {
      if (t.receiver.track?.kind == 'video') return t;
    }
  } catch (e) {
    debugPrint('group call: transceivers: $e');
  }
  return null;
}

/// Answering side, after the offer is set: a video section we send nothing on yet is opened for
/// sending (in our stream), so that our camera can go out on it later without a new offer.
Future<void> _openVideoSection(_Session s, _Pair pair) async {
  final stream = s.stream;
  if (stream == null || stream.getVideoTracks().isNotEmpty) return;
  final tx = await _videoSection(pair);
  if (tx == null || tx.sender.track != null) return;
  try {
    await tx.setDirection(TransceiverDirection.SendRecv);
    await tx.sender.setStreams([stream]);
  } catch (e) {
    debugPrint('group call: video section: $e');
  }
}

/// What our video is, for a pair that just came up (the default is: camera on in a video call).
void _announceMedia(_Pair pair) {
  final call = groupCallState.value;
  if (call == null) return;
  if (call.video && !call.cameraOn) unawaited(_signal(pair, 'media', {'camera': false}));
  // A camera turned on in a voice call, for someone who joined afterwards.
  if (!call.video && call.cameraOn) unawaited(_signal(pair, 'media', {'camera': true}));
  // Our screen, for someone who joined while we share it.
  final screen = _session?.screen?.getVideoTracks().firstOrNull;
  if (screen != null) unawaited(_sendScreen(pair, screen));
}

/// Large call: what our video is, for someone who just came in (our screen is already on the
/// media server's stream).
void _announceMediaTo(String accountId, int deviceId) {
  final call = groupCallState.value;
  if (call == null) return;
  if (call.video && !call.cameraOn) unawaited(_signalTo(accountId, deviceId, 'media', {'camera': false}));
  if (!call.video && call.cameraOn) unawaited(_signalTo(accountId, deviceId, 'media', {'camera': true}));
  if (_session?.screen != null) unawaited(_signalTo(accountId, deviceId, 'media', {'screen': true}));
}

Future<void> _sendScreen(_Pair pair, MediaStreamTrack track) async {
  final tx = await _videoSection(pair);
  if (tx == null || pair.closed) return;
  try {
    await tx.sender.replaceTrack(track);
    unawaited(_signal(pair, 'media', {'screen': true}));
  } catch (e) {
    debugPrint('group call: screen on a pair: $e');
  }
}

/// ICE restart of a pair that went down, on the same peer connection (offerer side): an offer
/// marked `restart`, answered in place by the other side. Retried while the pair stays down.
Future<void> _restartPair(_Pair pair) async {
  pair.restartTimer = null;
  final s = _session;
  if (s == null || pair.closed || s.pairs[pair.key] != pair || !pair.offerer) return;
  if (!pair.remoteDescriptionSet && !pair.restartPending) return;
  if (pair.pc.connectionState == RTCPeerConnectionState.RTCPeerConnectionStateConnected) return;
  final now = DateTime.now();
  final last = pair.lastRestart;
  if (last != null && now.difference(last) < _restartEvery) {
    pair.restartTimer = Timer(_restartEvery - now.difference(last), () => unawaited(_restartPair(pair)));
    return;
  }
  pair.lastRestart = now;
  try {
    await pair.pc.restartIce();
    await preferVideoCodecs(pair.pc);
    final offer = tuned(await pair.pc.createOffer({'iceRestart': true}));
    if (_session != s || pair.closed) return;
    await pair.pc.setLocalDescription(offer);
    if (_session != s || pair.closed) return;
    pair.restartPending = true;
    pair.remoteDescriptionSet = false;
    pair.remoteIce.clear();
    pair.remoteIceCount = 0;
    await _signal(pair, 'offer', {'sdp': offer.sdp, 'video': groupCallState.value?.video ?? false, 'restart': true});
  } catch (e) {
    debugPrint('group call: ICE restart failed: $e');
  }
  if (_session == s && !pair.closed && pair.disconnectTimer != null) {
    pair.restartTimer?.cancel();
    pair.restartTimer = Timer(_restartEvery, () => unawaited(_restartPair(pair)));
  }
}

/// A failed pair starts over: the offerer offers again (a few times at most); the other side
/// asks it to.
void _rebuildPair(_Pair pair) {
  final s = _session;
  if (s == null || s.pairs[pair.key] != pair) return;
  _closePair(pair);
  _setPeer(pair.key, (p) => p.copyWith(connected: false, clearStream: true));
  if (!pair.offerer) {
    unawaited(_signal(pair, 'hangup', {'reason': 'restart'}));
    return;
  }
  _reoffer(s, pair);
}

void _reoffer(_Session s, _Pair pair) {
  final retries = s.retries[pair.key] ?? 0;
  if (retries >= _maxPairRetries) return;
  s.retries[pair.key] = retries + 1;
  Timer(const Duration(milliseconds: 1500), () async {
    if (_session != s || s.pairs.containsKey(pair.key)) return;
    final next = await _newPair(pair.accountId, pair.deviceId, pair.relay);
    if (next != null) await _makeOffer(next);
  });
}

Future<void> _makeOffer(_Pair pair) async {
  final s = _session;
  await preferVideoCodecs(pair.pc);
  final offer = tuned(await pair.pc.createOffer());
  await pair.pc.setLocalDescription(offer);
  if (_session != s || pair.closed) return;
  await _signal(pair, 'offer', {'sdp': offer.sdp, 'video': groupCallState.value?.video ?? false, 'caps': callCaps});
  _announceMedia(pair);
}

/// Answers an ICE restart offer on the existing peer connection; false if it could not be
/// applied (the caller then replaces the pair).
Future<bool> _answerRestart(_Session s, _Pair pair, String sdp) async {
  final now = DateTime.now();
  final last = pair.lastRestart;
  // The offerer restarts at most every [_restartEvery]: anything faster is not ours.
  if (last != null && now.difference(last) < const Duration(seconds: 4)) return true;
  pair.lastRestart = now;
  pair.remoteDescriptionSet = false;
  pair.remoteIce.clear();
  pair.remoteIceCount = 0;
  try {
    await pair.pc.setRemoteDescription(RTCSessionDescription(sdp, 'offer'));
    await preferVideoCodecs(pair.pc);
    final answer = tuned(await pair.pc.createAnswer());
    if (_session != s || pair.closed) return true;
    await pair.pc.setLocalDescription(answer);
    if (_session != s || pair.closed) return true;
    pair.remoteDescriptionSet = true;
    await _signal(pair, 'answer', {'sdp': answer.sdp});
  } catch (e) {
    debugPrint('group call: restart offer rejected: $e');
    return false;
  }
  await _applyRemoteIce(pair);
  _flushLocalIce(pair);
  return true;
}

Future<void> _applyRemoteIce(_Pair pair) async {
  if (!pair.remoteDescriptionSet) return;
  final pending = List<RTCIceCandidate>.of(pair.remoteIce);
  pair.remoteIce.clear();
  for (final c in pending) {
    try {
      await pair.pc.addCandidate(c);
    } catch (e) {
      debugPrint('bad ICE candidate: $e');
    }
  }
}

/// Brings the peer connections in line with the participant list from the core.
Future<void> _syncParticipants(GroupCallInfo info) async {
  final s = _session;
  if (s == null || s.stream == null || info.callId != s.callId) return;
  final sfu = s.sfu;
  if (sfu != null) return _syncSfuParticipants(s, sfu, info);
  for (final p in info.participants) {
    if (p.me) {
      s.meAccount = p.accountId;
      s.meDevice = p.deviceId;
    }
  }
  if (s.meAccount == null) return;
  final present = <String>{};
  for (final p in info.participants) {
    if (p.me) continue;
    present.add(p.key);
  }
  for (final pair in s.pairs.values.toList()) {
    if (!present.contains(pair.key)) _closePair(pair);
  }
  // Tiles for everyone in the call, also before their connection is up.
  _set((c) {
    final peers = <String, GroupPeer>{
      for (final e in c.peers.entries)
        if (present.contains(e.key)) e.key: e.value,
    };
    for (final p in info.participants) {
      if (p.me || peers.containsKey(p.key)) continue;
      final who = _peerName(p.accountId, info.conversationId);
      peers[p.key] = GroupPeer(key: p.key, accountId: p.accountId, deviceId: p.deviceId, name: who.name, avatar: who.avatar, cameraOn: info.video);
    }
    return c.copyWith(peers: peers);
  });
  for (final p in info.participants) {
    if (p.me || s.pairs.containsKey(p.key)) continue;
    // Only the offerer opens the pair; the other side waits for its offer.
    if (isGroupOfferer(s.meAccount!, s.meDevice!, p.accountId, p.deviceId)) {
      final pair = await _newPair(p.accountId, p.deviceId, p.relay);
      if (pair != null) await _makeOffer(pair);
    }
  }
}

void _stopSound() {
  _session?.stopSound?.call();
  _session?.stopSound = null;
}

/// [local]: left / declined by the user here (for CallKit).
void _cleanup({bool local = false}) {
  final s = _session;
  if (s == null) return;
  s.ended = true;
  // A one-to-one call that was being moved here and is still up (the move failed) keeps its
  // entry on the system call screen and its voice effects.
  final keep = s.movedFrom != null && callState.value?.callId == s.movedFrom;
  if (!keep) unawaited(CallKit.end(_kitId(s), local: local));
  _stopSound();
  s.heartbeat?.cancel();
  s.stats?.cancel();
  s.quality?.cancel();
  if (!keep) unawaited(VoiceFxNative.configure('none', false));
  final pairs = s.pairs.values.toList();
  for (final p in pairs) {
    _closePair(p);
  }
  final sfu = s.sfu;
  if (sfu != null) _sfuClose(sfu);
  final stream = s.stream;
  final screen = s.screen;
  s.screen = null;
  if (screen != null) unawaited(ScreenShare.stop(screen));
  _session = null;
  _recordingAccounts = const [];
  groupCallReactions.clear();
  groupCallState.value = null;
  groupCallMinimized.value = false;
  // Released after the call screen has dropped its renderers (next frames).
  Future<void>.delayed(const Duration(milliseconds: 400), () async {
    for (final t in stream?.getTracks() ?? const <MediaStreamTrack>[]) {
      await t.stop().catchError((_) {});
    }
    await stream?.dispose().catchError((_) {});
  });
  // The same moment later: the call screen's last frame is gone too.
  final unprotect = s.unprotect;
  s.unprotect = null;
  if (unprotect != null) Timer(const Duration(milliseconds: 400), () => unawaited(unprotect()));
}

// --- calls without captures -----------------------------------------------------------------

/// Where the call stands now; once it is kept out of captures this phone's screen security is on
/// until the call ends, whatever the user's own setting says.
void _setPrivacy(GroupPrivacy privacy) {
  final s = _session;
  if (s == null || groupCallState.value == null) return;
  _set((c) => c.copyWith(privacy: privacy));
  if (privacy.protected) {
    s.unprotect ??= holdScreenSecurity();
    return;
  }
  // "Always ask" in a conference: held while we entered, but it is the organiser's to say.
  final unprotect = s.unprotect;
  s.unprotect = null;
  if (unprotect != null) unawaited(unprotect());
}

void _syncPrivacy(GroupCallInfo info) {
  final call = groupCallState.value;
  if (call != null) _setPrivacy(call.privacy.withInfo(info, (id) => _peerName(id, info.conversationId).name));
}

/// Entering a call: the setting, or what the one-to-one call that continues here was.
void _bringPrivacy(_Session s) {
  final call = groupCallState.value;
  if (call == null) return;
  final from = s.movedFrom != null ? callState.value?.privacy : null;
  _setPrivacy(call.privacy.asked(byMe: alwaysAskNoCapture() || (from?.askedByMe ?? false), carry: from?.protected ?? false));
}

Map<String, bool>? _privacyRequest() {
  final p = groupCallState.value?.privacy;
  _session?.asked = p?.askedByMe ?? false;
  return p?.request();
}

/// Asks that the call is kept out of captures by everyone in it (a conference: asks its
/// organiser, unless that is us).
void protectGroupCall() {
  final call = groupCallState.value;
  if (_session == null || call == null || call.phase == GroupCallPhase.incoming || call.privacy.askedByMe) return;
  if (call.phase == GroupCallPhase.active && !call.privacy.decides) {
    if (!call.privacy.asking) unawaited(_askOrganiser(_session!));
    return;
  }
  _setPrivacy(call.privacy.asked(byMe: true));
  // While we are still entering, [_enter] tells the core.
  if (call.phase == GroupCallPhase.active) unawaited(_callAction('protect', {'on': true}));
}

Future<void> _askOrganiser(_Session s) async {
  _setPrivacy(groupCallState.value!.privacy.withAsking(true));
  try {
    await backend.groupCallSignal(conversationId: s.conversationId, callId: s.callId, accountId: s.meAccount ?? '', deviceId: 0, kind: 'protect', data: {'on': true});
  } catch (e) {
    debugPrint('group call: ask the organiser: $e');
    final call = groupCallState.value;
    if (_session != s || call == null) return;
    _setPrivacy(call.privacy.withAsking(false));
    // They said no a moment ago.
    showToast(tr(parseError(e).code == 'rate_limited' ? 'call.noCapture.declined' : 'errors.title'));
  }
}

/// The organiser's answer to a participant who asks for a conference without captures.
void answerCaptureRequest(String accountId, bool allow) {
  if (allow) {
    protectGroupCall();
  } else {
    unawaited(_callAction('protect', {'decline': true}, accountId: accountId));
  }
}

/// We agree to be recorded: the core tells whoever records, and our microphone is back.
void agreeToRecording() => unawaited(_callAction('consent', {'agree': true}));

/// Our microphone, camera and screen send what the buttons say, and nothing while someone
/// records and we have not agreed.
void _syncTracks(_Session s) {
  final call = groupCallState.value;
  if (call == null || _session != s) return;
  final held = call.consentTo.isNotEmpty;
  for (final t in s.stream?.getAudioTracks() ?? const <MediaStreamTrack>[]) {
    t.enabled = !held && !call.muted;
  }
  for (final t in s.stream?.getVideoTracks() ?? const <MediaStreamTrack>[]) {
    t.enabled = !held && call.cameraOn;
  }
  for (final t in s.screen?.getTracks() ?? const <MediaStreamTrack>[]) {
    t.enabled = !held;
  }
}

/// Recordings and requests that wait for us, from a participant list.
void _syncConsent(GroupCallInfo info) {
  final s = _session;
  final call = groupCallState.value;
  if (s == null || call == null) return;
  String nameOf(String id) {
    final name = _peerName(id, info.conversationId).name;
    return name.isEmpty ? tr('common.someone') : name;
  }

  final consentTo = [for (final a in info.consentTo) nameOf(a)];
  _set((c) => c.copyWith(consentTo: consentTo, captureRequests: [for (final a in info.captureRequests) (a, nameOf(a))]));
  _syncTracks(s);
  if (consentTo.isEmpty || call.consentTo.isNotEmpty) return;
  // Answered on the call screen.
  groupCallMinimized.value = false;
  if (!appInForeground) {
    unawaited(Notifications.instance.showSimple(showCallerOn() && call.title.trim().isNotEmpty ? call.title : kBrandName, tr('recording.wants', args: {'name': consentTo.first})));
  }
}

/// This phone saw a capture ("screenshot" | "recording"): told to everyone in a group call that
/// should have none. False when we are not in one.
bool reportGroupCallCapture(String kind) {
  final call = groupCallState.value;
  if (call == null || call.phase != GroupCallPhase.active || !call.privacy.protected) return false;
  unawaited(_callAction('protect', {'captured': kind}));
  return true;
}

/// Accounts recording the call of this device, as of the last participant list (to tell a
/// recording that starts while we are in the call from one already running when we joined).
List<String> _recordingAccounts = const [];

List<String> _recorderNames(GroupCallInfo info) =>
    [for (final a in recordingAccounts(info.participants)) _peerName(a, info.conversationId).name];

/// Keeps who records from a participant list: the call screen shows it for as long as it lasts,
/// also to someone who joins late (the list comes with the join) or opens the screen later.
/// [announce]: a recording that starts now is also said once in a toast.
void _syncRecording(GroupCallInfo info, {bool announce = false}) {
  final call = groupCallState.value;
  if (call == null || call.conversationId != info.conversationId) return;
  final accounts = recordingAccounts(info.participants);
  // Who waits for us to agree is asked about on the call screen.
  final started = [for (final a in newRecorders(_recordingAccounts, accounts)) if (!info.consentTo.contains(a)) a];
  _recordingAccounts = accounts;
  _set((c) => c.copyWith(recordingKeys: recordingKeys(info.participants), recorderNames: _recorderNames(info)));
  if (announce && started.isNotEmpty) {
    final names = [for (final a in started) _peerName(a, info.conversationId).name];
    final text = recordingLabel(names, currentLanguage);
    if (text != null) showToast(text, error: true, title: tr('mobile.conf.recordingStarted'));
  }
}

GroupCallUi _uiFor(GroupCallInfo info, GroupCallPhase phase) {
  final conv = appData.conversations[info.conversationId];
  return GroupCallUi(
    recordingKeys: recordingKeys(info.participants),
    recorderNames: _recorderNames(info),
    conversationId: info.conversationId,
    callId: info.callId,
    title: conv?.title ?? '',
    avatar: conv?.avatarPath,
    video: info.video,
    phase: phase,
    cameraOn: info.video,
    maxParticipants: info.maxParticipants,
    speakerView: prefs.groupCallSpeakerView,
    canRemove: info.canRemove,
    sfu: info.sfu,
  );
}

/// Raised hands and admin rights from a participant list. [announce]: a hand that goes up now
/// is also said once in a toast.
void _syncHands(GroupCallInfo info, {bool announce = false}) {
  final call = groupCallState.value;
  if (call == null || call.conversationId != info.conversationId) return;
  final hands = <String, int>{};
  var mine = false;
  for (final p in info.participants) {
    final h = p.hand;
    if (h == null) continue;
    if (p.me) mine = true;
    hands[p.me ? 'me' : p.key] = h;
  }
  if (announce) {
    for (final k in hands.keys) {
      if (k == 'me' || call.hands.containsKey(k)) continue;
      final p = call.peers[k];
      final name = p?.name ?? _peerName(k.split(':').first, info.conversationId).name;
      showToast(tr('groupCall.handRaised', args: {'name': name}));
    }
  }
  _set((c) => c.copyWith(hands: hands, handUp: mine, canRemove: info.canRemove));
}

/// The audio level (0..1, a decaying peak) of one getStats() report.
double? audioLevelOf(Map<dynamic, dynamic> values) {
  final v = values['audioLevel'];
  if (v is num) return v.toDouble();
  if (v is String) return double.tryParse(v);
  return null;
}

/// Audio levels from the stats: who is speaking right now.
const _qualityEvery = Duration(seconds: 2);

/// The bitrate limits towards one peer (each peer gets its own copy of what we send): the voice
/// under congestion, "use less data for calls" (with this phone's network) and the relay.
SenderCaps _capsOf(_Session s, _Pair pair) => SenderCaps(
      audio: pair.audioRate.bitrate,
      total: peerBitrateCap(lowDataCalls(), cellular: s.cellular, relayed: pair.relay || relayOnlyCalls() || pair.relayed),
    );

/// Every [_qualityEvery]: each connected peer's quality adjusts the bitrates sent to it, and a
/// changed setting or a switch between Wi-Fi and mobile data counts too.
Future<void> _checkQuality(_Session s) async {
  if (_session != s) return;
  final cellular = await NetworkType.isCellular();
  // A switch from Wi-Fi to mobile data during the call is told (the call goes on).
  if (s.networkKnown && !s.cellular && cellular && _session == s) showToast(tr('call.switchedToMobile'));
  s.cellular = cellular;
  s.networkKnown = true;
  final sfu = s.sfu;
  if (sfu != null) {
    // The media server picks the layer each receiver gets; we only keep within the data setting.
    if (_session == s && !sfu.closed) await _sfuApplyLayers(s, sfu);
    return;
  }
  var reduced = false;
  for (final pair in s.pairs.values.toList()) {
    if (_session != s || pair.closed || pair.pc.connectionState != RTCPeerConnectionState.RTCPeerConnectionStateConnected) continue;
    try {
      final q = await pair.meter.sample(pair.pc);
      pair.relayed = q.relayed;
      pair.audioRate.update(q.level);
      final caps = _capsOf(s, pair);
      // Each peer gets its own step: one weak connection does not lower what the others see.
      final ui = groupCallState.value;
      final sending = ui != null && (ui.cameraOn || ui.screenOn);
      if (sending) {
        pair.video.update(q.level, q.outBitrate, videoBudget(caps), cpuLimited: q.cpuLimited);
      } else {
        pair.video.idle();
      }
      if (sending && pair.video.reduced) reduced = true;
      await prioritizeAudio(pair.pc, caps, pair.video.step, ui?.screenOn ?? false);
    } catch (_) {}
  }
  final call = groupCallState.value;
  if (_session == s && call != null && call.videoReduced != reduced) groupCallState.value = call.copyWith(videoReduced: reduced);
}

Future<void> _pollSpeaking(_Session s) async {
  if (_session != s) return;
  var speaking = <String, bool>{};
  var me = false;
  final sfu = s.sfu;
  if (sfu != null) speaking = await _sfuSpeaking(sfu, () => me = true);
  for (final pair in s.pairs.values.toList()) {
    try {
      final reports = await pair.pc.getStats();
      for (final r in reports) {
        final level = audioLevelOf(r.values);
        if (level == null || r.values['kind'] != 'audio') continue;
        if (r.type == 'inbound-rtp') speaking[pair.key] = level > _speakingLevel;
        if (r.type == 'media-source' && level > _speakingLevel) me = true;
      }
    } catch (_) {}
  }
  if (_session != s) return;
  final now = DateTime.now().millisecondsSinceEpoch;
  _set((c) {
    final peers = {for (final e in c.peers.entries) e.key: e.value.copyWith(speaking: speaking[e.key] ?? false)};
    var active = s.speaker.update([for (final e in speaking.entries) if (e.value) e.key], peers.keys.toList(), now);
    // Large call: the media server's dominant speaker.
    if (c.sfu && c.speakerOrder.isNotEmpty && peers.containsKey(c.speakerOrder.first)) active = c.speakerOrder.first;
    return c.copyWith(peers: peers, speaking: me && !c.muted, activeSpeaker: active);
  });
  final call = groupCallState.value;
  if (call != null && s.lowerHand.update(handUp: call.handUp, speaking: call.speaking, now: now)) {
    showToast(tr('groupCall.lowerHandAsk'), action: tr('groupCall.lowerHand'), onAction: () => unawaited(setGroupHand(false)), duration: const Duration(seconds: 8));
  }
}

Future<void> _enter(_Session s, bool video, Future<GroupCallInfo> Function() join, {bool muted = false}) async {
  final servers = await callIceServers();
  if (_session != s) return;
  if (callRelayUnavailable(servers)) {
    _cleanup();
    return;
  }
  s.servers = servers;
  final stream = await callLocalMedia(video);
  if (_session != s) {
    for (final t in stream?.getTracks() ?? const <MediaStreamTrack>[]) {
      await t.stop();
    }
    await stream?.dispose();
    return;
  }
  if (stream == null) {
    _cleanup();
    return;
  }
  s.stream = stream;
  _set((c) => c.copyWith(localStream: stream, cameraOn: stream.getVideoTracks().isNotEmpty));
  // Muted on the pre-join screen (features/calls/pre_join.dart): we come in muted.
  if (muted) setGroupMuted(true);
  // A fresh effect processor for this call, with the noise reduction setting applied. A
  // one-to-one call that continues here keeps the processor and what it was set to.
  final from = s.movedFrom != null ? callState.value : null;
  if (from != null) {
    _set((c) => c.copyWith(voiceEffect: from.voiceEffect, denoise: from.denoise));
  } else {
    await VoiceFxNative.newCall();
    final denoise = prefs.callDenoise && await VoiceFxNative.configure('none', true);
    if (!prefs.callDenoise) await VoiceFxNative.configure('none', false);
    _set((c) => c.copyWith(voiceEffect: 'none', denoise: denoise));
  }
  // Group calls start on the loudspeaker (a headset takes it if connected); a one-to-one call
  // that continues here keeps its route (begin is a no-op then).
  unawaited(audioOutput.begin(speaker: true));
  GroupCallInfo info;
  try {
    info = await join();
  } catch (e) {
    debugPrint('group call join failed: $e');
    showToast(groupCallErrorText(e), error: true);
    _cleanup();
    return;
  }
  if (_session != s) {
    unawaited(backend.groupCallLeave(s.conversationId).catchError((_) {}));
    return;
  }
  s.callId = info.callId;
  // The core decides (the server may have no media server): a large call or a mesh one.
  if (info.sfu) {
    s.sfu ??= _Sfu();
  } else {
    s.sfu = null;
  }
  _set((c) => c.copyWith(
      callId: info.callId,
      phase: GroupCallPhase.active,
      joinedAt: DateTime.now().millisecondsSinceEpoch,
      sfu: info.sfu,
      maxParticipants: info.maxParticipants));
  unawaited(CallKit.connected(_kitId(s)));
  _setOngoing(info);
  // Asked while the core was letting us in.
  if ((groupCallState.value?.privacy.askedByMe ?? false) && !s.asked) unawaited(_callAction('protect', {'on': true}));
  _syncPrivacy(info);
  // Before anyone hears us.
  _syncConsent(info);
  // Already being recorded when we come in: shown at once, without the "started" toast.
  _syncRecording(info);
  _syncHands(info);
  // Many people in the call already: one more open microphone is mostly noise.
  final others = info.participants.where((p) => !p.me).length;
  if (others >= info.autoMuteFrom && !(groupCallState.value?.muted ?? true)) {
    setGroupMuted(true);
    showToast(tr('groupCall.autoMuted'));
  }
  s.heartbeat = Timer.periodic(_heartbeatEvery, (_) => unawaited(backend.groupCallHeartbeat(s.conversationId).catchError((_) {})));
  s.stats = Timer.periodic(_statsEvery, (_) => unawaited(_pollSpeaking(s)));
  unawaited(NetworkType.isCellular().then((c) {
    s.cellular = c;
    s.networkKnown = true;
  }));
  s.quality = Timer.periodic(_qualityEvery, (_) => unawaited(_checkQuality(s)));
  await _syncParticipants(info);
  if (s.sfu != null) await _startSfu(s);
}

/// [movingFrom]: the one-to-one call in progress that is being moved into this group call.
bool _canCall([String? movingFrom]) {
  final call = callState.value;
  return (call == null || (movingFrom != null && call.callId == movingFrom)) && groupCallState.value == null;
}

/// Why starting or joining a group call failed: a conference that is not open yet or was
/// cancelled says so; anything else is the generic "could not join".
String groupCallErrorText(Object err) {
  final code = parseError(err).code;
  if ((code == 'conference_not_open' || code == 'conference_cancelled' || code == 'call_link_ended') && hasTranslation('errors.$code')) {
    return tr('errors.$code');
  }
  return tr('groupCall.joinFailed');
}

// --- public actions -------------------------------------------------------------------------

/// Starts a call in a group conversation (or joins the one in progress). [large]: ask for a
/// large call through the media server (true) or not (false); by default groups with more than
/// [largeCallAutoAbove] members do, when this phone can encrypt frames.
Future<void> startGroupCall(String conversationId, {bool video = false, String? movingFrom, bool muted = false, bool? large}) async {
  final conv = appData.conversations[conversationId];
  if (conv == null || !conv.isGroup || !_canCall(movingFrom) || blockedByCallSettings()) return;
  final ongoing = groupCallsOngoing.value[conversationId];
  if (ongoing != null && !ongoing.ended) return joinGroupCall(conversationId, video: video, movingFrom: movingFrom, muted: muted);
  final crypto = await frameCryptoSupported();
  if (large == true && !crypto) {
    showToast(tr('groupCall.large.unsupported'), error: true);
    return;
  }
  final members = appData.groups[conversationId]?.members.length ?? 0;
  final sfu = wantsLargeCall(members: members, cryptoSupported: crypto, asked: large);
  if (!_canCall(movingFrom)) return;
  // A call that continues here has its camera open already.
  if (movingFrom == null) useVideoRules(callRules());
  final s = _Session(conversationId, '')..movedFrom = movingFrom;
  // Keys may come before the core's answer: kept until the call is set up.
  if (sfu) s.sfu = _Sfu();
  _session = s;
  groupCallState.value = GroupCallUi(
    conversationId: conversationId,
    callId: '',
    title: conv.title,
    avatar: conv.avatarPath,
    video: video,
    phase: GroupCallPhase.joining,
    cameraOn: video,
  );
  _bringPrivacy(s);
  // A call that continues here keeps its own entry on the system call screen.
  if (movingFrom == null) {
    unawaited(CallKit.startCall(groupCallKitId(conversationId), name: _callKitName(conversationId), video: video));
  }
  await _enter(s, video, () => backend.groupCallStart(conversationId, video: video, sfu: sfu, privacy: _privacyRequest()), muted: muted);
}

/// Joins the call in progress (from the banner or the ring screen).
Future<void> joinGroupCall(String conversationId, {bool? video, String? movingFrom, bool muted = false}) async {
  final current = groupCallState.value;
  final ringing = current?.phase == GroupCallPhase.incoming && current?.conversationId == conversationId;
  if (!ringing && !_canCall(movingFrom)) return;
  if (blockedByCallSettings()) {
    if (ringing) _cleanup();
    return;
  }
  final info = groupCallsOngoing.value[conversationId];
  if (info == null || info.ended) {
    if (ringing) _cleanup();
    return;
  }
  // A large call needs every frame encrypted here: without it, we stay out (and say why).
  final crypto = await frameCryptoSupported();
  if (info.sfu && !crypto) {
    showToast(tr('groupCall.large.unsupported'), error: true);
    if (ringing) await declineGroupCall();
    return;
  }
  final now = groupCallState.value;
  if (ringing ? (now?.phase != GroupCallPhase.incoming || now?.conversationId != conversationId) : !_canCall(movingFrom)) return;
  final v = video ?? info.video;
  if (ringing) {
    _stopSound();
    unawaited(CallKit.answered(groupCallKitId(conversationId)));
  } else {
    if (movingFrom == null) useVideoRules(callRules());
    _session = _Session(conversationId, info.callId)..movedFrom = movingFrom;
    if (movingFrom == null) {
      unawaited(CallKit.startCall(groupCallKitId(conversationId), name: _callKitName(conversationId), video: v));
    }
  }
  final s = _session!;
  if (info.sfu) s.sfu ??= _Sfu();
  groupCallState.value = _uiFor(info, GroupCallPhase.joining);
  _syncPrivacy(info);
  _bringPrivacy(s);
  await _enter(s, v, () => backend.groupCallJoin(conversationId, info.callId, video: v, sfuCapable: crypto, privacy: _privacyRequest()), muted: muted);
}

Future<void> declineGroupCall() async {
  final call = groupCallState.value;
  if (call == null || call.phase != GroupCallPhase.incoming) return;
  _cleanup(local: true);
  try {
    await backend.groupCallDecline(call.conversationId);
  } catch (_) {}
}

Future<void> leaveGroupCall() async {
  final call = groupCallState.value;
  if (call == null) return;
  if (call.phase == GroupCallPhase.incoming) return declineGroupCall();
  final s = _session;
  if (s != null) {
    for (final pair in s.pairs.values.toList()) {
      unawaited(_signal(pair, 'hangup', {'reason': 'left'}));
    }
  }
  _cleanup(local: true);
  // Left while a one-to-one call was being moved here: that call is hung up too.
  callMoveLeft(call.conversationId);
  try {
    await backend.groupCallLeave(call.conversationId);
  } catch (e) {
    debugPrint('group call leave: $e');
  }
}

/// Switches our voice effect and/or the noise reduction for everyone in the call.
Future<void> setGroupVoiceEffect({String? effect, bool? denoise}) async {
  final call = groupCallState.value;
  if (call == null) return;
  final e = effect ?? call.voiceEffect;
  final d = denoise ?? call.denoise;
  if (await VoiceFxNative.configure(e, d)) {
    _set((c) => c.copyWith(voiceEffect: e, denoise: d));
  } else {
    showToast(tr('voiceFx.error'), error: true);
  }
}

void toggleGroupMute() {
  final call = groupCallState.value;
  if (call != null) setGroupMuted(!call.muted);
}

/// Mutes / unmutes the microphone (call screen, or the system call screen through CallKit).
void setGroupMuted(bool muted) {
  final call = groupCallState.value;
  final stream = _session?.stream;
  if (call == null || stream == null || call.muted == muted) return;
  _set((c) => c.copyWith(muted: muted, speaking: false));
  final s = _session;
  if (s != null) _syncTracks(s);
  if (s != null) unawaited(CallKit.setMuted(_kitId(s), muted));
}

/// The system call screen (CallKit) answered / ended the group call [callKitId].
Future<void> handleGroupCallKitAction(String action, String callKitId) async {
  final call = groupCallState.value;
  final s = _session;
  if (call == null || s == null || _kitId(s) != callKitId) return;
  if (action == 'answer') {
    if (call.phase == GroupCallPhase.incoming) await joinGroupCall(call.conversationId);
  } else {
    await leaveGroupCall();
  }
}

/// Turns our camera on in a call we entered without one (a voice call): it goes out on the
/// video section every pair already has. People on an older version do not see it.
Future<void> _startGroupCamera() async {
  final s = _session;
  final call = groupCallState.value;
  if (s == null || call == null || s.ended || call.phase != GroupCallPhase.active || call.cameraStarting || s.stream == null) return;
  _set((c) => c.copyWith(cameraStarting: true));
  MediaStream? camera;
  MediaStreamTrack? track;
  try {
    camera = await navigator.mediaDevices.getUserMedia({'audio': false, 'video': cameraConstraints()});
    final stream = s.stream;
    final tracks = camera.getVideoTracks();
    // The call ended while the system asked for the camera.
    if (_session != s || s.ended || stream == null || tracks.isEmpty || stream.getVideoTracks().isNotEmpty) {
      for (final t in camera.getTracks()) {
        await t.stop();
      }
      await camera.dispose();
      if (_session == s) _set((c) => c.copyWith(cameraStarting: false));
      return;
    }
    track = tracks.first;
    // In the call's stream: the call's end stops it, new pairs send it, the preview shows it.
    await stream.addTrack(track);
  } catch (e) {
    debugPrint('camera unavailable for group call: $e');
    if (_session == s) {
      _set((c) => c.copyWith(cameraStarting: false));
      showToast(tr('call.cameraError'));
    }
    return;
  }
  if (_session != s || s.ended) return;
  _set((c) => c.copyWith(cameraStarting: false, cameraOn: true, localStream: s.stream));
  _syncTracks(s);
  final sfu = s.sfu;
  if (sfu != null) {
    // One video sender to the media server (while our screen is shared it keeps it).
    await _sfuAttach(s, sfu);
    for (final p in _sfuTargets()) {
      unawaited(_signalTo(p.accountId, p.deviceId, 'media', {'camera': true}));
    }
    return;
  }
  var missed = 0;
  for (final pair in s.pairs.values.toList()) {
    if (pair.closed) continue;
    var sent = false;
    try {
      final tx = await _videoSection(pair);
      // While our screen is shared it keeps the wire; the camera follows when sharing stops.
      if (tx != null && s.screen != null) {
        sent = true;
      } else if (tx != null) {
        await tx.sender.replaceTrack(track);
        sent = true;
      }
    } catch (e) {
      debugPrint('group call: camera on a pair: $e');
    }
    if (sent) unawaited(_signal(pair, 'media', {'camera': true}));
    if (!sent || !pair.camera) missed++;
  }
  if (missed > 0 && _session == s) showToast(tr('groupCall.cameraNotAll'));
}

void toggleGroupCamera() {
  final call = groupCallState.value;
  final s = _session;
  final tracks = s?.stream?.getVideoTracks() ?? const <MediaStreamTrack>[];
  if (call != null && s != null && tracks.isEmpty) {
    unawaited(_startGroupCamera());
    return;
  }
  if (call == null || s == null || tracks.isEmpty) return;
  final on = !call.cameraOn;
  _set((c) => c.copyWith(cameraOn: on));
  _syncTracks(s);
  for (final pair in s.pairs.values) {
    unawaited(_signal(pair, 'media', {'camera': on}));
  }
  if (s.sfu != null) {
    for (final p in _sfuTargets()) {
      unawaited(_signalTo(p.accountId, p.deviceId, 'media', {'camera': on}));
    }
  }
}

/// Shares this phone's screen with everyone in the call (Android; the system asks first). It goes
/// out on the video section every pair has, in place of our camera.
Future<void> startGroupScreenShare() async {
  final s = _session;
  final call = groupCallState.value;
  if (s == null || call == null || s.ended || call.phase != GroupCallPhase.active || call.screenOn || !ScreenShare.supported) return;
  final capture = await ScreenShare.capture();
  if (capture is! ScreenCaptured) {
    if (capture is ScreenCaptureFailed && _session == s) showToast(tr('call.screenError'), error: true);
    return;
  }
  final stream = capture.stream;
  if (_session != s || s.ended || s.screen != null) {
    await ScreenShare.stop(stream);
    return;
  }
  s.screen = stream;
  final track = stream.getVideoTracks().first;
  _set((c) => c.copyWith(screenOn: true));
  _syncTracks(s);
  final sfu = s.sfu;
  if (sfu != null) {
    // In place of our camera on the one video sender, at full resolution.
    await _sfuAttach(s, sfu);
    await _sfuApplyLayers(s, sfu, force: true);
    for (final p in _sfuTargets()) {
      unawaited(_signalTo(p.accountId, p.deviceId, 'media', {'screen': true}));
    }
    return;
  }
  var missed = 0;
  for (final pair in s.pairs.values.toList()) {
    if (pair.closed) continue;
    final tx = await _videoSection(pair);
    if (tx == null) {
      missed++;
      continue;
    }
    try {
      await tx.sender.replaceTrack(track);
      unawaited(_signal(pair, 'media', {'screen': true}));
    } catch (e) {
      debugPrint('group call: screen on a pair: $e');
      missed++;
    }
  }
  if (missed > 0 && _session == s && s.screen == stream) showToast(tr('groupCall.screenNotAll'));
}

/// Stops sharing our screen; our camera (if any) is back on the wire.
Future<void> stopGroupScreenShare() async {
  final s = _session;
  final stream = s?.screen;
  if (s == null || stream == null) return;
  s.screen = null;
  _set((c) => c.copyWith(screenOn: false));
  unawaited(ScreenShare.stop(stream));
  if (s.ended) return;
  final sfu = s.sfu;
  if (sfu != null) {
    await _sfuAttach(s, sfu);
    await _sfuApplyLayers(s, sfu, force: true);
    for (final p in _sfuTargets()) {
      unawaited(_signalTo(p.accountId, p.deviceId, 'media', {'screen': false}));
    }
    return;
  }
  final camera = s.stream?.getVideoTracks().firstOrNull;
  for (final pair in s.pairs.values.toList()) {
    if (pair.closed) continue;
    final tx = await _videoSection(pair);
    if (tx == null) continue;
    try {
      await tx.sender.replaceTrack(camera);
      unawaited(_signal(pair, 'media', {'screen': false}));
    } catch (e) {
      debugPrint('group call: camera back after screen share: $e');
    }
  }
}

Future<void> switchGroupCamera() async {
  final tracks = _session?.stream?.getVideoTracks() ?? const <MediaStreamTrack>[];
  if (tracks.isEmpty) return;
  try {
    await Helper.switchCamera(tracks.first);
  } catch (e) {
    debugPrint('switch camera: $e');
  }
}

/// A signal of ours to the whole call ("hand", "react", "remove", "protect"; see the core).
Future<bool> _callAction(String kind, Object? data, {String accountId = '', int deviceId = 0}) async {
  final s = _session;
  final call = groupCallState.value;
  if (s == null || call == null || call.phase != GroupCallPhase.active || s.ended) return false;
  try {
    await backend.groupCallSignal(
      conversationId: s.conversationId,
      callId: s.callId,
      accountId: accountId.isEmpty ? (s.meAccount ?? '') : accountId,
      deviceId: deviceId,
      kind: kind,
      data: data,
    );
    return true;
  } catch (e) {
    debugPrint('group call $kind failed: $e');
    return false;
  }
}

/// Raises or lowers our hand; everyone in the call sees it (also who joins later).
Future<void> setGroupHand(bool up) async {
  final call = groupCallState.value;
  if (call == null || call.handUp == up) return;
  _set((c) => c.copyWith(handUp: up));
  if (!await _callAction('hand', {'up': up})) _set((c) => c.copyWith(handUp: !up));
}

Future<void> toggleGroupHand() => setGroupHand(!(groupCallState.value?.handUp ?? false));

/// Sends a reaction to everyone in the call and shows it over our own tile. More than
/// [reactionsPerWindow] in [reactionWindow] are dropped.
Future<void> sendGroupReaction(String emoji) async {
  final s = _session;
  if (s == null || !isSingleEmoji(emoji) || !s.reactions.take()) return;
  groupCallReactions.add('me', emoji);
  await _callAction('react', {'emoji': emoji});
}

/// Asks someone in the call to mute their microphone (their app does it and says who asked).
Future<void> askGroupMute(GroupPeer peer) async {
  final s = _session;
  if (s == null) return;
  try {
    await backend.groupCallSignal(
      conversationId: s.conversationId,
      callId: s.callId,
      accountId: peer.accountId,
      deviceId: peer.deviceId,
      kind: 'mute',
      data: const <String, Object>{},
    );
  } catch (e) {
    debugPrint('group call mute request failed: $e');
  }
}

/// A group admin takes the person [peer] (all their devices) out of the call; they cannot
/// join it again.
Future<void> removeFromGroupCall(GroupPeer peer) async {
  if (await _callAction('remove', null, accountId: peer.accountId)) {
    showToast(tr('groupCall.removed', args: {'name': peer.name}));
  } else {
    showToast(tr('errors.title'), error: true);
  }
}

/// Grid or speaker view, remembered for the next calls.
void setGroupSpeakerView(bool on) {
  _set((c) => c.copyWith(speakerView: on));
  prefsNotifier.update((p) => p.copyWith(groupCallSpeakerView: on));
}

/// Pins a tile as the big one of the speaker view (again: unpins it).
void toggleGroupPin(String key) {
  _set((c) => c.pinned == key ? c.copyWith(clearPinned: true) : c.copyWith(pinned: key, speakerView: true));
}

/// Loads the call in progress of a conversation (for the banner when it is opened).
Future<void> refreshGroupCall(String conversationId) async {
  try {
    final info = await backend.groupCallState(conversationId);
    final next = Map<String, GroupCallInfo>.of(groupCallsOngoing.value);
    if (info != null && !info.ended) {
      next[conversationId] = info;
    } else {
      next.remove(conversationId);
    }
    groupCallsOngoing.value = next;
  } catch (_) {}
}

// --- events from the core ---------------------------------------------------------------------

Future<void> handleGroupCall(GroupCallInfo info) async {
  _setOngoing(info);
  final call = groupCallState.value;
  final s = _session;
  if (call != null && call.conversationId == info.conversationId) {
    if (call.phase == GroupCallPhase.incoming) {
      // Answered or declined on another device, the ring timed out, or everyone left.
      if (info.ended || !info.ringing || info.callId != call.callId) {
        _cleanup();
      } else {
        _syncPrivacy(info);
      }
      return;
    }
    if (call.phase == GroupCallPhase.active && s != null && info.callId != s.callId && !info.ended) {
      // Two calls were started at once and ours lost: move over to the other one.
      final video = call.video;
      _cleanup();
      await joinGroupCall(info.conversationId, video: video);
      return;
    }
    if (!info.ended && info.callId == call.callId) {
      _syncPrivacy(info);
      if (call.phase == GroupCallPhase.active) _syncConsent(info);
      _syncRecording(info, announce: call.phase == GroupCallPhase.active);
      _syncHands(info, announce: call.phase == GroupCallPhase.active);
    }
    if (call.phase == GroupCallPhase.active) await _syncParticipants(info);
    return;
  }
  if (!info.ringing || info.ended || call != null || callState.value != null) return;
  useVideoRules(callRules());
  final ns = _Session(info.conversationId, info.callId);
  _session = ns;
  groupCallState.value = _uiFor(info, GroupCallPhase.incoming);
  _syncPrivacy(info);
  // iOS rings through CallKit when it takes the call: no second ringtone or notification.
  if (await CallKit.reportIncoming(groupCallKitId(info.conversationId), name: _callKitName(info.conversationId), video: info.video)) {
    return;
  }
  if (_session != ns || ns.ended) return;
  final stop = await startRingtone();
  if (_session != ns || ns.ended) {
    stop();
  } else {
    ns.stopSound = stop;
  }
  if (!appInForeground) {
    final title = appData.conversations[info.conversationId]?.title ?? '';
    unawaited(showCallerOn() && title.trim().isNotEmpty
        ? Notifications.instance.showSimple(tr('groupCall.incomingTitle'), title)
        : Notifications.instance.showSimple(kBrandName, tr('groupCall.incomingTitle')));
  }
}

String? _sdpOf(Json? data) {
  final sdp = data?['sdp'];
  if (sdp is! String || !validSdp(sdp)) return null;
  return sdp;
}

bool _relayFor(GroupCallSignalEvent ev) {
  if (ev.relay) return true;
  for (final p in groupCallsOngoing.value[ev.conversationId]?.participants ?? const <GroupCallParticipant>[]) {
    if (p.accountId == ev.accountId && p.deviceId == ev.deviceId) return p.relay;
  }
  return false;
}

Future<void> handleGroupCallSignal(GroupCallSignalEvent ev) async {
  final s = _session;
  final call = groupCallState.value;
  if (s == null || call == null || call.phase != GroupCallPhase.active || ev.callId != s.callId || s.meAccount == null) return;
  final key = _keyOf(ev.accountId, ev.deviceId);
  // A large call has no pairs: their WebRTC signaling does not apply.
  if (s.sfu != null && const {'offer', 'answer', 'ice', 'hangup'}.contains(ev.kind)) return;
  var pair = s.pairs[key];
  switch (ev.kind) {
    case 'offer':
      final sdp = _sdpOf(ev.data);
      if (sdp == null || isGroupOfferer(s.meAccount!, s.meDevice!, ev.accountId, ev.deviceId)) return;
      // ICE restart of a pair that is up (or was): answered on the same peer connection.
      if (pair != null && !pair.closed && pair.remoteDescriptionSet && ev.data?['restart'] == true) {
        if (await _answerRestart(s, pair, sdp)) return;
        if (pair.closed) return;
      }
      // A new offer replaces the pair (the other side rebuilt it).
      if (pair != null) _closePair(pair);
      pair = await _newPair(ev.accountId, ev.deviceId, _relayFor(ev));
      if (pair == null) return;
      pair.camera = peerSupportsCamera(ev.data);
      await pair.pc.setRemoteDescription(RTCSessionDescription(sdp, 'offer'));
      pair.remoteDescriptionSet = true;
      await _openVideoSection(s, pair);
      await preferVideoCodecs(pair.pc);
      final answer = tuned(await pair.pc.createAnswer());
      await pair.pc.setLocalDescription(answer);
      if (_session != s || pair.closed) return;
      await _signal(pair, 'answer', {'sdp': answer.sdp, 'caps': callCaps});
      _announceMedia(pair);
      await _applyRemoteIce(pair);
      _flushLocalIce(pair);
    case 'answer':
      final sdp = _sdpOf(ev.data);
      if (sdp != null && pair != null && pair.offerer && pair.restartPending) {
        // Answer to our ICE restart. An answer from a new peer connection (an older app
        // rebuilt the pair instead) does not fit: the pair is rebuilt here too.
        pair.restartPending = false;
        try {
          await pair.pc.setRemoteDescription(RTCSessionDescription(sdp, 'answer'));
        } catch (e) {
          debugPrint('group call: restart answer rejected: $e');
          _rebuildPair(pair);
          return;
        }
        pair.remoteDescriptionSet = true;
        await _applyRemoteIce(pair);
        _flushLocalIce(pair);
        return;
      }
      if (sdp == null || pair == null || !pair.offerer || pair.remoteDescriptionSet) return;
      pair.camera = peerSupportsCamera(ev.data);
      await pair.pc.setRemoteDescription(RTCSessionDescription(sdp, 'answer'));
      pair.remoteDescriptionSet = true;
      await _applyRemoteIce(pair);
      _flushLocalIce(pair);
    case 'ice':
      if (pair == null) return;
      final list = ev.data?['candidates'];
      if (list is! List) return;
      for (final raw in list) {
        if (pair.remoteIceCount >= maxRemoteIce) break;
        final c = cleanCandidate(raw);
        if (c == null) continue;
        pair.remoteIceCount++;
        pair.remoteIce.add(RTCIceCandidate(c.candidate, c.sdpMid, c.sdpMLineIndex));
      }
      await _applyRemoteIce(pair);
    case 'media':
      final camera = ev.data?['camera'];
      if (camera is bool) _setPeer(key, (p) => p.copyWith(cameraOn: camera));
      final screen = ev.data?['screen'];
      if (screen is bool) _setPeer(key, (p) => p.copyWith(screenOn: screen));
    case 'react':
      final emoji = cleanReaction(ev.data);
      if (emoji != null) groupCallReactions.add(key, emoji);
    case 'protect':
      if (ev.data?['declined'] == true) {
        showToast(tr('call.noCapture.declined'));
        return;
      }
      final captured = ev.data?['captured'];
      if ((captured != 'screenshot' && captured != 'recording') || ev.accountId == s.meAccount) return;
      final name = _peerName(ev.accountId, s.conversationId).name;
      showToast(tr('system.$captured', args: {'actor': name.isEmpty ? tr('common.someone') : name}));
    case 'consent':
      // We did not agree to a recording in time: the core has left the call.
      if (ev.data?['left'] != true || ev.accountId != s.meAccount) return;
      showToast(tr('recording.left'), duration: const Duration(seconds: 8));
      _cleanup(local: true);
      callMoveLeft(call.conversationId);
    case 'mute':
      // Asked to mute: we do it ourselves (nobody can unmute us).
      final name = _peerName(ev.accountId, s.conversationId).name;
      if (!call.muted) {
        setGroupMuted(true);
        showToast(tr('groupCall.mutedBy', args: {'name': name}));
      }
    case 'remove':
      final target = ev.data?['account_id'];
      if (target is! String) return;
      final by = _peerName(ev.accountId, s.conversationId).name;
      if (target == s.meAccount) {
        // A group admin took us out: the core has left the call already.
        showToast(tr('groupCall.removedBy', args: {'name': by}), error: true);
        _cleanup(local: true);
        callMoveLeft(call.conversationId);
      } else {
        showToast(tr('groupCall.removed', args: {'name': _peerName(target, s.conversationId).name}));
      }
    case 'hangup':
      if (pair == null) return;
      _closePair(pair);
      _setPeer(key, (p) => p.copyWith(connected: false, clearStream: true));
      // The other side lost the connection and is still in the call: offer again.
      if (pair.offerer && ev.data?['reason'] == 'restart') _reoffer(s, pair);
  }
}

/// Android: keep gathering candidates during the call, so a network change (Wi-Fi <-> mobile
/// data) moves the call to the new network without waiting for an ICE restart.
const _networkChange = {'continualGatheringPolicy': 'gather_continually'};
