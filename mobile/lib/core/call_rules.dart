// How the server's operator wants calls to be set up, and what phones of some models leave out
// (the core's engine/call_rules.rs, part of the call settings). Whatever is missing or makes no
// sense is the app's own way, which is also what an older core or server gets.

import 'package:flutter/foundation.dart' show immutable, listEquals;

/// Whether a phone that calls itself [model] ("SM-A125F", "iPhone12,1") is meant by [pattern]: the
/// same name, or its beginning followed by `*`, in upper or lower case.
bool modelMatches(String pattern, String? model) {
  if (model == null) return false;
  final p = pattern.trim().toLowerCase();
  final m = model.trim().toLowerCase();
  return p.endsWith('*') ? m.startsWith(p.substring(0, p.length - 1)) : p == m;
}

/// What the phones of one [model] pattern may not do in video.
@immutable
class VideoModelRule {
  const VideoModelRule(this.model, {this.noVp9 = false, this.step = 0});
  final String model;
  final bool noVp9;
  /// The best step their camera is opened at (call_video.dart captureStep); 0: no limit.
  final int step;

  static const _steps = {'720': 0, '480': 1, '360': 2};

  static VideoModelRule? parse(Object? j) {
    if (j is! Map || j['model'] is! String) return null;
    return VideoModelRule(j['model'] as String, noVp9: j['no_vp9'] == true, step: _steps[j['start']] ?? 0);
  }

  @override
  bool operator ==(Object other) => other is VideoModelRule && other.model == model && other.noVp9 == noVp9 && other.step == step;

  @override
  int get hashCode => Object.hash(model, noVp9, step);
}

@immutable
class CallRules {
  const CallRules({this.prepareRinging = true, this.earlyCandidates = true, this.videoModels = const [], this.echoModels = const [], this.noCapture = true});

  /// A call that rings here gets its connection ready before it is answered (call_setup.dart).
  final bool prepareRinging;
  /// Our candidates go out while the other side rings.
  final bool earlyCandidates;
  final List<VideoModelRule> videoModels;
  /// Phones that take the echo out in software (Android).
  final List<String> echoModels;
  /// Calls without captures are offered; off, someone else's request still counts.
  final bool noCapture;

  factory CallRules.fromJson(Object? json) {
    final j = json is Map ? json : const <String, Object?>{};
    List<Object?> list(String key) => j[key] is List ? j[key] as List<Object?> : const [];
    return CallRules(
      prepareRinging: j['prepare_ringing'] != false,
      earlyCandidates: j['early_candidates'] != false,
      videoModels: [for (final e in list('video_models')) ?VideoModelRule.parse(e)],
      echoModels: [for (final e in list('echo_models')) if (e is String) e],
      noCapture: j['no_capture'] != false,
    );
  }

  /// What applies to [model]: every rule that names it, together.
  ({bool noVp9, int step}) videoFor(String? model) {
    var noVp9 = false;
    var step = 0;
    for (final r in videoModels) {
      if (!modelMatches(r.model, model)) continue;
      noVp9 = noVp9 || r.noVp9;
      if (r.step > step) step = r.step;
    }
    return (noVp9: noVp9, step: step);
  }

  bool softwareEcho(String? model) => echoModels.any((p) => modelMatches(p, model));

  @override
  bool operator ==(Object other) =>
      other is CallRules &&
      other.prepareRinging == prepareRinging &&
      other.earlyCandidates == earlyCandidates &&
      listEquals(other.videoModels, videoModels) &&
      listEquals(other.echoModels, echoModels) &&
      other.noCapture == noCapture;

  @override
  int get hashCode => Object.hash(prepareRinging, earlyCandidates, Object.hashAll(videoModels), Object.hashAll(echoModels), noCapture);
}
