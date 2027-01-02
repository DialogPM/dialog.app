// Pieces shared by the stories screens: the ring around an avatar, the words for time and kind,
// the background of a text story, and the dark look of the viewer and the editor.

import 'dart:math' as math;

import 'package:flutter/material.dart';

import '../../l10n/i18n.dart';
import '../../state/stories.dart';
import '../../theme/app_theme.dart';
import '../../theme/tokens.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/ui.dart';

/// An avatar inside a ring split into one part per post: accent while something is new, grey
/// once all was seen.
class StoryRing extends StatelessWidget {
  const StoryRing({super.key, required this.segments, required this.seen, required this.child, this.size = 60});
  final int segments;
  final bool seen;
  final double size;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    return SizedBox.square(
      dimension: size,
      child: CustomPaint(
        painter: _RingPainter(segments, storyRingColor(context, fresh: !seen)),
        child: Center(child: child),
      ),
    );
  }
}

/// The color of a ring: accent while something is new, else grey.
Color storyRingColor(BuildContext context, {required bool fresh}) => fresh ? context.tk.accent : context.tk.faint.withValues(alpha: .5);

class _RingPainter extends CustomPainter {
  const _RingPainter(this.segments, this.color);
  final int segments;
  final Color color;

  static const _width = 2.5;

  @override
  void paint(Canvas canvas, Size size) {
    final paint = Paint()
      ..color = color
      ..style = PaintingStyle.stroke
      ..strokeWidth = _width;
    final radius = size.width / 2 - _width / 2 - .75;
    final rect = Rect.fromCircle(center: size.center(Offset.zero), radius: radius);
    if (segments < 2) {
      canvas.drawOval(rect, paint);
      return;
    }
    final part = 2 * math.pi / segments;
    // 5 px between the parts, less when there are so many that the gaps would eat them.
    final gap = math.min(5 / radius, part * .35);
    for (var i = 0; i < segments; i++) {
      canvas.drawArc(rect, -math.pi / 2 + i * part + gap / 2, part - gap, false, paint);
    }
  }

  @override
  bool shouldRepaint(_RingPainter old) => old.segments != segments || old.color != color;
}

int storyNow() => DateTime.now().millisecondsSinceEpoch;

/// "12 min ago", "3 days ago".
String storyAgo(BuildContext context, int at) {
  final min = (storyNow() - at) ~/ 60000;
  if (min < 1) return context.t('mobile.liveAgoNow');
  if (min < 60) return context.t('mobile.liveAgoMin', args: {'count': min});
  if (min < 24 * 60) return context.t('mobile.liveAgoHour', args: {'count': min ~/ 60});
  return context.t('stories.agoDay', count: min ~/ (24 * 60));
}

/// "disappears in 23 h"; in days from two of them on.
String storyLeft(BuildContext context, int expiresAt) {
  final min = math.max(1, (expiresAt - storyNow()) ~/ 60000);
  if (min < 60) return context.t('mobile.story.leftMin', args: {'count': min});
  if (min < 48 * 60) return context.t('mobile.story.leftHour', args: {'count': min ~/ 60});
  return context.t('stories.leftDay', count: min ~/ (24 * 60));
}

const _week = 7 * 86400;

/// "48 hours", "7 days": a choice of [StoryFeed.publicDurations].
String storyDurationLabel(BuildContext context, int seconds) =>
    seconds == _week ? context.t('disappearing.d7') : context.t('stories.hours', count: seconds ~/ 3600);

/// "Visible for 48 hours".
String storyVisibleFor(BuildContext context, int seconds) =>
    seconds == _week ? context.t('stories.visibleWeek') : context.t('stories.visibleHours', count: seconds ~/ 3600);

/// Says that a post is for everybody.
class StoryPublicMark extends StatelessWidget {
  const StoryPublicMark({super.key, required this.color, this.size = 13});
  final Color color;
  final double size;

  @override
  Widget build(BuildContext context) => Row(mainAxisSize: MainAxisSize.min, children: [
        AppIcon('globe', size: size, color: color),
        const SizedBox(width: 5),
        Flexible(child: Text(context.t('stories.public'), maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(size, weight: 650, color: color))),
      ]);
}

/// What a post is, for the lists: one with a link counts as a link.
({String icon, String label}) storyKindLabel(BuildContext context, StoryPost p) => p.link != null
    ? (icon: 'link', label: context.t('mobile.story.link'))
    : switch (p.kind) {
        StoryKind.photo => (icon: 'image', label: context.t('kinds.photo')),
        StoryKind.video => (icon: 'video', label: context.t('kinds.video')),
        StoryKind.text => (icon: 'text', label: context.t('annotate.text')),
      };

/// The background of a text story as sent by its author, always opaque.
Color storyBackground(int? argb) => Color(0xFF000000 | (argb ?? kStoryBackgrounds.first));

/// Text that reads well on [background].
Color storyInk(Color background) => ThemeData.estimateBrightnessForColor(background) == Brightness.dark ? Colors.white : const Color(0xFF0B1210);

double storyTextSize(String text) => switch (text.runes.length) { < 80 => 30, < 200 => 24, _ => 19 };

/// The dark variant of the current style, whatever theme the app is in: the viewer and the
/// editor are always dark, like the call screens.
class StoryDark extends StatelessWidget {
  const StoryDark({super.key, required this.builder});
  final WidgetBuilder builder;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return Theme(
      data: buildTheme(ChatTokens.build(t.direction, dark: true, mono: t.mono)),
      child: Builder(builder: builder),
    );
  }
}

/// A shade at the top or the bottom, so that white text reads on any photo.
class StoryShade extends StatelessWidget {
  const StoryShade({super.key, required this.top, required this.height});
  final bool top;
  final double height;

  @override
  Widget build(BuildContext context) {
    final c = context.tk.callBg;
    return IgnorePointer(
      child: Container(
        height: height,
        decoration: BoxDecoration(
          gradient: LinearGradient(
            begin: top ? Alignment.topCenter : Alignment.bottomCenter,
            end: top ? Alignment.bottomCenter : Alignment.topCenter,
            colors: [c.withValues(alpha: .8), c.withValues(alpha: 0)],
          ),
        ),
      ),
    );
  }
}

/// Text field with a white outline, for the dark screens.
class StoryField extends StatelessWidget {
  const StoryField({super.key, required this.controller, required this.hint, this.focusNode, this.onChanged, this.onSubmitted, this.maxLength});
  final TextEditingController controller;
  final String hint;
  final FocusNode? focusNode;
  final ValueChanged<String>? onChanged;
  final ValueChanged<String>? onSubmitted;
  final int? maxLength;

  @override
  Widget build(BuildContext context) {
    final border = OutlineInputBorder(borderRadius: BorderRadius.circular(24), borderSide: const BorderSide(color: Color(0xB3FFFFFF), width: 1.5));
    return TextField(
      controller: controller,
      focusNode: focusNode,
      onChanged: onChanged,
      onSubmitted: onSubmitted,
      maxLength: maxLength,
      minLines: 1,
      maxLines: onSubmitted == null ? 3 : 1,
      textCapitalization: TextCapitalization.sentences,
      style: ts(15, color: Colors.white),
      cursorColor: Colors.white,
      decoration: InputDecoration(
        isDense: true,
        counterText: '',
        hintText: hint,
        hintMaxLines: 1,
        hintStyle: ts(15, color: const Color(0xFFDCE4E0)),
        filled: true,
        fillColor: context.tk.callBg.withValues(alpha: .35),
        contentPadding: const EdgeInsets.symmetric(horizontal: 16, vertical: 14),
        border: border,
        enabledBorder: border,
        focusedBorder: border.copyWith(borderSide: const BorderSide(color: Colors.white, width: 1.5)),
      ),
    );
  }
}
