// Call quality on bad networks (port of app/src/lib/callAudio.ts, 1:1 and group calls):
// - tuneAudioSdp: Opus in-band FEC on, and RED (RFC 2198, every packet also carries the previous
//   one) preferred when both sides support it, so lost packets do not cut the voice; Opus DTX
//   asked for, so the other side stops sending full-rate packets while it is silent or muted
//   (the phone's radio rests in the pauses; the listener hears comfort noise); 60 ms packets (fewer
//   headers on the wire, up to 120 ms where the stack allows it), at most 32 kbps, and constant
//   bitrate, so the size of the packets does not follow the speech;
// - prioritizeAudio: the voice gets the bandwidth first, video degrades before it; with caps it
//   also sets the senders' maxBitrate (the voice under congestion, "use less data for calls",
//   relayed calls);
// - AudioBitrate: lowers the voice toward 16 kbps while the connection is weak and restores it
//   after a few seconds of good connection;
// - QualityMeter: packet loss / round trip from getStats, for the "weak connection" notice and
//   the automatic camera stop of video calls.

import 'package:flutter/foundation.dart';
import 'package:flutter_webrtc/flutter_webrtc.dart';

import '../core/backend.dart' show LowData;
import 'call_stats.dart';
import 'call_video.dart' show videoEncoding;

/// Rewrites the audio sections of a local SDP (offer or answer) before it is applied.
String tuneAudioSdp(String sdp) {
  final eol = sdp.contains('\r\n') ? '\r\n' : '\n';
  final out = <String>[];
  var section = <String>[];
  void flush() {
    out.addAll(section.isNotEmpty && section.first.startsWith('m=audio') ? _tuneAudioSection(section) : section);
    section = <String>[];
  }

  for (final line in sdp.split(eol)) {
    if (line.startsWith('m=')) flush();
    section.add(line);
  }
  flush();
  return out.join(eol);
}

String? _payloadType(List<String> section, RegExp codec) {
  final rtpmap = RegExp(r'^a=rtpmap:(\d+) ([^/]+)/');
  for (final l in section) {
    final m = rtpmap.firstMatch(l);
    if (m != null && codec.hasMatch(m.group(2)!)) return m.group(1);
  }
  return null;
}

/// Highest Opus bitrate we ask for and send (bits/s); the voice under congestion goes down to
/// [audioMinBitrate].
const audioMaxBitrate = 32000;
const audioMinBitrate = 16000;

/// The Opus parameters this file sets itself (the others, e.g. stereo, are kept).
final _ours = RegExp(r'^(useinbandfec|usedtx|maxaveragebitrate|cbr)=', caseSensitive: false);
const _opusParams = ['useinbandfec=1', 'usedtx=1', 'maxaveragebitrate=$audioMaxBitrate', 'cbr=1'];
final _ptime = RegExp(r'^a=(max)?ptime:');

List<String> _tuneAudioSection(List<String> section) {
  final opus = _payloadType(section, RegExp(r'^opus$', caseSensitive: false));
  if (opus == null) return section;
  // Packet time is for the whole section: our values replace any the stack wrote.
  final lines = section.where((l) => !_ptime.hasMatch(l)).toList();
  // Opus in-band forward error correction, discontinuous transmission (almost nothing while
  // silent), at most 32 kbps at a constant bitrate: what we ask the other side to send us.
  // Parameters a stack does not know are ignored by it (RFC 7587), so an older peer still talks.
  final fmtpPrefix = 'a=fmtp:$opus ';
  final fmtp = lines.indexWhere((l) => l.startsWith(fmtpPrefix));
  int at;
  if (fmtp >= 0) {
    final params = lines[fmtp]
        .substring(fmtpPrefix.length)
        .split(';')
        .where((p) => p.isNotEmpty && !_ours.hasMatch(p.trim()))
        .toList();
    lines[fmtp] = '$fmtpPrefix${[...params, ..._opusParams].join(';')}';
    at = fmtp + 1;
  } else {
    final rtpmap = lines.indexWhere((l) => l.startsWith('a=rtpmap:$opus '));
    lines.insert(rtpmap + 1, '$fmtpPrefix${['minptime=10', ..._opusParams].join(';')}');
    at = rtpmap + 2;
  }
  // 60 ms packets (a stack that cannot keeps its own packet time; up to 120 ms allowed).
  lines.insertAll(at, ['a=ptime:60', 'a=maxptime:120']);
  // RED first in the codec list: the other side then sends redundant audio to us.
  final red = _payloadType(lines, RegExp(r'^red$', caseSensitive: false));
  if (red != null) {
    final parts = lines.first.split(' ');
    final pts = parts.skip(3).where((p) => p != red);
    lines[0] = [...parts.take(3), red, ...pts].join(' ');
    if (!lines.any((l) => l.startsWith('a=fmtp:$red '))) {
      final at = lines.indexWhere((l) => l.startsWith('a=rtpmap:$red '));
      lines.insert(at + 1, 'a=fmtp:$red $opus/$opus');
    }
  }
  return lines;
}

/// A local description with tuned audio (use it for setLocalDescription and the signal).
RTCSessionDescription tuned(RTCSessionDescription d) => RTCSessionDescription(d.sdp == null ? null : tuneAudioSdp(d.sdp!), d.type);

/// Bitrate limits of one peer connection (bits/s): the voice, and everything we send together.
@immutable
class SenderCaps {
  const SenderCaps({required this.audio, required this.total});
  final int audio;
  final int total;
}

/// What one peer may get from us in all (bits/s): little with "use less data", less through
/// the relay (it carries everyone's calls), otherwise enough for good video.
const peerLowBitrate = 300000;
const peerRelayBitrate = 1000000;
const peerNormalBitrate = 2000000;

/// The total cap for one peer. [cellular]: this phone is on mobile data now.
int peerBitrateCap(LowData lowData, {required bool cellular, required bool relayed}) {
  if (lowData == LowData.always || (lowData == LowData.mobile && cellular)) return peerLowBitrate;
  return relayed ? peerRelayBitrate : peerNormalBitrate;
}

/// maxBitrate of every sender: the voice gets its share first, the video senders (camera,
/// screen) split the rest.
List<int> senderBitrates(List<String> kinds, SenderCaps caps) {
  final audio = caps.audio < caps.total ? caps.audio : caps.total;
  final videos = kinds.where((k) => k == 'video').length;
  final audios = kinds.where((k) => k == 'audio').length;
  var video = videos == 0 ? 0 : (caps.total - audio * audios) ~/ videos;
  if (videos > 0 && video < 30000) video = 30000;
  return [for (final k in kinds) k == 'audio' ? audio : video];
}

/// The bitrate the caps leave for one video sender next to the voice.
int videoBudget(SenderCaps caps) => senderBitrates(const ['audio', 'video'], caps)[1];

/// Voice first: audio senders get high priority, video low (it degrades first). With [caps],
/// also the maxBitrate of each sender (see [senderBitrates]). With [videoStep], the video's
/// resolution and frame rate at that step (call_video.dart): a camera with a balanced
/// degradation (the engine trades both under congestion), a shared [screen] at full resolution
/// (fewer frames instead). Changes nothing that is already so.
Future<void> prioritizeAudio(RTCPeerConnection pc, [SenderCaps? caps, int? videoStep, bool screen = false]) async {
  try {
    final senders = [for (final s in await pc.getSenders()) if (s.track?.kind != null) s];
    final rates = caps == null ? const <int>[] : senderBitrates([for (final s in senders) s.track!.kind!], caps);
    for (var i = 0; i < senders.length; i++) {
      final sender = senders[i];
      final p = sender.parameters;
      final encodings = p.encodings;
      if (encodings == null || encodings.isEmpty) continue;
      final priority = sender.track!.kind == 'audio' ? RTCPriorityType.high : RTCPriorityType.low;
      var changed = false;
      for (final e in encodings) {
        if (e.priority != priority || e.networkPriority != priority) changed = true;
        e.priority = priority;
        e.networkPriority = priority;
        if (caps != null && e.maxBitrate != rates[i]) {
          e.maxBitrate = rates[i];
          changed = true;
        }
      }
      if (videoStep != null && sender.track!.kind == 'video') {
        final (:scale, :fps) = videoEncoding(videoStep, screen: screen);
        final degradation = screen ? RTCDegradationPreference.MAINTAIN_RESOLUTION : RTCDegradationPreference.BALANCED;
        final e = encodings.first;
        if (e.scaleResolutionDownBy != scale || e.maxFramerate != fps) changed = true;
        e.scaleResolutionDownBy = scale;
        e.maxFramerate = fps;
        if (p.degradationPreference != degradation) {
          p.degradationPreference = degradation;
          changed = true;
        }
      }
      if (changed) await sender.setParameters(p);
    }
  } catch (e) {
    debugPrint('call priority: $e');
  }
}

/// The voice's bitrate from the quality readings: down while the connection is weak (at once
/// to the minimum when it is bad), back up to the maximum only after [restoreMs] of good.
class AudioBitrate {
  static const step = 4000;
  static const restoreMs = 6000;
  int bitrate = audioMaxBitrate;
  int? _goodSince;

  /// One reading (at [nowMs], default now); returns the bitrate to send the voice with.
  int update(QualityLevel level, [int? nowMs]) {
    final now = nowMs ?? DateTime.now().millisecondsSinceEpoch;
    switch (level) {
      case QualityLevel.bad:
        bitrate = audioMinBitrate;
        _goodSince = null;
      case QualityLevel.poor:
        bitrate = bitrate - step < audioMinBitrate ? audioMinBitrate : bitrate - step;
        _goodSince = null;
      case QualityLevel.good:
        if (bitrate < audioMaxBitrate) {
          _goodSince ??= now;
          if (now - _goodSince! >= restoreMs) {
            bitrate = audioMaxBitrate;
            _goodSince = null;
          }
        }
    }
    return bitrate;
  }
}

enum QualityLevel { good, poor, bad }

/// Whose connection looks weak: ours (what we send is lost), the peer's, or unknown.
enum QualityWho { me, peer }

@immutable
class Quality {
  const Quality(this.level, this.who, this.outBitrate, {this.relayed = false, this.cpuLimited = false});
  final QualityLevel level;
  final QualityWho? who;

  /// Estimated bandwidth we can send with (bits/s), when known.
  final double? outBitrate;

  /// The connection in use goes through a TURN relay (either end).
  final bool relayed;

  /// The processor holds back the video we send.
  final bool cpuLimited;
}

QualityLevel classifyQuality(double loss, double? rtt) {
  final r = rtt ?? 0;
  if (loss > 0.1 || r > 0.7) return QualityLevel.bad;
  if (loss > 0.03 || r > 0.4) return QualityLevel.poor;
  return QualityLevel.good;
}

/// Below this sending bandwidth a video call stops our camera, so the voice stays clear.
const videoMinBitrate = 120000.0;

double? _num(Object? v) => v is num ? v.toDouble() : (v is String ? double.tryParse(v) : null);

/// Turns successive getStats() samples into a smoothed quality reading.
class QualityMeter {
  double _lost = 0;
  double _received = 0;
  QualityLevel _pending = QualityLevel.good;
  int _pendingCount = 0;
  QualityLevel _level = QualityLevel.good;

  /// [diag]: also gets the reading (the call's statistics, state/call_stats.dart).
  Future<Quality> sample(RTCPeerConnection pc, {CallDiagnostics? diag}) async {
    final stats = await pc.getStats();
    diag?.add(readCallStats([for (final r in stats) (type: r.type, id: r.id, values: r.values)]));
    var lost = 0.0;
    var received = 0.0;
    var outLoss = 0.0;
    double? rtt;
    double? outBitrate;
    String? pairId;
    final relayIds = <String>{};
    var pairEnds = <Object?>[];
    var cpuLimited = false;
    for (final r in stats) {
      if (r.type == 'transport' && r.values['selectedCandidatePairId'] is String) pairId = r.values['selectedCandidatePairId'] as String;
      if ((r.type == 'local-candidate' || r.type == 'remote-candidate') && r.values['candidateType'] == 'relay') relayIds.add(r.id);
    }
    for (final r in stats) {
      final v = r.values;
      final kind = v['kind'] ?? v['mediaType'];
      if (r.type == 'inbound-rtp' && kind == 'audio') {
        lost += _num(v['packetsLost']) ?? 0;
        received += _num(v['packetsReceived']) ?? 0;
      } else if (r.type == 'remote-inbound-rtp' && kind == 'audio') {
        final f = _num(v['fractionLost']) ?? 0;
        if (f > outLoss) outLoss = f;
        rtt = _num(v['roundTripTime']) ?? rtt;
      } else if (r.type == 'outbound-rtp' && kind == 'video') {
        if (v['qualityLimitationReason'] == 'cpu') cpuLimited = true;
      } else if (r.type == 'candidate-pair' && (r.id == pairId || (pairId == null && v['nominated'] == true && v['state'] == 'succeeded'))) {
        rtt = _num(v['currentRoundTripTime']) ?? rtt;
        outBitrate = _num(v['availableOutgoingBitrate']) ?? outBitrate;
        pairEnds = [v['localCandidateId'], v['remoteCandidateId']];
      }
    }
    final dLost = (lost - _lost).clamp(0, double.infinity);
    final dRecv = (received - _received).clamp(0, double.infinity);
    _lost = lost;
    _received = received;
    final inLoss = dLost + dRecv > 0 ? dLost / (dLost + dRecv) : 0.0;
    final raw = classifyQuality(inLoss > outLoss ? inLoss.toDouble() : outLoss, rtt);
    // Two samples in a row before the shown level changes (no flicker).
    if (raw == _pending) {
      _pendingCount++;
    } else {
      _pending = raw;
      _pendingCount = 1;
    }
    if (_pendingCount >= 2) _level = raw;
    QualityWho? who;
    if (outLoss > 0.03 && outLoss >= inLoss * 1.5) {
      who = QualityWho.me;
    } else if (inLoss > 0.03) {
      who = QualityWho.peer;
    }
    return Quality(_level, who, outBitrate, relayed: pairEnds.any(relayIds.contains), cpuLimited: cpuLimited);
  }
}
