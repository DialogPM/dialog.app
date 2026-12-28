// Rings spreading from the avatar of the one-to-one call screen while we speak: the microphone
// hears us (port of app/src/features/calls/VoiceWaves.tsx). Only the rings are repainted, and
// frames are asked for only while there is something to draw.

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/scheduler.dart';

import '../../util/voice_rings.dart';

/// Draws the rings behind [child], a round avatar.
class VoiceWaves extends StatefulWidget {
  const VoiceWaves({super.key, required this.active, required this.color, required this.level, required this.child});

  /// Connected and not muted; otherwise nothing is measured or drawn.
  final bool active;
  final Color color;

  /// The microphone's level right now (0..1), null when unknown.
  final Future<double?> Function() level;
  final Widget child;

  static const pollEvery = Duration(milliseconds: 100);

  @override
  State<VoiceWaves> createState() => _VoiceWavesState();
}

class _VoiceWavesState extends State<VoiceWaves> with SingleTickerProviderStateMixin, WidgetsBindingObserver {
  final _frame = _WavesFrame();
  late final Ticker _ticker = createTicker(_onTick);
  Timer? _poll;
  bool _asking = false;
  bool _still = false;
  double _level = 0;
  Duration _last = Duration.zero;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    _sync();
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    _still = MediaQuery.disableAnimationsOf(context);
  }

  @override
  void didUpdateWidget(VoiceWaves old) {
    super.didUpdateWidget(old);
    if (old.active != widget.active) _sync();
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) => _sync();

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    _poll?.cancel();
    _ticker.dispose();
    _frame.dispose();
    super.dispose();
  }

  /// On screen (inactive: still visible, e.g. under the notification shade).
  static bool get _visible => switch (WidgetsBinding.instance.lifecycleState) {
        null || AppLifecycleState.resumed || AppLifecycleState.inactive => true,
        _ => false,
      };

  void _sync() {
    if (widget.active && _visible) {
      _poll ??= Timer.periodic(VoiceWaves.pollEvery, (_) => unawaited(_ask()));
      return;
    }
    _poll?.cancel();
    _poll = null;
    _level = 0;
    _ticker.stop();
    _frame.clear();
  }

  Future<void> _ask() async {
    // A slow answer: the next question waits for it.
    if (_asking) return;
    _asking = true;
    double? level;
    try {
      level = await widget.level();
    } catch (_) {
      // Unknown: silence.
    } finally {
      _asking = false;
    }
    if (!mounted || _poll == null) return;
    _level = level ?? 0;
    if (!_ticker.isActive && strengthOf(_level) > 0) {
      _last = Duration.zero;
      unawaited(_ticker.start());
    }
  }

  void _onTick(Duration elapsed) {
    final dt = (elapsed - _last).inMicroseconds / 1000;
    _last = elapsed;
    _frame.step(_level, dt, still: _still);
    // Silence: no more frames until the voice is back. (The first tick has no duration yet: no
    // rings, although the voice is there.)
    if (_frame.rings.isEmpty && strengthOf(_level) == 0) _ticker.stop();
  }

  @override
  Widget build(BuildContext context) {
    return Stack(clipBehavior: Clip.none, alignment: Alignment.center, children: [
      Positioned.fill(
        child: IgnorePointer(
          child: ExcludeSemantics(
            child: RepaintBoundary(child: CustomPaint(painter: _WavesPainter(_frame, widget.color))),
          ),
        ),
      ),
      widget.child,
    ]);
  }
}

/// What is drawn now; tells the painter, not the widgets.
class _WavesFrame extends ChangeNotifier {
  final _waves = VoiceRings();
  List<Ring> rings = const [];

  void step(double level, double dt, {required bool still}) {
    _waves.step(level, dt);
    rings = still ? _waves.still() : _waves.rings();
    notifyListeners();
  }

  void clear() {
    _waves.clear();
    if (rings.isEmpty) return;
    rings = const [];
    notifyListeners();
  }
}

class _WavesPainter extends CustomPainter {
  _WavesPainter(this.frame, this.color) : super(repaint: frame);
  final _WavesFrame frame;
  final Color color;

  @override
  void paint(Canvas canvas, Size size) {
    final center = size.center(Offset.zero);
    for (final r in frame.rings) {
      final radius = size.shortestSide / 2 * r.scale;
      canvas.drawCircle(center, radius, Paint()..color = color.withValues(alpha: r.opacity * 0.3));
      canvas.drawCircle(
        center,
        radius,
        Paint()
          ..style = PaintingStyle.stroke
          ..strokeWidth = 1.5
          ..color = color.withValues(alpha: r.opacity),
      );
    }
  }

  @override
  bool shouldRepaint(_WavesPainter old) => old.color != color || old.frame != frame;
}
