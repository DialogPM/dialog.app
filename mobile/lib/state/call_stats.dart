// Call statistics: a compact summary of how the connection of a one-to-one call was, built
// from the getStats() readings the quality meter takes (state/call_audio.dart) and from the
// moments of the call's setup (state/calls.dart). Held in memory only; sent only when
// "Include technical call statistics" is ticked in the rating of the call. No identifier and
// no address is ever part of it: numbers, the codecs' names, how long the call took to
// connect, the types of the connection's ends (never their addresses), the type of network,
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
    } else if (r.type == 'inbound-rtp' && kind == 'video') {
      out.freezes += _num(v['freezeCount']) ?? 0;
      out.freezeSeconds += _num(v['totalFreezesDuration']) ?? 0;
      inVideo ??= callCodecName(codecs[v['codecId']]);
    } else if (r.type == 'outbound-rtp' && kind == 'video') {
      out.videoCodec ??= callCodecName(codecs[v['codecId']]);
    } else if (r.type == 'remote-inbound-rtp' && kind == 'audio' && out.rtt == null) {
      out.rtt = _num(v['roundTripTime']);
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
    if (r.relayed != null) _relayed = r.relayed! || _relayed == true;
    _audioCodec = r.audioCodec ?? _audioCodec;
    _videoCodec = r.videoCodec ?? _videoCodec;
    if (r.localCandidate != null || r.remoteCandidate != null) {
      _localCandidate = r.localCandidate;
      _remoteCandidate = r.remoteCandidate;
      _relayProtocol = r.relayProtocol;
    }
    for (final list in [_rtt, _jitter, _loss]) {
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
  /// phone's model and system. Layout 2: the fields after `samples` are there only when known
  /// (the core falls back to layout 1 for an older server).
  Map<String, Object?> summary(int connectedMs, CallEnd end, [VideoAdaptation? video, CallDevice? device]) {
    final relay = _localCandidate == 'relay' || _remoteCandidate == 'relay';
    final setup = _setupMs;
    final model = callStatsLabel(device?.model, 64);
    final os = callStatsLabel(device?.os, 32);
    return {
      'v': 2,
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
    };
  }
}
