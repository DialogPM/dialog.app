// Call statistics: a compact summary of how the connection of a one-to-one call was, built
// from the getStats() readings the quality meter takes (state/call_audio.dart) and from the
// moments of the call's setup (state/calls.dart). Held in memory only; sent only when
// "Include technical call statistics" is ticked in the rating of the call. No identifier and
// no address is ever part of it: numbers, the codecs' names, how long the call took to
// connect and each step of that, the types of the connection's ends (never their addresses),
// the type of network, the names of the video encoder and decoder, the size of the pictures,
// the phone's model and system, and how the call ended. The same as the desktop app's
// (app/src/lib/callStats.ts); kept free of Flutter so it can be tested alone.

/// What a call's statistics keep of the adaptation of the video we send (call_video.dart).
abstract interface class VideoAdaptation {
  /// Times the video was stepped down because of the connection.
  int get downs;
  /// The lowest step reached (0: never reduced).
  int get deepest;
  /// Time spent reduced by the connection (ms).
  int get reducedMs;
}

/// How a call ended: we hung up, the peer did, the connection was lost after it was up, or it
/// never connected.
enum CallEnd { local, remote, dropped, failed }

/// Which side of the call this device was.
enum CallRole { caller, callee }

/// Times of the setup are kept up to this (ms); longer is sent as this.
const int kCallStatsMaxMs = 600000;

/// Reconnections counted up to this.
const int kCallStatsMaxReconnects = 1000;

/// Candidate types, relay protocols and network types a summary may name (the server accepts
/// exactly these).
const _candidateTypes = ['host', 'srflx', 'prflx', 'relay'];
const _relayProtocols = ['udp', 'tcp', 'tls'];
const kCallNetworkTypes = ['wifi', 'cellular', 'ethernet', 'other', 'none'];

String? _oneOf(Object? v, List<String> allowed) {
  if (v is! String) return null;
  final s = v.toLowerCase();
  return allowed.contains(s) ? s : null;
}

/// A model or system name as a summary may carry it: only letters, digits, spaces and
/// `-_.,()/+`, any other character left out, at most [max] characters; null when nothing is
/// left.
String? callStatsLabel(Object? v, int max) {
  if (v is! String) return null;
  final kept = v.replaceAll(RegExp(r'[^A-Za-z0-9 \-_.,()/+]'), '').replaceAll(RegExp(r' +'), ' ').trim();
  final cut = kept.length > max ? kept.substring(0, max).trim() : kept;
  return cut.isEmpty ? null : cut;
}

/// The phone's model and system ("Pixel 8", "Android 14"), as the summary carries them.
class CallDevice {
  const CallDevice({this.model, this.os});
  final String? model;
  final String? os;
}

/// Codecs a summary may name (the server accepts exactly these).
const _codecs = ['opus', 'red', 'pcmu', 'pcma', 'g722', 'vp8', 'vp9', 'h264', 'h265', 'av1'];

/// "audio/opus" -> "opus"; a codec not in the list is left out.
String? callCodecName(Object? mime) {
  if (mime is! String) return null;
  final name = mime.replaceFirst(RegExp(r'^(audio|video)/', caseSensitive: false), '').toLowerCase();
  return _codecs.contains(name) ? name : null;
}

/// The p-th percentile (0..1) of the values, nearest rank; null when there are none.
double? callPercentile(List<double> values, double p) {
  if (values.isEmpty) return null;
  final sorted = [...values]..sort();
  final rank = ((p * sorted.length).ceil() - 1).clamp(0, sorted.length - 1);
  return sorted[rank];
}

double? _round(double? v, [int digits = 0]) {
  if (v == null) return null;
  var f = 1.0;
  for (var i = 0; i < digits; i++) {
    f *= 10;
  }
  return (v * f).roundToDouble() / f;
}

double? _num(Object? v) => v is num ? v.toDouble() : (v is String ? double.tryParse(v) : null);

/// The video sent or received: frames per second and size.
typedef CallPicture = ({double? fps, double width, double height});

/// What the diagnostics keep of one getStats() report.
class CallStatsReading {
  CallStatsReading({
    this.rtt,
    this.jitter,
    this.lost = 0,
    this.received = 0,
    this.freezes = 0,
    this.freezeSeconds = 0,
    this.relayed,
    this.audioCodec,
    this.videoCodec,
    this.localCandidate,
    this.remoteCandidate,
    this.relayProtocol,
    this.outLoss,
    this.concealed = 0,
    this.samples = 0,
    this.limitedBy,
    this.encoder,
    this.decoder,
    this.sent,
    this.got,
  });

  /// Round trip and jitter of the received audio (s).
  double? rtt;
  double? jitter;
  /// Received audio packets lost and received so far (cumulative).
  double lost;
  double received;
  double freezes;
  double freezeSeconds;
  bool? relayed;
  String? audioCodec;
  String? videoCodec;

  /// Types of the two ends of the connection in use (host, srflx, prflx, relay) and, when ours
  /// is a relay, how we reach it (udp, tcp, tls). Never the addresses.
  String? localCandidate;
  String? remoteCandidate;
  String? relayProtocol;

  /// Share of our audio packets the peer lost since its last report (0..1).
  double? outLoss;
  /// Received sound made up to fill gaps, and all of it (samples, cumulative).
  double concealed;
  double samples;
  /// What holds back the video we send (cpu, bandwidth, none, other); null: we send none.
  String? limitedBy;
  String? encoder;
  String? decoder;
  CallPicture? sent;
  CallPicture? got;
}

CallPicture? _picture(Map<dynamic, dynamic> v) {
  final width = _num(v['frameWidth']) ?? 0;
  final height = _num(v['frameHeight']) ?? 0;
  return width > 0 && height > 0 ? (fps: _num(v['framesPerSecond']), width: width, height: height) : null;
}

/// Picks what the diagnostics keep out of a report (type, id and values of each entry).
CallStatsReading readCallStats(Iterable<({String type, String id, Map<dynamic, dynamic> values})> stats) {
  final out = CallStatsReading();
  String? pairId;
  final candidates = <String, Object?>{};
  final relayProtocols = <String, Object?>{};
  final codecs = <String, Object?>{};
  String? inVideo;
  for (final r in stats) {
    if (r.type == 'transport' && r.values['selectedCandidatePairId'] is String) pairId = r.values['selectedCandidatePairId'] as String;
    if (r.type == 'local-candidate' || r.type == 'remote-candidate') candidates[r.id] = r.values['candidateType'];
    if (r.type == 'local-candidate') relayProtocols[r.id] = r.values['relayProtocol'];
    if (r.type == 'codec') codecs[r.id] = r.values['mimeType'];
  }
  for (final r in stats) {
    final v = r.values;
    final kind = v['kind'] ?? v['mediaType'];
    if (r.type == 'inbound-rtp' && kind == 'audio') {
      out.lost += _num(v['packetsLost']) ?? 0;
      out.received += _num(v['packetsReceived']) ?? 0;
      final j = _num(v['jitter']);
      if (j != null && j > (out.jitter ?? 0)) out.jitter = j;
      out.audioCodec ??= callCodecName(codecs[v['codecId']]);
      // Silence made up between words is no gap.
      final made = (_num(v['concealedSamples']) ?? 0) - (_num(v['silentConcealedSamples']) ?? 0);
      if (made > 0) out.concealed += made;
      out.samples += _num(v['totalSamplesReceived']) ?? 0;
    } else if (r.type == 'inbound-rtp' && kind == 'video') {
      out.freezes += _num(v['freezeCount']) ?? 0;
      out.freezeSeconds += _num(v['totalFreezesDuration']) ?? 0;
      inVideo ??= callCodecName(codecs[v['codecId']]);
      out.decoder ??= callStatsLabel(v['decoderImplementation'], 64);
      out.got ??= _picture(v);
    } else if (r.type == 'outbound-rtp' && kind == 'video') {
      out.videoCodec ??= callCodecName(codecs[v['codecId']]);
      out.encoder ??= callStatsLabel(v['encoderImplementation'], 64);
      out.sent ??= _picture(v);
      // A camera that is off keeps its sender, with no picture.
      if (out.sent != null) out.limitedBy ??= v['qualityLimitationReason'] as String?;
    } else if (r.type == 'remote-inbound-rtp' && kind == 'audio') {
      out.rtt ??= _num(v['roundTripTime']);
      out.outLoss ??= _num(v['fractionLost']);
    } else if (r.type == 'candidate-pair' && (r.id == pairId || (pairId == null && v['nominated'] == true && v['state'] == 'succeeded'))) {
      out.rtt = _num(v['currentRoundTripTime']) ?? out.rtt;
      final ends = [candidates[v['localCandidateId']], candidates[v['remoteCandidateId']]];
      if (ends.any((c) => c != null)) out.relayed = ends.contains('relay');
      out.localCandidate = _oneOf(ends[0], _candidateTypes);
      out.remoteCandidate = _oneOf(ends[1], _candidateTypes);
      if (out.localCandidate == 'relay') out.relayProtocol = _oneOf(relayProtocols[v['localCandidateId']], _relayProtocols);
    }
  }
  // The codec we send is the one negotiated by our order (call_video.dart); without our video,
  // the one we receive.
  out.videoCodec ??= inVideo;
  return out;
}

/// At most this many readings are kept; then every other one.
const _maxSamples = 2000;

/// Collects the readings of one call and turns them into its summary.
class CallDiagnostics {
  final _rtt = <double>[];
  final _jitter = <double>[];
  final _loss = <double>[];
  final _outLoss = <double>[];
  double _lost = 0;
  double _received = 0;
  double _freezes = 0;
  double _freezeSeconds = 0;
  bool? _relayed;
  String? _audioCodec;
  String? _videoCodec;
  int _count = 0;
  String? _localCandidate;
  String? _remoteCandidate;
  String? _relayProtocol;
  CallRole? _role;
  int? _startAt;
  int? _answerAt;
  int? _ringMs;
  int? _setupMs;
  int? _iceMs;
  bool _down = false;
  int _reconnects = 0;
  String? _net;
  bool _netChanged = false;
  int? _iceFetchMs;
  int? _mediaMs;
  int? _firstCandMs;
  int? _iceUpMs;
  int _videoReadings = 0;
  int _byCpu = 0;
  int _byNet = 0;
  double _concealed = 0;
  double _samples = 0;
  String? _encoder;
  String? _decoder;
  CallPicture? _sent;
  CallPicture? _got;

  /// How long the call waited for the list of servers, and for the microphone and camera (ms).
  void waitedForServers(int ms) => _iceFetchMs ??= _clampMs(ms);
  void waitedForMedia(int ms) => _mediaMs ??= _clampMs(ms);

  /// Our first candidate came at [at]. The first only, like the next one.
  void candidate(int at) => _firstCandMs ??= _sinceStart(at);

  /// A network path to the peer was up at [at] (the media's keys come after it).
  void iceUp(int at) => _iceUpMs ??= _sinceStart(at);

  int? _sinceStart(int at) => _startAt == null ? null : _clampMs(at - _startAt!);

  /// The call starts on this side at [at] (ms): placed (caller) or answer tapped (callee).
  void started(CallRole role, int at) {
    _role ??= role;
    _startAt ??= at;
  }

  /// The answer at [at]: the peer's arrived (caller) or ours was sent (callee). The first only.
  void answered(int at) {
    if (_answerAt != null) return;
    _answerAt = at;
    final start = _startAt;
    if (_role == CallRole.caller && start != null) _ringMs = _clampMs(at - start);
  }

  /// The connection is up at [at]; after it was lost, it came back.
  void connected(int at) {
    if (_setupMs == null) {
      final start = _startAt;
      final answer = _answerAt;
      if (start != null) _setupMs = _clampMs(at - start);
      if (answer != null) _iceMs = _clampMs(at - answer);
      // Seen up without a start (should not happen): counted as up, with no times.
      _setupMs ??= -1;
    } else if (_down) {
      if (_reconnects < kCallStatsMaxReconnects) _reconnects++;
    }
    _down = false;
  }

  /// The connection went down (it may come back).
  void disconnected() {
    if (_setupMs != null) _down = true;
  }

  /// The phone's network now (one of [kCallNetworkTypes]; anything else is ignored).
  void network(String? kind) {
    final k = _oneOf(kind, kCallNetworkTypes);
    if (k == null) return;
    if (_net != null && _net != k) _netChanged = true;
    _net = k;
  }

  static int _clampMs(int ms) => ms.clamp(0, kCallStatsMaxMs);

  void add(CallStatsReading r) {
    _count++;
    if (r.rtt != null) _rtt.add(r.rtt! * 1000);
    if (r.jitter != null) _jitter.add(r.jitter! * 1000);
    final dLost = (r.lost - _lost).clamp(0, double.infinity);
    final dRecv = (r.received - _received).clamp(0, double.infinity);
    _lost = r.lost;
    _received = r.received;
    if (dLost + dRecv > 0) _loss.add(dLost / (dLost + dRecv) * 100);
    // Cumulative counters: a restarted connection may start them over, keep the largest.
    if (r.freezes > _freezes) _freezes = r.freezes;
    if (r.freezeSeconds > _freezeSeconds) _freezeSeconds = r.freezeSeconds;
    if (r.concealed > _concealed) _concealed = r.concealed;
    if (r.samples > _samples) _samples = r.samples;
    if (r.outLoss != null) _outLoss.add((r.outLoss! * 100).clamp(0, 100));
    if (r.limitedBy != null) {
      _videoReadings++;
      if (r.limitedBy == 'cpu') _byCpu++;
      if (r.limitedBy == 'bandwidth') _byNet++;
    }
    _encoder = r.encoder ?? _encoder;
    _decoder = r.decoder ?? _decoder;
    _sent = r.sent ?? _sent;
    _got = r.got ?? _got;
    if (r.relayed != null) _relayed = r.relayed! || _relayed == true;
    _audioCodec = r.audioCodec ?? _audioCodec;
    _videoCodec = r.videoCodec ?? _videoCodec;
    if (r.localCandidate != null || r.remoteCandidate != null) {
      _localCandidate = r.localCandidate;
      _remoteCandidate = r.remoteCandidate;
      _relayProtocol = r.relayProtocol;
    }
    for (final list in [_rtt, _jitter, _loss, _outLoss]) {
      if (list.length > _maxSamples) {
        final kept = [for (var i = 0; i < list.length; i += 2) list[i]];
        list
          ..clear()
          ..addAll(kept);
      }
    }
  }

  /// The summary, as the rating sends it (`stats`, see server-rs/src/api/calls.rs CallStats).
  /// [video]: how the video we sent was adapted (call_video.dart VideoAdapter); [device]: the
  /// phone's model and system. The fields after `samples` (layout 2) and those after `os`
  /// (layout 3) are there only when known; the core takes out what the server does not know.
  Map<String, Object?> summary(int connectedMs, CallEnd end, [VideoAdaptation? video, CallDevice? device]) {
    final relay = _localCandidate == 'relay' || _remoteCandidate == 'relay';
    final setup = _setupMs;
    final model = callStatsLabel(device?.model, 64);
    final os = callStatsLabel(device?.os, 32);
    return {
      'v': 3,
      'duration_s': (connectedMs < 0 ? 0 : connectedMs) ~/ 1000,
      'rtt_p50': _round(callPercentile(_rtt, 0.5)),
      'rtt_p90': _round(callPercentile(_rtt, 0.9)),
      'jitter_p50': _round(callPercentile(_jitter, 0.5), 1),
      'jitter_p90': _round(callPercentile(_jitter, 0.9), 1),
      'loss_p50': _round(callPercentile(_loss, 0.5), 2),
      'loss_p90': _round(callPercentile(_loss, 0.9), 2),
      'freezes': _freezes.round(),
      'freeze_s': _round(_freezeSeconds, 1),
      'relayed': _relayed,
      'audio_codec': _audioCodec,
      'video_codec': _videoCodec,
      'video_down': video?.downs ?? 0,
      'video_step_max': video?.deepest ?? 0,
      'video_reduced_s': ((video?.reducedMs ?? 0) / 1000).round(),
      'end': end.name,
      'samples': _count,
      if (_role != null) 'role': _role!.name,
      if (setup != null && setup >= 0) 'setup_ms': setup,
      if (_ringMs != null) 'ring_ms': _ringMs,
      if (_iceMs != null) 'ice_ms': _iceMs,
      if (setup != null) 'reconnects': _reconnects,
      if (_localCandidate != null || _remoteCandidate != null) 'path': relay ? 'relay' : 'direct',
      if (_localCandidate == 'relay' && _relayProtocol != null) 'relay_proto': _relayProtocol,
      if (_localCandidate != null) 'local_cand': _localCandidate,
      if (_remoteCandidate != null) 'remote_cand': _remoteCandidate,
      if (_net != null) 'net': _net,
      if (_net != null) 'net_changed': _netChanged,
      'device': ?model,
      'os': ?os,
      'ice_fetch_ms': ?_iceFetchMs,
      'media_ms': ?_mediaMs,
      'first_cand_ms': ?_firstCandMs,
      if (_answerAt != null) 'answer_ms': ?_sinceStart(_answerAt!),
      'ice_up_ms': ?_iceUpMs,
      if (_videoReadings > 0) 'limited_cpu': _round(_byCpu / _videoReadings * 100),
      if (_videoReadings > 0) 'limited_net': _round(_byNet / _videoReadings * 100),
      'encoder': ?_encoder,
      'decoder': ?_decoder,
      ..._pictureFields('sent', _sent),
      ..._pictureFields('recv', _got),
      if (_samples > 0) 'concealed': _round((_concealed / _samples * 100).clamp(0, 100).toDouble(), 2),
      if (_outLoss.isNotEmpty) 'loss_out_p50': _round(callPercentile(_outLoss, 0.5), 2),
      if (_outLoss.isNotEmpty) 'loss_out_p90': _round(callPercentile(_outLoss, 0.9), 2),
    };
  }

  static Map<String, Object?> _pictureFields(String side, CallPicture? p) => p == null
      ? const {}
      : {
          if (p.fps != null) '${side}_fps': _round(p.fps!.clamp(0, 1000).toDouble()),
          '${side}_w': p.width.clamp(0, 16384).toDouble(),
          '${side}_h': p.height.clamp(0, 16384).toDouble(),
        };
}
