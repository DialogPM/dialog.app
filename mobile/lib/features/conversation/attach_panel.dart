// The attachment panel of the composer: a grid of round buttons that opens under the message
// field, in the place of the keyboard.

import 'dart:math' as math;

import 'package:flutter/material.dart';
import 'package:flutter/rendering.dart';

import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../theme/app_theme.dart';
import '../../theme/oklch.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/ui.dart';

/// What can be attached, in the order of the panel.
enum AttachKind {
  photos('composer.photos', 'image', 255),
  camera('mobile.camera', 'camera', 300),
  video('mobile.recordVideo', 'video', 20),
  videoNote('mobile.videoNote.label', 'videonote', 110),
  document('composer.document', 'file', 210),
  location('composer.location', 'mappin', 165),
  contact('composer.contact', 'user', 280),
  poll('poll.create', 'poll', 80, stroke: 2.6),
  transfer('transfer.menu', 'transfer', 140),
  viewOnce('viewOnce.toggle', 'once', 340),
  viewOnceText('viewOnce.text', 'eye', 50);

  const AttachKind(this.label, this.icon, this.hue, {this.stroke = 1.8});

  /// Key of the translated label.
  final String label;
  final String icon;
  final int hue;
  final double stroke;
}

/// What the panel offers in [conv]. [mobile]: the device has a camera to open; [transfers]: it
/// can send files straight to another device; [notes]: a video message can be recorded now.
List<AttachKind> attachKinds(Conversation conv, {required bool mobile, required bool transfers, required bool notes}) {
  final bot = conv.bot != null;
  return [
    for (final k in AttachKind.values)
      if (switch (k) {
        AttachKind.camera || AttachKind.video => mobile,
        AttachKind.videoNote => notes,
        AttachKind.transfer => transfers && !conv.isGroup && !bot,
        // Bots read text only.
        AttachKind.poll || AttachKind.viewOnce || AttachKind.viewOnceText => !bot,
        _ => true,
      })
        k,
  ];
}

class AttachPanel extends StatelessWidget {
  const AttachPanel({super.key, required this.kinds, required this.onPick, this.header, this.bottomInset = 0});
  final List<AttachKind> kinds;
  final ValueChanged<AttachKind> onPick;

  /// Shown above the grid.
  final Widget? header;

  /// The part of the screen under the home indicator.
  final double bottomInset;

  static const _columns = 4;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    const radius = BorderRadius.vertical(top: Radius.circular(24));
    return Semantics(
      container: true,
      explicitChildNodes: true,
      label: context.t('composer.attach'),
      // The composer has the color of the panel: a line follows the rounded top edge.
      child: Container(
        padding: const EdgeInsets.only(top: 1),
        decoration: BoxDecoration(color: t.line, borderRadius: radius),
        child: Container(
          clipBehavior: Clip.antiAlias,
          decoration: BoxDecoration(color: t.pane, borderRadius: radius),
          child: SingleChildScrollView(
            primary: false,
            padding: EdgeInsets.fromLTRB(12, 22, 12, 30 + bottomInset),
            // Larger text than this no longer fits a quarter of a phone's width.
            child: MediaQuery.withClampedTextScaling(
              maxScaleFactor: 1.4,
              child: Column(mainAxisSize: MainAxisSize.min, children: [
                if (header != null) Padding(padding: const EdgeInsets.only(bottom: 18), child: header),
                for (var row = 0; row < kinds.length; row += _columns) ...[
                  if (row > 0) const SizedBox(height: 18),
                  Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
                    for (var i = row; i < row + _columns; i++)
                      Expanded(child: i < kinds.length ? _AttachButton(kind: kinds[i], onTap: () => onPick(kinds[i])) : const SizedBox.shrink()),
                  ]),
                ],
              ]),
            ),
          ),
        ),
      ),
    );
  }
}

class _AttachButton extends StatelessWidget {
  const _AttachButton({required this.kind, required this.onTap});
  final AttachKind kind;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final colors = attachColors(kind.hue, dark: t.dark);
    final label = context.t(kind.label);
    return Tap(
      key: ValueKey('attach-${kind.name}'),
      onTap: onTap,
      radius: BorderRadius.circular(16),
      semanticLabel: label,
      child: Column(mainAxisSize: MainAxisSize.min, children: [
        Container(
          width: 60,
          height: 60,
          alignment: Alignment.center,
          decoration: BoxDecoration(color: colors.bg, shape: BoxShape.circle),
          child: AppIcon(kind.icon, size: 26, color: colors.fg, strokeWidth: kind.stroke),
        ),
        const SizedBox(height: 8),
        ExcludeSemantics(
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 2),
            child: Text(
              label,
              maxLines: 2,
              overflow: TextOverflow.ellipsis,
              textAlign: TextAlign.center,
              style: ts(12.5, weight: 600, color: t.ink, height: 1.25),
            ),
          ),
        ),
      ]),
    );
  }
}

/// The space the panel takes under the composer: its height (its own, at most [maxHeight], or
/// [height] when that of the keyboard is known) times [shown], less what the keyboard covers.
/// While one replaces the other the two add up to the same height, so the composer stays still.
class AttachPanelSpace extends SingleChildRenderObjectWidget {
  const AttachPanelSpace({super.key, this.height, required this.maxHeight, required this.shown, required this.keyboard, required Widget super.child});
  final double? height;
  final double maxHeight;
  final double shown;
  final double keyboard;

  @override
  RenderAttachPanelSpace createRenderObject(BuildContext context) => RenderAttachPanelSpace(height, maxHeight, shown, keyboard);

  @override
  void updateRenderObject(BuildContext context, RenderAttachPanelSpace renderObject) => renderObject.update(height, maxHeight, shown, keyboard);
}

class RenderAttachPanelSpace extends RenderProxyBox {
  RenderAttachPanelSpace(this._height, this._maxHeight, this._shown, this._keyboard);
  double? _height;
  double _maxHeight, _shown, _keyboard;

  void update(double? height, double maxHeight, double shown, double keyboard) {
    if (height == _height && maxHeight == _maxHeight && shown == _shown && keyboard == _keyboard) return;
    _height = height;
    _maxHeight = maxHeight;
    _shown = shown;
    _keyboard = keyboard;
    markNeedsLayout();
  }

  BoxConstraints _inner(BoxConstraints c) =>
      BoxConstraints(minWidth: c.maxWidth, maxWidth: c.maxWidth, minHeight: _height ?? 0, maxHeight: _height ?? _maxHeight);

  Size _sizeFor(BoxConstraints c, Size child) => c.constrain(Size(child.width, math.max(0, child.height * _shown - _keyboard)));

  @override
  Size computeDryLayout(BoxConstraints constraints) => _sizeFor(constraints, child!.getDryLayout(_inner(constraints)));

  @override
  void performLayout() {
    child!.layout(_inner(constraints), parentUsesSize: true);
    size = _sizeFor(constraints, child!.size);
  }

  final _clip = LayerHandle<ClipRectLayer>();

  @override
  void paint(PaintingContext context, Offset offset) {
    if (size.isEmpty) return;
    _clip.layer = context.pushClipRect(needsCompositing, offset, Offset.zero & size, super.paint, oldLayer: _clip.layer);
  }

  @override
  Rect describeApproximatePaintClip(RenderObject child) => Offset.zero & size;

  @override
  void dispose() {
    _clip.layer = null;
    super.dispose();
  }
}
