// Large group calls through the media server (server-sfu/; the core:
// crates/chat-core/src/engine/group_calls.rs and engine/sfu_keys.rs). Part of group_calls.dart.
//
// Instead of one peer connection per pair, this device has one connection to the media
// server: it sends its voice and its camera (or screen) there, as three simulcast layers, and
// receives one track per voice and per video of the others, each in a stream named after its
// sender's tag. Every frame is end-to-end encrypted before it leaves the device with the frame
// cryptor (libwebrtc's format, the same as the desktop app's), under our own key; each
// received track is decrypted with its sender's key. Keys come from the core (event
// `group_call_key`), pairwise encrypted: the media server never has them. Nothing goes out
// before our own key is set: the senders get our tracks only then.
//
// Signaling with the media server: the first offer / answer over HTTP (`/v1/join`), then a
// data channel ("sfu"): its renegotiation offers (tracks added or removed) and the recent
// speakers; we tell it which videos we show and how large (`view`), so it sends only those, at
// the layer that fits. Everything else (camera and screen announcements, hands, reactions,
// mute requests, removal) stays on the core's end-to-end encrypted signaling, as in a mesh call.

part of 'group_calls.dart';

/// The connection to the media server comes back by itself this long after going down, else
/// it is rebuilt.
const _sfuDownGrace = Duration(seconds: 12);
const _sfuMaxRebuilds = 5;
const _sfuRetryDelay = Duration(seconds: 3);
/// The media server drops a connection that went away after 15 s: until then our tag is taken.
const _sfuTagTakenDelay = Duration(seconds: 8);
const _sfuGatherWait = Duration(milliseconds: 1500);
const _sfuViewDelay = Duration(milliseconds: 150);

KeyProviderOptions _sfuKeyOptions() => KeyProviderOptions(
      sharedKey: false,
      ratchetSalt: Uint8List.fromList(utf8.encode(sfuRatchetSalt)),
      ratchetWindowSize: sfuRatchetWindow,
      keyRingSize: sfuKeyRing,
      failureTolerance: -1,
      discardFrameWhenCryptorNotReady: true,
    );

bool? _cryptoSupported;

/// Whether this phone can encrypt frames (the frame cryptor of the WebRTC library): without
/// it, no large call. Asked once.
Future<bool> frameCryptoSupported() async {
  final known = _cryptoSupported;
  if (known != null) return known;
  try {
    final kp = await frameCryptorFactory.createDefaultKeyProvider(_sfuKeyOptions());
    unawaited(kp.dispose().catchError((_) {}));
    return _cryptoSupported = true;
  } catch (e) {
    debugPrint('frame encryption unavailable: $e');
    return _cryptoSupported = false;
  }
}

class _SfuJoinFailed implements Exception {
  _SfuJoinFailed(this.code);
  final String code;
  @override
  String toString() => 'media server join: $code';
}

/// One received track and its decryption.
class _SfuReceiver {
  _SfuReceiver(this.tag, this.cryptor);
  final String tag;
  final FrameCryptor cryptor;
}

class _Sfu {
  KeyProvider? keys;
  /// Keys that came before the key provider was ready.
  final pending = <GroupCallKey>[];
  final own = SfuOwnKey();
  /// Our tag on the media server.
  String? tag;
  RTCPeerConnection? pc;
  RTCDataChannel? channel;
  bool channelOpen = false;
  RTCRtpSender? audio;
  RTCRtpSender? video;
  final senderCryptors = <FrameCryptor>[];
  /// Remote track id -> its decryption.
  final receivers = <String, _SfuReceiver>{};
  /// Tag -> participant key, everyone but us.
  Map<String, String> tagKeys = const {};
  /// Tag -> the stream received from it.
  final streams = <String, MediaStream>{};
  /// Remote voice track id -> participant key (who speaks, from the stats).
  final audioKeys = <String, String>{};
  final timers = <Timer>[];
  Map<String, int>? sentView;
  Map<String, int> view = const {};
  Timer? viewTimer;
  bool connected = false;
  bool closed = false;
  Timer? downTimer;
  int rebuilds = 0;
  bool rebuilding = false;
  List<SfuLayer>? layers;
  /// Renegotiations one after the other.
  Future<void> chain = Future<void>.value();
}

/// The participants we signal to (camera and screen announcements): everyone in the call who
/// takes part (not those whose app is too old).
List<GroupPeer> _sfuTargets() => [for (final p in groupCallState.value?.peers.values ?? const <GroupPeer>[]) if (!p.outdated) p];

/// A key from the core: set in the key provider; ours is also switched to after its delay.
Future<void> _sfuApplyKey(_Session s, _Sfu sfu, GroupCallKey raw) async {
  final keys = sfu.keys;
  if (keys == null) {
    sfu.pending.add(raw);
    return;
  }
  final k = parseSfuKey(raw);
  if (k == null || sfu.closed) return;
  try {
    await keys.setKey(participantId: k.tag, index: k.index, key: k.material);
  } catch (e) {
    debugPrint('group call: key not set: $e');
    return;
  }
  if (!k.me) return;
  sfu.tag ??= k.tag;
  final (gen, delay) = sfu.own.arrived(k.index, k.switchInMs);
  Future<void> use() async {
    if (_session != s || sfu.closed || !sfu.own.apply(gen, k.index)) return;
    for (final c in List<FrameCryptor>.of(sfu.senderCryptors)) {
      try {
        await c.setKeyIndex(k.index);
      } catch (e) {
        debugPrint('group call: key index: $e');
      }
    }
    await _sfuAttach(s, sfu);
  }

  if (delay == 0) {
    await use();
  } else {
    sfu.timers.add(Timer(Duration(milliseconds: delay), () => unawaited(use())));
  }
}

/// A key event of the core (`group_call_key`).
Future<void> handleGroupCallKey(GroupCallKey k) async {
  final s = _session;
  final sfu = s?.sfu;
  if (s == null || sfu == null || s.ended || k.conversationId != s.conversationId) return;
  if (s.callId.isNotEmpty && k.callId != s.callId) return;
  await _sfuApplyKey(s, sfu, k);
}

/// What we send on the video sender: our screen while we share it, else our camera.
MediaStreamTrack? _sfuVideoTrack(_Session s) => s.screen?.getVideoTracks().firstOrNull ?? s.stream?.getVideoTracks().firstOrNull;

/// Our tracks on the senders, once our own key is set (never before: nothing unencrypted
/// leaves). Also after the camera or the screen changes.
Future<void> _sfuAttach(_Session s, _Sfu sfu) async {
  if (!sfu.own.ready || sfu.closed || _session != s) return;
  final audio = s.stream?.getAudioTracks().firstOrNull;
  final video = _sfuVideoTrack(s);
  try {
    if (sfu.audio != null && sfu.audio!.track?.id != audio?.id) await sfu.audio!.replaceTrack(audio);
    if (sfu.video != null && sfu.video!.track?.id != video?.id) await sfu.video!.replaceTrack(video);
  } catch (e) {
    debugPrint('group call: tracks to the media server: $e');
  }
}

/// Starts a large call after the core let us in: the key provider, our keys, the connection.
Future<void> _startSfu(_Session s) async {
  final sfu = s.sfu;
  if (sfu == null) return;
  try {
    sfu.keys = await frameCryptorFactory.createDefaultKeyProvider(_sfuKeyOptions());
  } catch (e) {
    debugPrint('group call: no key provider: $e');
    if (_session == s) _sfuGiveUp(s, 'groupCall.large.unsupported');
    return;
  }
  if (_session != s || sfu.closed) {
    unawaited(sfu.keys?.dispose().catchError((_) {}));
    return;
  }
  final early = List<GroupCallKey>.of(sfu.pending);
  sfu.pending.clear();
  for (final k in early) {
    await _sfuApplyKey(s, sfu, k);
  }
  try {
    for (final k in await backend.groupCallKeys(s.conversationId)) {
      if (k.callId == s.callId) await _sfuApplyKey(s, sfu, k);
    }
  } catch (e) {
    debugPrint('group call: keys: $e');
  }
  await _connectSfu(s, sfu);
}

/// The call cannot go on here: said, and we leave it.
void _sfuGiveUp(_Session s, String text) {
  if (_session != s) return;
  showToast(tr(text), error: true);
  unawaited(leaveGroupCall());
}

/// One connection to the media server (again after it was lost).
Future<void> _connectSfu(_Session s, _Sfu sfu) async {
  final servers = s.servers;
  if (servers == null || _session != s || sfu.closed) return;
  GroupCallSfuAccess access;
  try {
    access = await backend.groupCallSfu(s.conversationId);
  } catch (e) {
    debugPrint('group call: media server access: $e');
    return _sfuRetry(s, sfu, 'failed');
  }
  if (_session != s || sfu.closed) return;
  sfu.tag = access.tag;
  // "Calls only through the Dialog server": the media server is reached through the relay too.
  var policy = 'all';
  if (relayOnlyCalls()) {
    if (callHasTurn(servers)) {
      policy = 'relay';
    } else {
      debugPrint('group call: relay-only requested but no TURN server is configured');
    }
  }
  RTCPeerConnection pc;
  try {
    pc = await createPeerConnection({'iceServers': servers, 'sdpSemantics': 'unified-plan', 'iceTransportPolicy': policy, 'bundlePolicy': 'max-bundle', ..._networkChange});
  } catch (e) {
    debugPrint('group call: peer connection: $e');
    return _sfuRetry(s, sfu, 'failed');
  }
  if (_session != s || sfu.closed) {
    unawaited(pc.close().catchError((_) {}));
    return;
  }
  sfu.pc = pc;
  sfu.connected = false;
  sfu.channelOpen = false;
  sfu.sentView = null;
  try {
    // The data channel first: the media server signals on it after the first answer.
    final channel = await pc.createDataChannel(sfuChannelLabel, RTCDataChannelInit()..ordered = true);
    sfu.channel = channel;
    channel.onDataChannelState = (state) {
      if (sfu.pc != pc || sfu.closed) return;
      sfu.channelOpen = state == RTCDataChannelState.RTCDataChannelOpen;
      if (sfu.channelOpen) _sfuSendView(sfu, force: true);
    };
    channel.onMessage = (m) {
      if (sfu.pc != pc || sfu.closed || m.isBinary) return;
      _sfuMessage(s, sfu, pc, m.text);
    };
    // One voice and one video (three layers), send only: the media server adds what we
    // receive in its own offers. Empty until our key is set (_sfuAttach).
    final audioTx = await pc.addTransceiver(
      kind: RTCRtpMediaType.RTCRtpMediaTypeAudio,
      init: RTCRtpTransceiverInit(direction: TransceiverDirection.SendOnly),
    );
    final layers = sfu.layers ?? sfuLayers(low: _sfuLowData(s));
    sfu.layers = layers;
    final videoTx = await pc.addTransceiver(
      kind: RTCRtpMediaType.RTCRtpMediaTypeVideo,
      init: RTCRtpTransceiverInit(direction: TransceiverDirection.SendOnly, sendEncodings: [
        for (final l in layers) RTCRtpEncoding(rid: l.rid, scaleResolutionDownBy: l.scale, maxBitrate: l.maxBitrate, active: l.active),
      ]),
    );
    // Encryption on both senders before they are known to _sfuAttach (no track goes on a
    // sender without it).
    final keys = sfu.keys!;
    final cryptors = <FrameCryptor>[];
    for (final sender in [audioTx.sender, videoTx.sender]) {
      final c = await frameCryptorFactory.createFrameCryptorForRtpSender(
        participantId: access.tag,
        sender: sender,
        algorithm: Algorithm.kAesGcm,
        keyProvider: keys,
      );
      cryptors.add(c);
      sfu.senderCryptors.add(c);
      await c.setEnabled(true);
    }
    final index = sfu.own.current;
    if (index != null) {
      for (final c in cryptors) {
        await c.setKeyIndex(index);
      }
    }
    sfu.audio = audioTx.sender;
    sfu.video = videoTx.sender;
    pc.onTrack = (e) => unawaited(_sfuTrack(s, sfu, pc, e));
    pc.onConnectionState = (state) => _sfuConnectionState(s, sfu, pc, state);
    final offer = await pc.createOffer();
    await pc.setLocalDescription(offer);
    await _sfuGathered(pc);
    if (_session != s || sfu.closed || sfu.pc != pc) return;
    final local = await pc.getLocalDescription();
    final answer = await _sfuJoin(access, local?.sdp ?? offer.sdp ?? '');
    if (_session != s || sfu.closed || sfu.pc != pc) return;
    await pc.setRemoteDescription(RTCSessionDescription(answer, 'answer'));
  } on _SfuJoinFailed catch (e) {
    debugPrint('$e');
    return _sfuRetry(s, sfu, e.code);
  } catch (e) {
    debugPrint('group call: media server connection: $e');
    return _sfuRetry(s, sfu, 'failed');
  }
  await _sfuAttach(s, sfu);
}

/// Waits (briefly) for our candidates, so that the offer carries them.
Future<void> _sfuGathered(RTCPeerConnection pc) async {
  if (pc.iceGatheringState == RTCIceGatheringState.RTCIceGatheringStateComplete) return;
  final done = Completer<void>();
  final before = pc.onIceGatheringState;
  pc.onIceGatheringState = (state) {
    before?.call(state);
    if (state == RTCIceGatheringState.RTCIceGatheringStateComplete && !done.isCompleted) done.complete();
  };
  await done.future.timeout(_sfuGatherWait, onTimeout: () {});
}

/// POST `/v1/join`: our offer for the media server's answer.
Future<String> _sfuJoin(GroupCallSfuAccess access, String sdp) async {
  final client = HttpClient()..connectionTimeout = const Duration(seconds: 10);
  try {
    final req = await client.postUrl(Uri.parse('${access.url}/v1/join'));
    req.headers.contentType = ContentType.json;
    req.add(utf8.encode(sfuJoinBody(token: access.token, tag: access.tag, sdp: sdp)));
    final res = await req.close().timeout(const Duration(seconds: 15));
    final body = await readLimited(res, sfuMaxReplyBytes).timeout(const Duration(seconds: 15));
    if (res.statusCode != 200) throw _SfuJoinFailed(sfuJoinError(res.statusCode));
    final answer = sfuAnswerSdp(body);
    if (answer == null || !sfuSdpOk(answer)) throw _SfuJoinFailed('failed');
    return answer;
  } finally {
    client.close(force: true);
  }
}

/// A message of the media server on the data channel.
void _sfuMessage(_Session s, _Sfu sfu, RTCPeerConnection pc, String text) {
  final m = parseSfuMessage(text);
  if (m == null) return;
  final offer = m.offer;
  if (offer != null) {
    if (!sfuSdpOk(offer)) return;
    // One renegotiation after the other.
    sfu.chain = sfu.chain.then((_) async {
      if (_session != s || sfu.closed || sfu.pc != pc) return;
      try {
        await pc.setRemoteDescription(RTCSessionDescription(offer, 'offer'));
        final answer = await pc.createAnswer();
        await pc.setLocalDescription(answer);
        if (sfu.pc != pc || sfu.closed) return;
        await sfu.channel?.send(RTCDataChannelMessage(jsonEncode({'type': 'answer', 'sdp': answer.sdp})));
      } catch (e) {
        debugPrint('group call: media server renegotiation: $e');
      }
    });
    return;
  }
  final speakers = m.speakers;
  if (speakers != null) {
    final keys = sfuSpeakerKeys(speakers, sfu.tagKeys);
    _set((c) => c.copyWith(speakerOrder: keys, activeSpeaker: keys.firstOrNull));
  }
}

/// A track from the media server: decrypted with its sender's key, shown on their tile.
Future<void> _sfuTrack(_Session s, _Sfu sfu, RTCPeerConnection pc, RTCTrackEvent e) async {
  if (_session != s || sfu.closed || sfu.pc != pc || e.streams.isEmpty) return;
  final stream = e.streams.first;
  final tag = stream.id;
  final receiver = e.receiver;
  final keys = sfu.keys;
  if (!validSfuTag(tag) || receiver == null || keys == null) return;
  final trackId = e.track.id;
  if (trackId != null && !sfu.receivers.containsKey(trackId)) {
    try {
      final c = await frameCryptorFactory.createFrameCryptorForRtpReceiver(
        participantId: tag,
        receiver: receiver,
        algorithm: Algorithm.kAesGcm,
        keyProvider: keys,
      );
      await c.setEnabled(true);
      if (sfu.closed || sfu.pc != pc) {
        unawaited(c.dispose().catchError((_) {}));
        return;
      }
      sfu.receivers[trackId] = _SfuReceiver(tag, c);
    } catch (err) {
      debugPrint('group call: no decryption for a track: $err');
      return;
    }
  }
  sfu.streams[tag] = stream;
  final key = sfu.tagKeys[tag];
  if (key == null) return;
  if (e.track.kind == 'audio' && trackId != null) sfu.audioKeys[trackId] = key;
  _setPeer(key, (p) => p.copyWith(stream: stream, connected: sfu.connected));
  final account = groupCallState.value?.peers[key]?.accountId;
  if (account != null) _movedHere(s, account);
}

void _sfuConnectionState(_Session s, _Sfu sfu, RTCPeerConnection pc, RTCPeerConnectionState state) {
  if (_session != s || sfu.closed || sfu.pc != pc) return;
  switch (state) {
    case RTCPeerConnectionState.RTCPeerConnectionStateConnected:
      sfu.connected = true;
      sfu.rebuilds = 0;
      sfu.downTimer?.cancel();
      sfu.downTimer = null;
      _sfuMarkPeers(connected: true);
      unawaited(audioOutput.reapply());
      unawaited(_sfuApplyLayers(s, sfu, force: true));
      for (final p in groupCallState.value?.peers.values.toList() ?? const <GroupPeer>[]) {
        _movedHere(s, p.accountId);
      }
    case RTCPeerConnectionState.RTCPeerConnectionStateDisconnected:
      sfu.connected = false;
      _sfuMarkPeers(connected: false);
      sfu.downTimer ??= Timer(_sfuDownGrace, () => unawaited(_sfuRebuild(s, sfu)));
    case RTCPeerConnectionState.RTCPeerConnectionStateFailed:
      sfu.connected = false;
      _sfuMarkPeers(connected: false);
      unawaited(_sfuRebuild(s, sfu));
    default:
      break;
  }
}

void _sfuMarkPeers({required bool connected}) {
  _set((c) => c.copyWith(peers: {
        for (final e in c.peers.entries)
          e.key: e.value.outdated
              ? e.value
              : e.value.copyWith(connected: connected && e.value.tag != null, reconnecting: !connected && (e.value.connected || e.value.reconnecting)),
      }));
}

/// The connection is closed (when leaving: the media server is told first).
void _sfuClosePc(_Sfu sfu, {bool leave = false}) {
  final pc = sfu.pc;
  final channel = sfu.channel;
  sfu.pc = null;
  sfu.channel = null;
  sfu.channelOpen = false;
  sfu.connected = false;
  sfu.audio = null;
  sfu.video = null;
  sfu.downTimer?.cancel();
  sfu.downTimer = null;
  final cryptors = [...sfu.senderCryptors, for (final r in sfu.receivers.values) r.cryptor];
  sfu.senderCryptors.clear();
  sfu.receivers.clear();
  sfu.streams.clear();
  sfu.audioKeys.clear();
  if (leave && channel != null) unawaited(channel.send(RTCDataChannelMessage(sfuLeaveMessage)).catchError((_) {}));
  // A moment for "leave" to go out.
  Future<void>.delayed(Duration(milliseconds: leave ? 250 : 0), () async {
    for (final c in cryptors) {
      await c.dispose().catchError((_) {});
    }
    await channel?.close().catchError((_) {});
    await pc?.close().catchError((_) {});
  });
}

/// The end of the large call here.
void _sfuClose(_Sfu sfu) {
  if (sfu.closed) return;
  sfu.closed = true;
  for (final t in sfu.timers) {
    t.cancel();
  }
  sfu.timers.clear();
  sfu.viewTimer?.cancel();
  _sfuClosePc(sfu, leave: true);
  final keys = sfu.keys;
  sfu.keys = null;
  if (keys != null) Future<void>.delayed(const Duration(milliseconds: 400), () => keys.dispose().catchError((_) {}));
}

/// The connection was lost: a new one (a new admission, the same keys).
Future<void> _sfuRebuild(_Session s, _Sfu sfu) async {
  if (_session != s || sfu.closed || sfu.rebuilding) return;
  sfu.rebuilding = true;
  _sfuClosePc(sfu, leave: true);
  _set((c) => c.copyWith(peers: {for (final e in c.peers.entries) e.key: e.value.copyWith(clearStream: true)}));
  await _sfuRetry(s, sfu, 'failed');
}

/// Tries again a little later, a few times; then the call is left with a message.
Future<void> _sfuRetry(_Session s, _Sfu sfu, String code) async {
  if (_session != s || sfu.closed) return;
  if (sfu.pc != null) _sfuClosePc(sfu);
  sfu.rebuilding = false;
  if (code == 'full') return _sfuGiveUp(s, 'groupCall.bannerFull');
  if (code == 'bad_token' && sfu.rebuilds > 0) return _sfuGiveUp(s, 'groupCall.large.connectFailed');
  if (sfu.rebuilds >= _sfuMaxRebuilds) return _sfuGiveUp(s, 'groupCall.large.connectFailed');
  sfu.rebuilds++;
  final wait = code == 'tag_taken' ? _sfuTagTakenDelay : _sfuRetryDelay;
  sfu.timers.add(Timer(wait, () {
    if (_session == s && !sfu.closed && sfu.pc == null) unawaited(_connectSfu(s, sfu));
  }));
}

/// The participant list of a large call: tiles (with tags and who needs an update), the
/// decryption of those who left dropped, our camera and screen told to newcomers.
void _syncSfuParticipants(_Session s, _Sfu sfu, GroupCallInfo info) {
  for (final p in info.participants) {
    if (p.me) {
      s.meAccount = p.accountId;
      s.meDevice = p.deviceId;
    }
  }
  final tagKeys = sfuTagKeys(info.participants);
  final gone = sfu.tagKeys.keys.where((t) => !tagKeys.containsKey(t)).toSet();
  sfu.tagKeys = tagKeys;
  for (final e in sfu.receivers.entries.toList()) {
    if (!gone.contains(e.value.tag)) continue;
    sfu.receivers.remove(e.key);
    sfu.audioKeys.remove(e.key);
    unawaited(e.value.cryptor.dispose().catchError((_) {}));
  }
  for (final t in gone) {
    sfu.streams.remove(t);
  }
  final newcomers = <GroupCallParticipant>[];
  _set((c) {
    final peers = <String, GroupPeer>{};
    for (final p in info.participants) {
      if (p.me) continue;
      final old = c.peers[p.key];
      final stream = p.tag == null ? null : sfu.streams[p.tag];
      if (old == null) {
        if (!p.outdated) newcomers.add(p);
        final who = _peerName(p.accountId, info.conversationId);
        peers[p.key] = GroupPeer(
          key: p.key,
          accountId: p.accountId,
          deviceId: p.deviceId,
          name: who.name,
          avatar: who.avatar,
          stream: stream,
          cameraOn: info.video,
          connected: sfu.connected && p.tag != null,
          tag: p.tag,
          outdated: p.outdated,
        );
      } else {
        peers[p.key] = old.withTag(p.tag, outdated: p.outdated, stream: stream, connected: sfu.connected && p.tag != null);
      }
    }
    return c.copyWith(peers: peers);
  });
  for (final p in newcomers) {
    _announceMediaTo(p.accountId, p.deviceId);
  }
  // The view names tags: someone's tag may have changed.
  _sfuSendView(sfu);
}

/// The videos the call screen shows now (participant key -> tile height): the media server
/// sends only those, at the layer that fits.
void setGroupSfuView(Map<String, double> shown) {
  final s = _session;
  final sfu = s?.sfu;
  final call = groupCallState.value;
  if (sfu == null || call == null || sfu.closed) return;
  final view = sfuView(shown, {for (final p in call.peers.values) p.key: p.tag});
  if (mapEquals(view, sfu.view)) return;
  sfu.view = view;
  sfu.viewTimer?.cancel();
  sfu.viewTimer = Timer(_sfuViewDelay, () => _sfuSendView(sfu));
}

void _sfuSendView(_Sfu sfu, {bool force = false}) {
  final channel = sfu.channel;
  if (channel == null || !sfu.channelOpen || sfu.closed) return;
  // Only tags still in the call.
  final view = {for (final e in sfu.view.entries) if (sfu.tagKeys.containsKey(e.key)) e.key: e.value};
  if (!force && sameSfuView(sfu.sentView, view)) return;
  sfu.sentView = view;
  unawaited(channel.send(RTCDataChannelMessage(sfuViewMessage(view))).catchError((e) => debugPrint('group call: view: $e')));
}

/// "Use less data for calls" applies now (the setting, with this phone's network).
bool _sfuLowData(_Session s) {
  final low = lowDataCalls();
  return low == LowData.always || (low == LowData.mobile && s.cellular);
}

/// The simulcast layers of our video, after the data setting or the network changed; the
/// voice first.
Future<void> _sfuApplyLayers(_Session s, _Sfu sfu, {bool force = false}) async {
  final layers = sfuLayers(low: _sfuLowData(s), relayed: relayOnlyCalls());
  if (!force && listEquals(layers, sfu.layers)) return;
  sfu.layers = layers;
  try {
    final audio = sfu.audio;
    if (audio != null) {
      final p = audio.parameters;
      for (final e in p.encodings ?? const <RTCRtpEncoding>[]) {
        e.priority = RTCPriorityType.high;
        e.networkPriority = RTCPriorityType.high;
      }
      if ((p.encodings ?? const []).isNotEmpty) await audio.setParameters(p);
    }
    final video = sfu.video;
    if (video == null) return;
    final p = video.parameters;
    final encodings = p.encodings;
    if (encodings == null || encodings.isEmpty) return;
    for (final e in encodings) {
      final l = layers.where((l) => l.rid == e.rid).firstOrNull;
      if (l == null) continue;
      e.active = l.active;
      e.maxBitrate = l.maxBitrate;
      e.scaleResolutionDownBy = l.scale;
      e.priority = RTCPriorityType.low;
      e.networkPriority = RTCPriorityType.low;
    }
    // A shared screen keeps its resolution (text stays readable), a camera trades both.
    p.degradationPreference = s.screen != null ? RTCDegradationPreference.MAINTAIN_RESOLUTION : RTCDegradationPreference.BALANCED;
    await video.setParameters(p);
  } catch (e) {
    debugPrint('group call: layers: $e');
  }
}

/// Who speaks, from the stats of the one connection (each voice is its own track).
Future<Map<String, bool>> _sfuSpeaking(_Sfu sfu, void Function() me) async {
  final speaking = <String, bool>{};
  final pc = sfu.pc;
  if (pc == null) return speaking;
  try {
    for (final r in await pc.getStats()) {
      final level = audioLevelOf(r.values);
      if (level == null || r.values['kind'] != 'audio') continue;
      if (r.type == 'inbound-rtp') {
        final key = sfu.audioKeys[r.values['trackIdentifier']];
        if (key != null) speaking[key] = (speaking[key] ?? false) || level > _speakingLevel;
      }
      if (r.type == 'media-source' && level > _speakingLevel) me();
    }
  } catch (_) {}
  return speaking;
}
