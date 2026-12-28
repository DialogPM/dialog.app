// Design tokens of docs/design/ChatApp-Premium.dc.html (TOK and STRUCT) for the two visual
// directions (A "Clasic cald", B "Panouri flotante"), light and dark, with the mobile overrides
// (no shell padding / pane gap / pane radius / divider), plus the style "Monocrom" of the desktop
// app (app/src/styles/themes/monocrom.css), which brings its own colors and structure.

import 'package:flutter/material.dart';

enum Direction { a, b }

Color _c(int argb) => Color(argb);

/// Colors of one direction + theme (TOK[dir][theme]).
class _Palette {
  final Color canvas, pane, sunk, hover, active, line, ink, muted, faint;
  final Color accent, accentHover, onAccent, accentSoft, accentText;
  final Color chatBg, bubbleIn, bubbleInFg, bubbleOut, bubbleOutFg, outMeta, inMeta, tick;
  final Color replyIn, replyOut, sysBg, sysFg, brandPanel, brandInk, brandMuted, danger;
  final Gradient? bubbleOutGradient;

  const _Palette({
    required this.canvas,
    required this.pane,
    required this.sunk,
    required this.hover,
    required this.active,
    required this.line,
    required this.ink,
    required this.muted,
    required this.faint,
    required this.accent,
    required this.accentHover,
    required this.onAccent,
    required this.accentSoft,
    required this.accentText,
    required this.chatBg,
    required this.bubbleIn,
    required this.bubbleInFg,
    required this.bubbleOut,
    required this.bubbleOutFg,
    required this.outMeta,
    required this.inMeta,
    required this.tick,
    required this.replyIn,
    required this.replyOut,
    required this.sysBg,
    required this.sysFg,
    required this.brandPanel,
    required this.brandInk,
    required this.brandMuted,
    required this.danger,
    this.bubbleOutGradient,
  });
}

// linear-gradient(135deg, ...) in CSS goes from the top-left to the bottom-right corner.
LinearGradient _grad135(Color a, Color b) =>
    LinearGradient(begin: Alignment.topLeft, end: Alignment.bottomRight, colors: [a, b]);

final _aLight = _Palette(
  canvas: _c(0xFFE4DFD3), pane: _c(0xFFFDFCFA), sunk: _c(0xFFEFEBE1), hover: _c(0xFFE9E4D8), active: _c(0xFFCFE8DA),
  line: _c(0xFFD2CBBB), ink: _c(0xFF141310), muted: _c(0xFF4D483F), faint: _c(0xFF736D61),
  accent: _c(0xFF0A6B51), accentHover: _c(0xFF085A44), onAccent: _c(0xFFFFFFFF), accentSoft: _c(0xFFCDE7D8), accentText: _c(0xFF075A44),
  chatBg: _c(0xFFEBE5D8), bubbleIn: _c(0xFFFFFFFF), bubbleInFg: _c(0xFF141310), bubbleOut: _c(0xFFC3E5D0), bubbleOutFg: _c(0xFF0B1D15),
  outMeta: _c(0xFF3C5C4C), inMeta: _c(0xFF6C665B), tick: _c(0xFF0A6B51),
  replyIn: _c(0xFFEFEBE1), replyOut: const Color.fromRGBO(10, 107, 81, .15), sysBg: _c(0xFFF2E1B0), sysFg: _c(0xFF54400F),
  brandPanel: _c(0xFF12382D), brandInk: _c(0xFFF3EEE3), brandMuted: _c(0xFFA9C1B5), danger: _c(0xFFA81F17),
);

final _aDark = _Palette(
  canvas: _c(0xFF0E0E0C), pane: _c(0xFF181715), sunk: _c(0xFF211F1C), hover: _c(0xFF23211E), active: _c(0xFF1C2C25),
  line: _c(0xFF2C2A26), ink: _c(0xFFEDE9E1), muted: _c(0xFFA29C90), faint: _c(0xFF77726A),
  accent: _c(0xFF3DBE92), accentHover: _c(0xFF52CCA2), onAccent: _c(0xFF08170F), accentSoft: _c(0xFF1B3028), accentText: _c(0xFF62D4AA),
  chatBg: _c(0xFF12110F), bubbleIn: _c(0xFF22211E), bubbleInFg: _c(0xFFEDE9E1), bubbleOut: _c(0xFF1B392D), bubbleOutFg: _c(0xFFE4F2EA),
  outMeta: _c(0xFF8DB5A2), inMeta: _c(0xFF8D877C), tick: _c(0xFF62D4AA),
  replyIn: _c(0xFF2B2926), replyOut: const Color.fromRGBO(61, 190, 146, .14), sysBg: _c(0xFF2A2415), sysFg: _c(0xFFD9C58E),
  brandPanel: _c(0xFF0B1F18), brandInk: _c(0xFFEDE9E1), brandMuted: _c(0xFF8FAA9D), danger: _c(0xFFF07167),
);

final _bLight = _Palette(
  canvas: _c(0xFFDBE1E7), pane: _c(0xFFFFFFFF), sunk: _c(0xFFECF0F3), hover: _c(0xFFE5EBEF), active: _c(0xFFCFEEE3),
  line: _c(0xFFD2D9DF), ink: _c(0xFF0A1216), muted: _c(0xFF43525A), faint: _c(0xFF66757D),
  accent: _c(0xFF08856A), accentHover: _c(0xFF06725A), onAccent: _c(0xFFFFFFFF), accentSoft: _c(0xFFCDEEE2), accentText: _c(0xFF056A54),
  chatBg: _c(0xFFFFFFFF), bubbleIn: _c(0xFFE7ECF0), bubbleInFg: _c(0xFF0A1216), bubbleOut: _c(0xFF0A8C71), bubbleOutFg: _c(0xFFFFFFFF),
  outMeta: const Color.fromRGBO(255, 255, 255, .88), inMeta: _c(0xFF5F6F77), tick: _c(0xFFFFFFFF),
  replyIn: _c(0xFFD7E0E5), replyOut: const Color.fromRGBO(255, 255, 255, .2), sysBg: _c(0xFFECF0F3), sysFg: _c(0xFF43525A),
  brandPanel: _c(0xFF0B1417), brandInk: _c(0xFFEAF3F2), brandMuted: _c(0xFF8FA7A6), danger: _c(0xFFC92D24),
  bubbleOutGradient: _grad135(_c(0xFF0A8C71), _c(0xFF087288)),
);

final _bDark = _Palette(
  canvas: _c(0xFF05080A), pane: _c(0xFF0F161A), sunk: _c(0xFF162026), hover: _c(0xFF18232A), active: _c(0xFF12302A),
  line: _c(0xFF1E2A30), ink: _c(0xFFE5EDEF), muted: _c(0xFF8799A1), faint: _c(0xFF5E6F77),
  accent: _c(0xFF27C99E), accentHover: _c(0xFF3ED8AE), onAccent: _c(0xFF03140F), accentSoft: _c(0xFF123028), accentText: _c(0xFF4ADBB3),
  chatBg: _c(0xFF0F161A), bubbleIn: _c(0xFF19242B), bubbleInFg: _c(0xFFE5EDEF), bubbleOut: _c(0xFF0E8C72), bubbleOutFg: _c(0xFFF2FBF9),
  outMeta: const Color.fromRGBO(242, 251, 249, .74), inMeta: _c(0xFF7D9099), tick: _c(0xFFFFFFFF),
  replyIn: _c(0xFF223038), replyOut: const Color.fromRGBO(255, 255, 255, .13), sysBg: _c(0xFF162026), sysFg: _c(0xFF8799A1),
  brandPanel: _c(0xFF0A1216), brandInk: _c(0xFFE5EDEF), brandMuted: _c(0xFF7F979C), danger: _c(0xFFFF6B61),
  bubbleOutGradient: _grad135(_c(0xFF0E8C72), _c(0xFF0A6C80)),
);

// Style "Monocrom": the values of app/src/styles/themes/monocrom.css, light and dark.
final _monoLight = _Palette(
  canvas: _c(0xFFFFFFFF), pane: _c(0xFFFFFFFF), sunk: _c(0xFFF4F4F4), hover: _c(0xFFF2F2F2), active: _c(0xFFEEEEEE),
  line: _c(0xFFE4E4E4), ink: _c(0xFF0A0A0A), muted: _c(0xFF555555), faint: _c(0xFF6E6E6E),
  accent: _c(0xFF0A0A0A), accentHover: _c(0xFF090909), onAccent: _c(0xFFFFFFFF), accentSoft: _c(0xFFF0F0F0), accentText: _c(0xFF0A0A0A),
  chatBg: _c(0xFFFAFAFA), bubbleIn: _c(0xFFFFFFFF), bubbleInFg: _c(0xFF0A0A0A), bubbleOut: _c(0xFF0A0A0A), bubbleOutFg: _c(0xFFFFFFFF),
  outMeta: const Color.fromRGBO(255, 255, 255, .78), inMeta: const Color.fromRGBO(10, 10, 10, .7), tick: _c(0xFFFFFFFF),
  replyIn: _c(0xFFF0F0F0), replyOut: const Color.fromRGBO(255, 255, 255, .17), sysBg: _c(0xFFF4F4F4), sysFg: _c(0xFF555555),
  brandPanel: _c(0xFF080808), brandInk: _c(0xFFFAFAFA), brandMuted: _c(0xFFB3B3B3), danger: _c(0xFFB3261E),
);

final _monoDark = _Palette(
  canvas: _c(0xFF0A0A0A), pane: _c(0xFF0A0A0A), sunk: _c(0xFF171717), hover: _c(0xFF1D1D1D), active: _c(0xFF222222),
  line: _c(0xFF2A2A2A), ink: _c(0xFFFAFAFA), muted: _c(0xFFB3B3B3), faint: _c(0xFF9E9E9E),
  accent: _c(0xFFFAFAFA), accentHover: _c(0xFFFBFBFB), onAccent: _c(0xFF0A0A0A), accentSoft: _c(0xFF1F1F1F), accentText: _c(0xFFFAFAFA),
  chatBg: _c(0xFF050505), bubbleIn: _c(0xFF171717), bubbleInFg: _c(0xFFFAFAFA), bubbleOut: _c(0xFF333333), bubbleOutFg: _c(0xFFF2F2F2),
  outMeta: const Color.fromRGBO(242, 242, 242, .7), inMeta: const Color.fromRGBO(250, 250, 250, .7), tick: _c(0xFFF2F2F2),
  replyIn: _c(0xFF252525), replyOut: const Color.fromRGBO(255, 255, 255, .1), sysBg: _c(0xFF171717), sysFg: _c(0xFFB3B3B3),
  brandPanel: _c(0xFF080808), brandInk: _c(0xFFFAFAFA), brandMuted: _c(0xFFB3B3B3), danger: _c(0xFFF07167),
);

/// All tokens of the active direction and theme, available as a [ThemeExtension].
@immutable
class ChatTokens extends ThemeExtension<ChatTokens> {
  const ChatTokens({
    required this.direction,
    required this.dark,
    required this.mono,
    required this.canvas,
    required this.pane,
    required this.sunk,
    required this.hover,
    required this.active,
    required this.line,
    required this.ink,
    required this.muted,
    required this.faint,
    required this.accent,
    required this.accentHover,
    required this.onAccent,
    required this.accentSoft,
    required this.accentText,
    required this.chatBg,
    required this.bubbleIn,
    required this.bubbleInFg,
    required this.bubbleOut,
    required this.bubbleOutGradient,
    required this.bubbleOutFg,
    required this.outMeta,
    required this.inMeta,
    required this.tick,
    required this.replyIn,
    required this.replyOut,
    required this.sysBg,
    required this.sysFg,
    required this.brandPanel,
    required this.brandInk,
    required this.brandMuted,
    required this.danger,
    required this.font,
    required this.rBubble,
    required this.rCard,
    required this.rInput,
    required this.rChip,
    required this.rowRadius,
    required this.rowMx,
    required this.rowPx,
    required this.sectMx,
    required this.sectR,
    required this.sectBg,
    required this.sectSep,
    required this.rModal,
    required this.bubbleShadow,
    required this.wallDot,
    required this.wallGrid,
    required this.rowLine,
    required this.callBg,
    required this.callTop,
    required this.callBar,
    required this.callSheet,
    required this.callTile,
    required this.qrInk,
    required this.replyBarOut,
    required this.linkOut,
    required this.playBgOut,
    required this.playFgOut,
    required this.waveOnOut,
    required this.waveOffOut,
    required this.mapBg,
    required this.ai,
    required this.aiSoft,
    required this.aiInk,
    required this.warn,
    required this.warnSoft,
    required this.warnInk,
  });

  final Direction direction;
  final bool dark;

  /// The style "Monocrom" is on: black, white and greys instead of the direction's colors.
  final bool mono;

  // TOK
  final Color canvas, pane, sunk, hover, active, line, ink, muted, faint;
  final Color accent, accentHover, onAccent, accentSoft, accentText;
  final Color chatBg, bubbleIn, bubbleInFg, bubbleOut, bubbleOutFg, outMeta, inMeta, tick;

  /// Direction B: gradient of outgoing bubbles (null in A).
  final Gradient? bubbleOutGradient;
  final Color replyIn, replyOut, sysBg, sysFg, brandPanel, brandInk, brandMuted, danger;

  // STRUCT (with mobile overrides)
  final String font;
  final double rBubble, rCard, rInput, rChip, rowRadius, rowMx, rowPx, sectMx, sectR, rModal;
  final Color sectBg;

  /// Direction A: 8px band of `sunk` between info sections (0 in B).
  final double sectSep;
  final List<BoxShadow> bubbleShadow;

  /// Direction A: color of the dotted chat wallpaper (null in B = no wallpaper).
  final Color? wallDot;

  /// Style "Monocrom": color of the chat wallpaper's fine grid of lines (null elsewhere).
  final Color? wallGrid;

  /// Style "Monocrom": a hairline under each row of the chat list.
  final bool rowLine;

  /// Call screens, always dark: [callBg] the bottom of the background and [callTop] its top,
  /// [callBar] the "back to the call" bar, [callSheet] menus and sheets, [callTile] the tile of a
  /// participant without video.
  final Color callBg, callTop, callBar, callSheet, callTile;

  /// Dark modules of the QR codes shown on their white card.
  final Color qrInk;

  // Outgoing bubble details (differ in B because of the gradient).
  final Color replyBarOut, linkOut, playBgOut, playFgOut, waveOnOut, waveOffOut;

  /// Base color of the location placeholder grid.
  final Color mapBg;

  /// Virtual assistant (docs: ChatApp Asistent AI.dc.html, TK; the oklch values converted to
  /// sRGB): [ai] bubbles of an assistant's replies, [aiSoft] their ring and soft notes, [aiInk]
  /// the label text; [warn]/[warnSoft]/[warnInk] "needs you".
  final Color ai, aiSoft, aiInk, warn, warnSoft, warnInk;

  bool get isB => direction == Direction.b;

  static ChatTokens of(BuildContext context) => Theme.of(context).extension<ChatTokens>()!;

  /// [mono] picks the style "Monocrom": its layout is the one of direction A whatever
  /// [direction] says, as on desktop.
  factory ChatTokens.build(Direction direction, {required bool dark, bool mono = false}) {
    final b = !mono && direction == Direction.b;
    final p = mono ? (dark ? _monoDark : _monoLight) : (b ? (dark ? _bDark : _bLight) : (dark ? _aDark : _aLight));
    // The colors that sit on an outgoing bubble: white on B's gradient and on Monocrom's dark bubble.
    final onOut = mono ? (dark ? _c(0xFFF2F2F2) : _c(0xFFFFFFFF)) : Colors.white;
    final solidOut = b || mono;
    const callBg = Color(0xFF0B1210);
    return ChatTokens(
      direction: mono ? Direction.a : direction,
      dark: dark,
      mono: mono,
      canvas: p.canvas,
      pane: p.pane,
      sunk: p.sunk,
      hover: p.hover,
      active: p.active,
      line: p.line,
      ink: p.ink,
      muted: p.muted,
      faint: p.faint,
      accent: p.accent,
      accentHover: p.accentHover,
      onAccent: p.onAccent,
      accentSoft: p.accentSoft,
      accentText: p.accentText,
      chatBg: p.chatBg,
      bubbleIn: p.bubbleIn,
      bubbleInFg: p.bubbleInFg,
      bubbleOut: p.bubbleOut,
      bubbleOutGradient: p.bubbleOutGradient,
      bubbleOutFg: p.bubbleOutFg,
      outMeta: p.outMeta,
      inMeta: p.inMeta,
      tick: p.tick,
      replyIn: p.replyIn,
      replyOut: p.replyOut,
      sysBg: p.sysBg,
      sysFg: p.sysFg,
      brandPanel: p.brandPanel,
      brandInk: p.brandInk,
      brandMuted: p.brandMuted,
      danger: p.danger,
      font: b ? 'Figtree' : 'PlusJakartaSans',
      rBubble: mono ? 8 : (b ? 20 : 14),
      rCard: mono ? 8 : (b ? 18 : 14),
      rInput: b ? 999 : 12,
      rChip: b ? 999 : 8,
      rowRadius: b ? 14 : 0,
      rowMx: b ? 8 : 0,
      rowPx: b ? 12 : 20,
      sectMx: b ? 16 : 0,
      sectR: b ? 16 : 0,
      sectBg: b ? p.sunk : p.pane,
      sectSep: b ? 0 : 8,
      rModal: mono ? 12 : (b ? 28 : 18),
      bubbleShadow: b || (mono && dark) ? const [] : const [BoxShadow(color: Color.fromRGBO(40, 30, 10, .08), offset: Offset(0, 1), blurRadius: 1.5)],
      wallDot: b || mono ? null : (dark ? const Color.fromRGBO(255, 255, 255, .035) : const Color.fromRGBO(70, 55, 20, .11)),
      wallGrid: mono ? (dark ? const Color.fromRGBO(255, 255, 255, .05) : const Color.fromRGBO(0, 0, 0, .045)) : null,
      rowLine: mono,
      callBg: mono ? const Color(0xFF0A0A0A) : callBg,
      callTop: mono ? const Color(0xFF2A2A2A) : Color.lerp(p.accent, const Color(0xFF0D1714), 0.62)!,
      callBar: mono ? const Color(0xFF2A2A2A) : Color.lerp(p.accent, callBg, 0.55)!,
      callSheet: mono ? const Color(0xFF171717) : const Color(0xFF16201C),
      callTile: mono ? const Color(0xFF171717) : const Color(0xFF121A17),
      qrInk: mono ? const Color(0xFF0A0A0A) : const Color(0xFF0F2A22),
      replyBarOut: solidOut ? onOut.withValues(alpha: .92) : p.accentText,
      linkOut: solidOut ? onOut : p.accentText,
      playBgOut: mono ? onOut : (b ? const Color.fromRGBO(255, 255, 255, .95) : p.accent),
      playFgOut: mono ? p.bubbleOut : (b ? const Color(0xFF0B8597) : p.onAccent),
      waveOnOut: solidOut ? onOut : p.accent,
      waveOffOut: solidOut ? onOut.withValues(alpha: .42) : p.faint,
      mapBg: mono ? (dark ? const Color(0xFF2E2E2E) : const Color(0xFFDDDDDD)) : (dark ? const Color(0xFF26302C) : const Color(0xFFE6EDE4)),
      // oklch(0.955 0.022 290) / (0.945 0.028 290) / (0.45 0.13 290); dark (0.27 0.04 290) /
      // (0.28 0.045 290) / (0.82 0.1 290).
      ai: dark ? _c(0xFF262339) : _c(0xFFEFEEFE),
      aiSoft: dark ? _c(0xFF29253E) : _c(0xFFECEAFF),
      aiInk: dark ? _c(0xFFC3B9FF) : _c(0xFF564597),
      warn: dark ? _c(0xFFE07B32) : _c(0xFFC25E14),
      warnSoft: dark ? _c(0xFF3A2716) : _c(0xFFF8E6D3),
      warnInk: dark ? _c(0xFFF0A36A) : _c(0xFF9A4A0E),
    );
  }

  /// Radius for inputs/buttons of a given height (999 = pill).
  BorderRadius inputRadius([double height = 50]) => BorderRadius.circular(rInput >= 999 ? height / 2 : rInput);
  BorderRadius chipRadius([double height = 32]) => BorderRadius.circular(rChip >= 999 ? height / 2 : rChip);

  @override
  ChatTokens copyWith() => this;

  @override
  ChatTokens lerp(ChatTokens? other, double t) => t < 0.5 ? this : (other ?? this);
}
