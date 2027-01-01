// Video in calls (port of app/src/lib/callVideo.ts, 1:1 and group calls):
// - videoCodecOrder / preferVideoCodecs: which video codecs we offer and answer, best first.
//   VP9 (profile 0) where the chip encodes it (about a third less bitrate than VP8 for the same
//   picture; made by the processor it is slow and hot on a phone), then H.264 (on a phone it is encoded in hardware: MediaCodec / VideoToolbox,
//   cheap on the battery), then VP8 (every WebRTC stack has it). Each side orders its own offer
//   or answer this way, so the codec in use is the best one both have. AV1 is left out (few
//   phones decode it in hardware and its software encoder costs several times VP9's processor
//   time for the whole call), as are H.265 and the other VP9 profiles (and the description
//   stays smaller: under 16 KB, call_checks.dart).
// - vp9OnThisPhone: whether that is so here. Where it is not, VP9 is neither offered nor
//   accepted: the side that answers sends with the codec the other one put first, so a VP9 kept
//   at the end of our list could still become the one we encode. Everyone has H.264 or VP8.
// - videoCodecDenylist: encoders known to misbehave on some phones, left out the same way.
// - useVideoRules: what the server's operator has phones of this model leave out, on top of the
//   above (core/call_rules.dart).
// - cameraConstraints: a phone short of memory opens its camera smaller (captureStep).
// - VideoAdapter: steps the camera down (resolution, frame rate) while the connection is weak,
//   before it is stopped (state/calls.dart), or while the processor cannot keep up, and back up
//   with hysteresis; a shared screen keeps its resolution and loses frames instead.

import 'dart:io' show Platform;
import 'dart:math' show max;

import 'package:flutter/foundation.dart';
import 'package:flutter_webrtc/flutter_webrtc.dart';

import '../core/call_rules.dart';
import '../services/device_class.dart' show hardwareVp9Encoder, lowMemoryDevice, phoneModel, weakestDevice;
import '../services/network_type.dart';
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
  CodecDenyRule('vp9', VideoPlatform.android, maxProcessors: 4, reason: 'low-end Android chips: VP9 too slow, video lags and the phone heats up'),
];

/// iPhones and iPads encode VP9 with the processor: only the ones fast enough for it, by the
/// machine's identifier ("iPhone12,1": A13 and later). Any other name: no.
bool appleVp9(String? model) {
  final m = RegExp(r'^(iPhone|iPad)(\d+),\d+$').firstMatch(model ?? '');
  return m != null && int.parse(m[2]!) >= 12;
}

({bool noVp9, int step}) _rule = (noVp9: false, step: 0);

/// Takes the server's rules for this phone. As a call starts, not during one: the camera is open
/// at a step that the encoder counts from.
void useVideoRules(CallRules rules) => _rule = rules.videoFor(phoneModel);

Future<bool> vp9OnThisPhone(VideoPlatform platform) async => !_rule.noVp9 && switch (platform) {
      VideoPlatform.android => await hardwareVp9Encoder(),
      VideoPlatform.apple => appleVp9((await NetworkType.device()).model),
      _ => true,
    };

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

int? _rank(RTCRtpCodecCapability c, VideoPlatform platform, int processors, bool vp9) {
  final name = c.mimeType.replaceFirst(RegExp(r'^video/', caseSensitive: false), '').toLowerCase();
  if (_helpers.contains(name)) return 10;
  if (codecDenied(name, platform, processors)) return null;
  switch (name) {
    case 'vp9':
      if (!vp9) return null;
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

/// The codecs in our order (stable within a rank). [vp9]: see [vp9OnThisPhone]. Never without a picture codec: if
/// everything would be left out, the list as given.
List<RTCRtpCodecCapability> videoCodecOrder(List<RTCRtpCodecCapability> codecs, VideoPlatform platform, int processors, {required bool vp9}) {
  final ranked = <(RTCRtpCodecCapability, int, int)>[];
  for (var i = 0; i < codecs.length; i++) {
    final r = _rank(codecs[i], platform, processors, vp9);
    if (r != null) ranked.add((codecs[i], i, r));
  }
  if (!ranked.any((x) => x.$3 < 10)) return codecs;
  ranked.sort((a, b) => a.$3 != b.$3 ? a.$3 - b.$3 : a.$2 - b.$2);
  return [for (final x in ranked) x.$1];
}

/// Our order, and whether it was made without VP9 because of [_rule].
(bool, List<RTCRtpCodecCapability>)? _order;

/// Sets our codec order on every video section of [pc]. Call before createOffer, and before
/// createAnswer (after setRemoteDescription, when the sections exist).
Future<void> preferVideoCodecs(RTCPeerConnection pc) async {
  try {
    final platform = currentVideoPlatform();
    final without = _rule.noVp9;
    if (_order == null || _order!.$1 != without) {
      final codecs = (await getRtpReceiverCapabilities('video')).codecs ?? const [];
      _order = (without, videoCodecOrder(codecs, platform, Platform.numberOfProcessors, vp9: await vp9OnThisPhone(platform)));
    }
    final order = _order!.$2;
    if (order.isEmpty) return;
    for (final t in await pc.getTransceivers()) {
      if (t.receiver.track?.kind != 'video') continue;
      await t.setCodecPreferences(order);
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

/// The step this device's camera is opened at: 720p30, on a phone short of memory 480p24, on the
/// weakest 360p15, and never above what the server's rules leave its model. The steps above it do
/// not exist there.
int get captureStep => max(_rule.step, weakestDevice ? 2 : (lowMemoryDevice ? 1 : 0));

const _captureSizes = [('1280', '720', '30'), ('854', '480', '24'), ('640', '360', '15')];

/// The camera as getUserMedia is asked for it.
Map<String, Object> cameraConstraints([int? step]) {
  final (width, height, fps) = _captureSizes[step ?? captureStep];
  return {
    'facingMode': 'user',
    'mandatory': {'minWidth': width, 'minHeight': height, 'minFrameRate': fps},
    'optional': const <Object>[],
  };
}

/// How the camera's or the screen's sender is set at [step]. The camera's picture is already
/// smaller by [capture]'s step; a screen is captured whole on every device.
({double scale, int fps}) videoEncoding(int step, {required bool screen, int? capture}) {
  final base = capture ?? captureStep;
  final i = step.clamp(0, cameraSteps.length - 1);
  if (screen) return (scale: 1, fps: screenFps[i > base ? i - base : 0]);
  return (scale: i > base ? cameraSteps[i].scale / cameraSteps[base].scale : 1, fps: cameraSteps[i > base ? i : base].fps);
}

/// The step of the video we send, from the quality readings (one every 2 s): down one step at
/// once on a bad reading, after two in a row when weak or when the bandwidth is under what the
/// step needs; up one step only after [upMs] of good readings with room for the step above,
/// and never within [holdMs] of the last step down. Never above what "use less data for calls"
/// / the relay leave for video (the floor: a setting, not counted as reduced), nor above the
/// step the camera was opened at.
///
/// Apart from that, the processor: down one step after [cpuReadings] readings in a row in which
/// it held the encoder back (never to the last step: the engine makes the picture smaller by
/// itself too), up one after [cpuUpMs] without any. When a step up brings it back within that
/// time, the next one waits twice as long, up to [cpuUpMaxMs].
class VideoAdapter implements VideoAdaptation {
  static const upMs = 10000;
  static const holdMs = 15000;
  static const cpuReadings = 3;
  static const cpuUpMs = 30000;
  static const cpuUpMaxMs = 240000;
  static final last = cameraSteps.length - 1;

  VideoAdapter({int? capture}) : base = capture ?? captureStep;

  /// The step the camera is opened at.
  final int base;

  /// Step from the connection (0: full quality) and from the bandwidth cap.
  int net = 0;
  int floor = 0;
  /// Step from the processor.
  int cpu = 0;
  int _cpuHigh = 0;
  int _cpuWait = cpuUpMs;
  int? _cpuFreeSince;
  int? _cpuUpAt;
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

  int get step => [base, net, floor, cpu].reduce((a, b) => a > b ? a : b);

  /// Reduced because of the connection (the notice shows).
  bool get reduced => net > floor && net > base;

  /// Nothing lower to step down to: next is stopping the camera.
  bool get atBottom => step >= last;

  /// We send no video now: the time until it is back does not count as reduced.
  void idle() {
    _lastAt = null;
    _weak = 0;
    _goodSince = null;
    _cpuHigh = 0;
    _cpuFreeSince = null;
  }

  void _updateCpu(bool limited, int now) {
    if (limited) {
      _cpuFreeSince = null;
      if (++_cpuHigh < cpuReadings) return;
      _cpuHigh = 0;
      if (step >= last - 1) return;
      final again = _cpuUpAt != null && now - _cpuUpAt! < _cpuWait;
      _cpuWait = again ? (_cpuWait * 2).clamp(cpuUpMs, cpuUpMaxMs) : cpuUpMs;
      _cpuUpAt = null;
      cpu = step + 1;
      return;
    }
    _cpuHigh = 0;
    if (cpu == 0) return;
    _cpuFreeSince ??= now;
    if (now - _cpuFreeSince! < _cpuWait) return;
    // A step the camera does not have is no step up.
    cpu = cpu - 1 > base ? cpu - 1 : 0;
    _cpuUpAt = now;
    _cpuFreeSince = now;
  }

  /// One reading. [budget]: bits/s the caps leave for this video sender; [cpuLimited]: the
  /// processor held the encoder back. Returns the step.
  int update(QualityLevel level, double? outBitrate, int budget, {bool cpuLimited = false, int? nowMs}) {
    final now = nowMs ?? DateTime.now().millisecondsSinceEpoch;
    if (_lastAt != null && reduced) reducedMs += now - _lastAt! > 0 ? now - _lastAt! : 0;
    _lastAt = now;
    floor = cameraSteps.indexWhere((s) => s.need <= budget);
    if (floor < 0) floor = last;
    _updateCpu(cpuLimited, now);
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
        net = net - 1 > base ? net - 1 : 0;
        _goodSince = now;
      }
    } else {
      _goodSince = null;
    }
    return step;
  }
}
