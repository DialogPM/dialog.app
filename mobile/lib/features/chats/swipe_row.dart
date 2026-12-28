// Quick actions of a chat in the list, by swiping its row: to the left it archives (or takes out
// of the archive) once let go past the threshold; to the right it uncovers buttons (mute, pin,
// mark as read or unread). Everything here is also in the long-press menu (chat_actions.dart), which is
// what a screen reader uses. Turned off in Settings > Chats.

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../state/actions.dart';
import '../../state/prefs.dart';
import '../../theme/app_theme.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/ui.dart';
import 'chat_actions.dart';

/// Width of one uncovered button.
const double _buttonWidth = 76;

/// Part of the row's width the finger must cover for the left swipe to archive.
const double _archiveAt = .32;

/// Touches that start this close to a side of the screen belong to the system's back gesture.
const double _edge = 24;

/// The buttons a swipe to the right uncovers, the outermost first.
List<SheetAction> swipeActions(BuildContext context, Conversation conv) {
  final muted = conv.isMuted();
  return [
    ?readToggle(context, conv),
    if (!conv.archived)
      SheetAction(
        label: context.t(conv.pinned ? 'chat.unpin' : 'chat.pin'),
        icon: conv.pinned ? 'pinoff' : 'pin',
        onTap: () => patchConversation(conv.id, ConversationSettingsPatch(pinned: !conv.pinned)),
      ),
    SheetAction(
      label: context.t(muted ? 'chat.unmute' : 'chat.muteAction'),
      icon: muted ? 'bell' : 'mute',
      onTap: () => unawaited(toggleMute(context, conv)),
    ),
  ];
}

/// A row of the chat list with its swipe actions ([child] alone when they are turned off).
class SwipeChatRow extends ConsumerWidget {
  const SwipeChatRow({super.key, required this.conv, required this.child});
  final Conversation conv;
  final Widget child;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    if (!ref.watch(prefsProvider.select((p) => p.chatSwipe))) return child;
    return SwipeRow(
      actions: swipeActions(context, conv),
      fullLabel: context.t(conv.archived ? 'chat.unarchive' : 'chat.archive'),
      fullIcon: conv.archived ? 'unarchive' : 'archive',
      onFull: () => unawaited(toggleArchived(conv)),
      child: child,
    );
  }
}

/// The gesture itself: left past the threshold runs [onFull], right uncovers [actions].
class SwipeRow extends StatefulWidget {
  const SwipeRow({super.key, required this.actions, required this.fullLabel, required this.fullIcon, required this.onFull, required this.child});
  final List<SheetAction> actions;
  final String fullLabel;
  final String fullIcon;
  final VoidCallback onFull;
  final Widget child;

  @override
  State<SwipeRow> createState() => _SwipeRowState();
}

/// The row whose buttons are uncovered: one at a time.
_SwipeRowState? _open;

class _SwipeRowState extends State<SwipeRow> with SingleTickerProviderStateMixin {
  /// How far the row is moved, in pixels (negative: to the left).
  late final _offset = AnimationController.unbounded(vsync: this, value: 0);
  ScrollPosition? _scroll;
  bool _dragging = false;
  bool _fromEdge = false;

  /// The left swipe is past its threshold (the haptic tick marks each crossing).
  bool _armed = false;

  double get _panel => widget.actions.length * _buttonWidth;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final next = Scrollable.maybeOf(context)?.position;
    if (identical(next, _scroll)) return;
    _scroll?.isScrollingNotifier.removeListener(_onScroll);
    _scroll = next;
    _scroll?.isScrollingNotifier.addListener(_onScroll);
  }

  @override
  void dispose() {
    _scroll?.isScrollingNotifier.removeListener(_onScroll);
    if (_open == this) _open = null;
    _offset.dispose();
    super.dispose();
  }

  void _onScroll() {
    if (_open == this && (_scroll?.isScrollingNotifier.value ?? false)) _close();
  }

  void _settle(double to) => unawaited(_offset.animateTo(to, duration: const Duration(milliseconds: 180), curve: Curves.easeOut));

  void _close() {
    if (_open == this) _open = null;
    _settle(0);
  }

  /// Where the finger went down (the drag is recognized only some pixels later).
  void _down(DragDownDetails d) {
    final x = d.globalPosition.dx;
    _fromEdge = x <= _edge || x >= MediaQuery.sizeOf(context).width - _edge;
  }

  void _start(DragStartDetails d) {
    _dragging = !_fromEdge;
    if (!_dragging) return;
    _armed = false;
    _offset.stop();
    if (_open != this) _open?._close();
  }

  void _update(DragUpdateDetails d) {
    if (!_dragging) return;
    final width = context.size?.width ?? 1;
    // Past the buttons the row follows with resistance; one drag never changes side.
    final fromOpen = _open == this;
    var next = _offset.value + d.delta.dx * (_offset.value > _panel ? .3 : 1);
    if (fromOpen && next < 0) next = 0;
    if (widget.actions.isEmpty && next > 0) next = 0;
    _offset.value = next.clamp(-width, _panel + 40);
    final armed = _offset.value < -width * _archiveAt;
    if (armed != _armed) {
      setState(() => _armed = armed);
      unawaited(HapticFeedback.selectionClick());
    }
  }

  void _end(DragEndDetails d) {
    if (!_dragging) return;
    _dragging = false;
    final v = d.primaryVelocity ?? 0;
    if (_armed) {
      setState(() => _armed = false);
      _settle(0);
      widget.onFull();
      return;
    }
    if (_offset.value > 0 && (v > 300 || (v > -300 && _offset.value > _panel / 2))) {
      if (_open != this) unawaited(HapticFeedback.selectionClick());
      _open = this;
      _settle(_panel);
    } else {
      _close();
    }
  }

  void _cancel() {
    if (!_dragging) return;
    _dragging = false;
    if (_armed) setState(() => _armed = false);
    _open == this ? _settle(_panel) : _settle(0);
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return AnimatedBuilder(
      animation: _offset,
      child: widget.child,
      builder: (context, child) {
        final x = _offset.value;
        return GestureDetector(
          onHorizontalDragDown: _down,
          onHorizontalDragStart: _start,
          onHorizontalDragUpdate: _update,
          onHorizontalDragEnd: _end,
          onHorizontalDragCancel: _cancel,
          child: Stack(fit: StackFit.passthrough, children: [
            if (x > 0)
              Positioned(
                left: 0,
                top: 0,
                bottom: 0,
                width: x,
                child: ClipRect(
                  child: OverflowBox(
                    alignment: Alignment.centerLeft,
                    minWidth: _panel,
                    maxWidth: _panel,
                    child: Row(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                      for (final (i, a) in widget.actions.indexed)
                        SizedBox(
                          width: _buttonWidth,
                          child: Tap(
                            key: ValueKey('swipe-${a.icon}'),
                            color: i.isEven ? t.sunk : t.accentSoft,
                            semanticLabel: a.label,
                            onTap: () {
                              _close();
                              a.onTap();
                            },
                            child: _Label(icon: a.icon!, label: a.label, color: i.isEven ? t.ink : t.accentText),
                          ),
                        ),
                    ]),
                  ),
                ),
              ),
            if (x < 0)
              Positioned.fill(
                child: ColoredBox(
                  color: _armed ? t.accent : t.sunk,
                  child: Align(
                    alignment: Alignment.centerRight,
                    child: SizedBox(
                      width: _buttonWidth + 16,
                      child: _Label(icon: widget.fullIcon, label: widget.fullLabel, color: _armed ? t.onAccent : t.muted),
                    ),
                  ),
                ),
              ),
            Transform.translate(
              offset: Offset(x, 0),
              child: ColoredBox(
                color: t.pane,
                // With the buttons uncovered a tap on the row only covers them again.
                child: x > 0 && !_dragging
                    ? GestureDetector(behavior: HitTestBehavior.opaque, onTap: _close, child: AbsorbPointer(child: child))
                    : child,
              ),
            ),
          ]),
        );
      },
    );
  }
}

class _Label extends StatelessWidget {
  const _Label({required this.icon, required this.label, required this.color});
  final String icon;
  final String label;
  final Color color;

  @override
  Widget build(BuildContext context) => Padding(
        padding: const EdgeInsets.symmetric(horizontal: 4),
        child: Column(mainAxisAlignment: MainAxisAlignment.center, children: [
          AppIcon(icon, size: 19, color: color),
          const SizedBox(height: 4),
          // The rows have a fixed height: larger system text would not fit two lines.
          Text(
            label,
            maxLines: 2,
            textAlign: TextAlign.center,
            overflow: TextOverflow.ellipsis,
            textScaler: MediaQuery.textScalerOf(context).clamp(maxScaleFactor: 1.15),
            style: ts(11, weight: 600, color: color, height: 1.15),
          ),
        ]),
      );
}
