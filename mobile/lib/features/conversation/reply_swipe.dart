// Replying to a message by swiping it sideways (to the right; to the left in a right-to-left
// language): the message follows the finger a short way, an arrow appears behind it, and let
// go past the threshold it becomes the message the field answers to. The same as "Reply" in
// the long-press menu (message_bubble.dart), which is what a screen reader uses.

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../../widgets/ui.dart';
import '../../widgets/app_icon.dart';

/// How far the message must be moved for the swipe to reply.
const double _replyAt = 56;

/// The furthest the message follows the finger.
const double _furthest = 84;

/// Touches that start this close to a side of the screen belong to the system's back gesture.
const double _edge = 24;

class ReplySwipe extends StatefulWidget {
  const ReplySwipe({
    super.key,
    required this.enabled,
    required this.onReply,
    required this.child,
  });

  /// False for a message that cannot be answered, and while messages are being selected.
  final bool enabled;
  final VoidCallback onReply;
  final Widget child;

  @override
  State<ReplySwipe> createState() => _ReplySwipeState();
}

class _ReplySwipeState extends State<ReplySwipe>
    with SingleTickerProviderStateMixin {
  /// How far the message is moved, in pixels, towards the end of the line.
  late final _offset = AnimationController.unbounded(vsync: this, value: 0);
  bool _dragging = false;
  bool _fromEdge = false;

  /// Past the threshold (the haptic tick marks each crossing).
  bool _armed = false;

  @override
  void dispose() {
    _offset.dispose();
    super.dispose();
  }

  void _settle() => unawaited(
    _offset.animateTo(
      0,
      duration: const Duration(milliseconds: 180),
      curve: Curves.easeOut,
    ),
  );

  void _down(DragDownDetails d) {
    final x = d.globalPosition.dx;
    _fromEdge = x <= _edge || x >= MediaQuery.sizeOf(context).width - _edge;
  }

  void _start(DragStartDetails d) {
    _dragging = !_fromEdge;
    if (!_dragging) return;
    _armed = false;
    _offset.stop();
  }

  void _update(DragUpdateDetails d, int dir) {
    if (!_dragging) return;
    // Past the threshold the message follows with resistance.
    final next =
        _offset.value + d.delta.dx * dir * (_offset.value > _replyAt ? .35 : 1);
    _offset.value = next.clamp(0, _furthest);
    final armed = _offset.value >= _replyAt;
    if (armed != _armed) {
      _armed = armed;
      unawaited(HapticFeedback.selectionClick());
    }
  }

  void _end() {
    if (!_dragging) return;
    _dragging = false;
    final reply = _armed;
    _armed = false;
    _settle();
    if (reply) widget.onReply();
  }

  void _cancel() {
    if (!_dragging) return;
    _dragging = false;
    _armed = false;
    _settle();
  }

  @override
  Widget build(BuildContext context) {
    if (!widget.enabled) return widget.child;
    final t = context.tk;
    final dir = Directionality.of(context) == TextDirection.rtl ? -1 : 1;
    return GestureDetector(
      onHorizontalDragDown: _down,
      onHorizontalDragStart: _start,
      onHorizontalDragUpdate: (d) => _update(d, dir),
      onHorizontalDragEnd: (_) => _end(),
      onHorizontalDragCancel: _cancel,
      child: AnimatedBuilder(
        animation: _offset,
        child: widget.child,
        builder: (context, child) {
          final x = _offset.value;
          if (x <= 0) return child!;
          final shown = (x / _replyAt).clamp(0.0, 1.0);
          return Stack(
            fit: StackFit.passthrough,
            children: [
              PositionedDirectional(
                start: 0,
                top: 0,
                bottom: 0,
                width: x,
                child: Center(
                  child: Opacity(
                    opacity: shown,
                    child: Transform.scale(
                      scale: .6 + .4 * shown,
                      child: Container(
                        key: const ValueKey('reply-swipe-mark'),
                        width: 30,
                        height: 30,
                        alignment: Alignment.center,
                        decoration: BoxDecoration(
                          shape: BoxShape.circle,
                          color: x >= _replyAt ? t.accent : t.sunk,
                        ),
                        child: AppIcon(
                          'reply',
                          size: 16,
                          color: x >= _replyAt ? t.onAccent : t.muted,
                        ),
                      ),
                    ),
                  ),
                ),
              ),
              Transform.translate(offset: Offset(x * dir, 0), child: child),
            ],
          );
        },
      ),
    );
  }
}
