// Video in calls (port of app/src/lib/callVideo.ts, 1:1 and group calls):
// - videoCodecOrder / preferVideoCodecs: which video codecs we offer and answer, best first.
//   VP9 (profile 0) when both sides have it (about a third less bitrate than VP8 for the same
//   picture), then H.264 (on a phone it is encoded in hardware: MediaCodec / VideoToolbox,
//   cheap on the battery), then VP8 (every WebRTC stack has it). Each side orders its own offer
//   or answer this way, so the codec in use is the best one both have. AV1 is left out (few
//   phones decode it in hardware and its software encoder costs several times VP9's processor
//   time for the whole call), as are H.265 and the other VP9 profiles (and the description
//   stays smaller: under 16 KB, call_checks.dart).
// - videoCodecDenylist: encoders known to misbehave on some phones (e.g. VP9 on low-end
//   Android chips): such a phone neither offers nor accepts that codec.
// - VideoAdapter: steps the camera down (resolution, frame rate) while the connection is weak,
//   before it is stopped (state/calls.dart), and back up with hysteresis; a shared screen keeps
//   its resolution and loses frames instead.

import 'dart:io' show Platform;

import 'package:flutter/foundation.dart';
import 'package:flutter_webrtc/flutter_webrtc.dart';

import 'call_audio.dart' show QualityLevel;
import 'call_stats.dart' show VideoAdaptation;

enum VideoPlatform { apple, android, windows, linux, other }

/// The platform this app runs on.
VideoPlatform currentVideoPlatform() {
  if (kIsWeb) return VideoPlatform.other;
  if (Platform.isAndroid) return VideoPlatform.android;
  if (Platform.isIOS || Platform.isMacOS) return VideoPlatform.apple;
  if (Platform.isWindows) return VideoPlatform.windows;
  if (Platform.isLinux) return VideoPlatform.linux;
  return VideoPlatform.other;
}

/// An encoder not to use: the codec (lower case), on which platform, optionally only on devices
/// with at most [maxProcessors] cores (the low-end chips), and why.
@immutable
class CodecDenyRule {
  const CodecDenyRule(this.codec, this.platform, {this.maxProcessors, required this.reason});
  final String codec;
  final VideoPlatform platform;
  final int? maxProcessors;
  final String reason;
}

/// Known-bad video encoders. Add a line when a device class turns out to fail with a codec.
const videoCodecDenylist = [
  CodecDenyRule('vp9', VideoPlatform.android, maxProcessors: 4, reason: 'low-end Android chips: software VP9 encoder too slow, video lags and the phone heats up'),
];

bool codecDenied(String codec, VideoPlatform platform, int processors, [List<CodecDenyRule> rules = videoCodecDenylist]) =>
    rules.any((r) => r.codec == codec && r.platform == platform && (r.maxProcessors == null || processors <= r.maxProcessors!));

/// H.264 in hardware is all but certain here.
bool hardwareH264(VideoPlatform platform) => platform == VideoPlatform.apple || platform == VideoPlatform.android;

String? _fmtp(String? line, String key) {
  for (final p in (line ?? '').split(';')) {
    final kv = p.trim().split('=');
    if (kv.first.toLowerCase() == key) return kv.length > 1 ? kv[1] : '';
  }
  return null;
}

const _helpers = ['rtx', 'red', 'ulpfec', 'flexfec-03'];

int? _rank(RTCRtpCodecCapability c, VideoPlatform platform, int processors) {
  final name = c.mimeType.replaceFirst(RegExp(r'^video/', caseSensitive: false), '').toLowerCase();
  if (_helpers.contains(name)) return 10;
  if (codecDenied(name, platform, processors)) return null;
  switch (name) {
    case 'vp9':
      final profile = _fmtp(c.sdpFmtpLine, 'profile-id');
      return profile == null || profile == '0' ? 0 : null;
    case 'h264':
      // Packetization mode 1 only (mode 0 cannot carry a large frame in pieces).
      if (_fmtp(c.sdpFmtpLine, 'packetization-mode') != '1') return null;
      return hardwareH264(platform) ? 1 : 3;
    case 'vp8':
      return 2;
    default:
      return null;
  }
}

/// The codecs in our order (stable within a rank). Never without a picture codec: if
/// everything would be left out, the list as given.
List<RTCRtpCodecCapability> videoCodecOrder(List<RTCRtpCodecCapability> codecs, VideoPlatform platform, int processors) {
  final ranked = <(RTCRtpCodecCapability, int, int)>[];
  for (var i = 0; i < codecs.length; i++) {
    final r = _rank(codecs[i], platform, processors);
    if (r != null) ranked.add((codecs[i], i, r));
  }
  if (!ranked.any((x) => x.$3 < 10)) return codecs;
  ranked.sort((a, b) => a.$3 != b.$3 ? a.$3 - b.$3 : a.$2 - b.$2);
  return [for (final x in ranked) x.$1];
}

List<RTCRtpCodecCapability>? _order;

/// Sets our codec order on every video section of [pc]. Call before createOffer, and before
/// createAnswer (after setRemoteDescription, when the sections exist).
Future<void> preferVideoCodecs(RTCPeerConnection pc) async {
  try {
    _order ??= videoCodecOrder((await getRtpReceiverCapabilities('video')).codecs ?? const [], currentVideoPlatform(), Platform.numberOfProcessors);
    if (_order!.isEmpty) return;
    for (final t in await pc.getTransceivers()) {
      if (t.receiver.track?.kind != 'video') continue;
      await t.setCodecPreferences(_order!);
    }
  } catch (e) {
    debugPrint('video codec preferences: $e');
  }
}

// --- adaptation -------------------------------------------------------------------------

/// One step of the camera: resolution divided by [scale], at most [fps] frames per second;
/// [need]: the sending bandwidth (bits/s) under which it is too much.
@immutable
class VideoStep {
  const VideoStep(this.scale, this.fps, this.need);
  final double scale;
  final int fps;
  final int need;
}

/// Best first; below the last step the camera is stopped (videoMinBitrate, call_audio.dart).
const cameraSteps = [
  VideoStep(1, 30, 600000),
  VideoStep(1.5, 24, 350000),
  VideoStep(2, 15, 180000),
  VideoStep(4, 10, 0),
];

/// A shared screen keeps its resolution (text must stay readable) and loses frames instead.
const screenFps = [15, 10, 5, 2];

/// The step of the video we send, from the quality readings (one every 2 s): down one step at
/// once on a bad reading, after two in a row when weak or when the bandwidth is under what the
/// step needs; up one step only after [upMs] of good readings with room for the step above,
/// and never within [holdMs] of the last step down. Never above what "use less data for calls"
/// / the relay leave for video (the floor: a setting, not counted as reduced).
class VideoAdapter implements VideoAdaptation {
  static const upMs = 10000;
  static const holdMs = 15000;
  static final last = cameraSteps.length - 1;

  /// Step from the connection (0: full quality) and from the bandwidth cap.
  int net = 0;
  int floor = 0;
  @override
  int downs = 0;
  @override
  int deepest = 0;
  @override
  int reducedMs = 0;
  int _weak = 0;
  int? _goodSince;
  int? _lastDown;
  int? _lastAt;

  int get step => net > floor ? net : floor;

  /// Reduced because of the connection (the notice shows).
  bool get reduced => net > floor;

  /// Nothing lower to step down to: next is stopping the camera.
  bool get atBottom => step >= last;

  /// We send no video now: the time until it is back does not count as reduced.
  void idle() {
    _lastAt = null;
    _weak = 0;
    _goodSince = null;
  }

  /// One reading. [budget]: bits/s the caps leave for this video sender. Returns the step.
  int update(QualityLevel level, double? outBitrate, int budget, [int? nowMs]) {
    final now = nowMs ?? DateTime.now().millisecondsSinceEpoch;
    if (_lastAt != null && reduced) reducedMs += now - _lastAt! > 0 ? now - _lastAt! : 0;
    _lastAt = now;
    floor = cameraSteps.indexWhere((s) => s.need <= budget);
    if (floor < 0) floor = last;
    final short = outBitrate != null && outBitrate < cameraSteps[step].need;
    final weak = level == QualityLevel.poor || short;
    if (level == QualityLevel.bad || (weak && ++_weak >= 2)) {
      _weak = 0;
      _goodSince = null;
      if (step < last) {
        net = step + 1;
        downs++;
        if (net > deepest) deepest = net;
        _lastDown = now;
      }
      return step;
    }
    if (!weak) _weak = 0;
    final above = cameraSteps[net > 0 ? net - 1 : 0].need * 1.25;
    if (net > 0 && level == QualityLevel.good && (outBitrate == null || outBitrate >= above)) {
      _goodSince ??= now;
      if (now - _goodSince! >= upMs && (_lastDown == null || now - _lastDown! >= holdMs)) {
        net--;
        _goodSince = now;
      }
    } else {
      _goodSince = null;
    }
    return step;
  }
}
