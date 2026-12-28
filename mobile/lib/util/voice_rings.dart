// The rings spreading from the peer's avatar while we speak in a one-to-one call: they show that
// our microphone is heard (features/calls/voice_waves.dart). Only numbers here: microphone level
// -> strength -> rings. Port of app/src/lib/voiceRings.ts; the levels differ, since WebRTC's
// statistics give a decaying peak and the desktop measures the RMS.

import 'dart:math';

/// Level (0..1) up to which nothing is drawn: room noise, breathing. The level group calls take
/// for speaking (state/group_calls.dart).
const double levelFloor = 0.04;

/// Level of a loud voice: full strength.
const double levelFull = 0.5;

/// Time constants of the smoothing (ms): up at once, down slowly (over the gaps between words).
const double attackMs = 60;
const double releaseMs = 380;

/// Weaker than this while going silent counts as silence.
const double _silent = 0.02;

/// One ring lives this long (ms); a new one leaves the avatar every third of it.
const double ringLifeMs = 2100;
const int ringCount = 3;
const double _ringGapMs = ringLifeMs / ringCount;

/// How far a ring goes beyond the avatar's edge, as a part of its size: faint / loud voice.
const double _reachMin = 0.18;
const double _reachMax = 0.62;
const double _opacityMax = 0.55;

/// The still ring shown with reduced motion.
const double stillScale = 1.14;
const double _stillOpacity = 0.4;

/// Longest step (ms): after a pause the rings go on from where they were.
const double _stepMaxMs = 100;

/// Level -> strength 0..1, on a log scale like hearing.
double strengthOf(double level) {
  if (!(level > levelFloor)) return 0;
  return min(1, log(level / levelFloor) / log(levelFull / levelFloor));
}

/// The strength [dt] ms later, on its way to [target].
double smoothStrength(double current, double target, double dt) {
  final tau = target > current ? attackMs : releaseMs;
  final next = current + (target - current) * (1 - exp(-max(0.0, dt) / tau));
  return target == 0 && next < _silent ? 0 : next;
}

/// [scale] is of the avatar's size.
typedef Ring = ({double scale, double opacity});

/// The rings over time: one leaves the avatar as soon as the voice starts, then one every
/// [_ringGapMs] while it lasts.
class VoiceRings {
  double strength = 0;
  List<({double age, double reach})> _live = const [];
  double _sinceLast = _ringGapMs;

  void clear() {
    strength = 0;
    _live = const [];
    _sinceLast = _ringGapMs;
  }

  /// [dt] ms pass with the microphone at [level].
  void step(double level, double dt) {
    final ms = dt.clamp(0.0, _stepMaxMs);
    strength = smoothStrength(strength, strengthOf(level), ms);
    if (strength == 0) return clear();
    final reach = _reachMin + (_reachMax - _reachMin) * strength;
    _live = [
      for (final r in _live)
        // A louder voice pushes a ring further; a weaker one never pulls it back.
        if (r.age + ms / ringLifeMs < 1) (age: r.age + ms / ringLifeMs, reach: max(r.reach, reach)),
    ];
    _sinceLast += ms;
    if (_sinceLast >= _ringGapMs && _live.length < ringCount) {
      _live.add((age: 0, reach: reach));
      _sinceLast = 0;
    }
  }

  /// What to draw, oldest first; empty in silence.
  List<Ring> rings() {
    final top = _opacityMax * sqrt(strength);
    return [for (final r in _live) (scale: 1 + r.age * r.reach, opacity: top * (1 - r.age))];
  }

  /// Reduced motion: one ring that stays in place and follows the voice with its opacity.
  List<Ring> still() => strength == 0 ? const [] : [(scale: stillScale, opacity: _stillOpacity * strength)];
}
