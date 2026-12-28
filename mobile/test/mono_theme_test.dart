// The style "Monocrom" (two themes beside light, dark and "follow the system"): the stored
// choice, and the colors and layout it gives.

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import 'package:chatapp/state/prefs.dart';
import 'package:chatapp/theme/tokens.dart';

bool _grey(Color c) => (c.r - c.g).abs() < .004 && (c.g - c.b).abs() < .004;

void main() {
  test('the choice is kept, and an unknown one falls back to the system theme', () {
    for (final theme in kThemePrefs) {
      expect(Prefs.fromJson(Prefs(theme: theme).toJson()).theme, theme);
    }
    expect(Prefs.fromJson({'theme': 'sepia'}).theme, 'auto');
  });

  test('which themes are dark, and what the quick toggle picks', () {
    expect(isDarkTheme('mono-dark', systemDark: false), true);
    expect(isDarkTheme('mono-light', systemDark: true), false);
    expect(isDarkTheme('auto', systemDark: true), true);
    expect(toggledTheme('mono-dark', dark: true), 'mono-light');
    expect(toggledTheme('mono-light', dark: false), 'mono-dark');
    expect(toggledTheme('auto', dark: true), 'light');
  });

  test('picking a direction leaves the style', () {
    final c = ProviderContainer();
    addTearDown(c.dispose);
    c.read(prefsProvider.notifier).setTheme('mono-dark');
    c.read(prefsProvider.notifier).setDirection(Direction.b);
    expect(c.read(prefsProvider).theme, 'dark');
    expect(c.read(prefsProvider).direction, Direction.b);
  });

  test('every color of the interface is a grey, in both themes', () {
    for (final dark in [false, true]) {
      final t = ChatTokens.build(Direction.b, dark: dark, mono: true);
      expect(t.mono, true);
      expect(t.direction, Direction.a, reason: 'the style has its own layout');
      expect(t.bubbleOutGradient, isNull);
      for (final c in [
        t.canvas, t.pane, t.sunk, t.hover, t.active, t.line, t.ink, t.muted, t.faint, t.accent, t.accentHover, t.onAccent,
        t.accentSoft, t.accentText, t.chatBg, t.bubbleIn, t.bubbleInFg, t.bubbleOut, t.bubbleOutFg, t.outMeta, t.inMeta, t.tick,
        t.replyIn, t.replyOut, t.sysBg, t.sysFg, t.brandPanel, t.brandInk, t.brandMuted, t.sectBg, t.replyBarOut, t.linkOut,
        t.playBgOut, t.playFgOut, t.waveOnOut, t.waveOffOut, t.mapBg, t.callBg, t.callTop, t.callBar, t.callSheet, t.callTile, t.qrInk,
      ]) {
        expect(_grey(c), true, reason: '$c (dark: $dark)');
      }
      // The warning color stays a color.
      expect(_grey(t.danger), false);
    }
  });

  test('the other styles keep their colors', () {
    final t = ChatTokens.build(Direction.a, dark: true);
    expect(t.mono, false);
    expect(t.callBg, const Color(0xFF0B1210));
    expect(t.qrInk, const Color(0xFF0F2A22));
    expect(t.wallGrid, isNull);
  });
}
