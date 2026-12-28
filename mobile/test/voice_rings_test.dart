// The rings around the avatar while we speak in a call (util/voice_rings.dart,
// features/calls/voice_waves.dart).

import 'package:chatapp/features/calls/voice_waves.dart';
import 'package:chatapp/util/voice_rings.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

void _run(VoiceRings r, double level, int ms) {
  for (var t = 0; t < ms; t += 16) {
    r.step(level, 16);
  }
}

void main() {
  test('strength: nothing up to the noise floor, then growing to 1', () {
    for (final v in [0.0, levelFloor / 2, levelFloor, -1.0, double.nan]) {
      expect(strengthOf(v), 0);
    }
    expect(strengthOf(0.1), greaterThan(0));
    expect(strengthOf(0.3), greaterThan(strengthOf(0.1)));
    expect(strengthOf(levelFull), closeTo(1, 1e-9));
    expect(strengthOf(1), 1);
  });

  test('smoothing: fast up, slow down, ends at exactly 0', () {
    expect(smoothStrength(0, 1, 100), greaterThan(0.75));
    expect(smoothStrength(1, 0, 100), greaterThan(0.75));
    expect(smoothStrength(smoothStrength(0, 1, 20), 1, 20), closeTo(smoothStrength(0, 1, 40), 1e-9));
    var s = 1.0;
    for (var i = 0; i < 200; i++) {
      s = smoothStrength(s, 0, 16);
    }
    expect(s, 0);
  });

  test('rings: none in room noise, one at once with the voice, never more than three', () {
    final r = VoiceRings();
    _run(r, levelFloor * 0.9, 3000);
    expect(r.rings(), isEmpty);
    r.step(0.3, 16);
    expect(r.rings().single.scale, 1);
    for (var t = 0.0; t < ringLifeMs * 3; t += 16) {
      r.step(0.3, 16);
      expect(r.rings().length, lessThanOrEqualTo(ringCount));
    }
    expect(r.rings()[0].scale, greaterThan(r.rings()[1].scale));
    expect(r.rings()[0].opacity, lessThan(r.rings()[1].opacity));
  });

  test('rings: a louder voice goes further, a drop never pulls a ring back', () {
    final quiet = VoiceRings();
    final loud = VoiceRings();
    _run(quiet, 0.07, 500);
    _run(loud, 0.45, 500);
    expect(loud.rings()[0].scale, greaterThan(quiet.rings()[0].scale));
    expect(loud.rings()[0].opacity, greaterThan(quiet.rings()[0].opacity));
    var last = loud.rings()[0].scale;
    for (var t = 0; t < 800; t += 16) {
      loud.step(0, 16);
      expect(loud.rings()[0].scale, greaterThanOrEqualTo(last));
      last = loud.rings()[0].scale;
    }
    _run(loud, 0, 2000);
    expect(loud.rings(), isEmpty);
  });

  group('VoiceWaves', () {
    var level = 0.0;
    var asked = 0;
    Widget waves({bool active = true, bool still = false}) => MediaQuery(
          data: MediaQueryData(disableAnimations: still),
          child: Center(
            child: VoiceWaves(
              active: active,
              color: Colors.white,
              level: () async {
                asked++;
                return level;
              },
              child: const SizedBox.square(dimension: 120),
            ),
          ),
        );
    final paint = find.descendant(of: find.byType(VoiceWaves), matching: find.byType(CustomPaint));

    setUp(() {
      level = 0;
      asked = 0;
    });

    testWidgets('draws while we speak, asks for no frames in silence', (tester) async {
      await tester.pumpWidget(waves());
      await tester.pump(const Duration(milliseconds: 300));
      expect(asked, greaterThan(0));
      expect(tester.hasRunningAnimations, isFalse);
      expect(paint, paintsNothing);

      level = 0.4;
      for (var i = 0; i < 20; i++) {
        await tester.pump(const Duration(milliseconds: 50));
      }
      expect(tester.hasRunningAnimations, isTrue);
      expect(paint, paints..circle()..circle());
      // The layout is the avatar's own.
      expect(tester.getSize(find.byType(VoiceWaves)), const Size(120, 120));

      level = 0;
      for (var i = 0; i < 60; i++) {
        await tester.pump(const Duration(milliseconds: 50));
      }
      expect(tester.hasRunningAnimations, isFalse);
      expect(paint, paintsNothing);
      await tester.pumpWidget(const SizedBox());
    });

    testWidgets('muted: gone at once, and nothing is measured', (tester) async {
      level = 0.4;
      await tester.pumpWidget(waves());
      for (var i = 0; i < 10; i++) {
        await tester.pump(const Duration(milliseconds: 50));
      }
      await tester.pumpWidget(waves(active: false));
      expect(paint, paintsNothing);
      final before = asked;
      await tester.pump(const Duration(seconds: 1));
      expect(asked, before);
      expect(tester.hasRunningAnimations, isFalse);
    });

    testWidgets('app off screen: stops, and goes on when it is back', (tester) async {
      level = 0.4;
      await tester.pumpWidget(waves());
      await tester.pump(const Duration(milliseconds: 200));
      for (final s in [AppLifecycleState.inactive, AppLifecycleState.hidden, AppLifecycleState.paused]) {
        tester.binding.handleAppLifecycleStateChanged(s);
      }
      final before = asked;
      await tester.pump(const Duration(seconds: 1));
      expect(asked, before);
      for (final s in [AppLifecycleState.hidden, AppLifecycleState.inactive, AppLifecycleState.resumed]) {
        tester.binding.handleAppLifecycleStateChanged(s);
      }
      await tester.pump(const Duration(milliseconds: 200));
      expect(asked, greaterThan(before));
      await tester.pumpWidget(const SizedBox());
    });

    testWidgets('reduced motion: one ring that stays in place', (tester) async {
      level = 0.4;
      await tester.pumpWidget(waves(still: true));
      for (var i = 0; i < 40; i++) {
        await tester.pump(const Duration(milliseconds: 50));
      }
      expect(paint, paints..circle(radius: 60 * stillScale)..circle(radius: 60 * stillScale));
      await tester.pumpWidget(const SizedBox());
    });
  });
}
