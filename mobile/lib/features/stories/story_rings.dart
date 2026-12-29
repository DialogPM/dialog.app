// Who has a story, for the chat list: a ring around the avatar in a direct chat, which opens that
// person's stories. The map is made once for the whole list and again only when the stories
// change or one expires; the rows look themselves up in it.

import 'dart:async';
import 'dart:math' as math;

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';

import '../../l10n/i18n.dart';
import '../../state/stories.dart';
import 'story_view.dart';
import 'story_widgets.dart';

/// Account id -> whether something is new, for everybody with a story at [now].
Map<String, bool> storyRings(StoryFeed feed, int now) => {for (final a in feed.live(now).authors) a.accountId: a.hasNew};

/// Gives the chat rows under it the people with a story. None while the server has stories off.
class StoryRings extends StatefulWidget {
  const StoryRings({super.key, required this.child});
  final Widget child;

  /// Whether [accountId] has something new; null without a story (or outside of a [StoryRings]).
  static bool? of(BuildContext context, String accountId) =>
      context.dependOnInheritedWidgetOfExactType<_Rings>()?.rings[accountId];

  @override
  State<StoryRings> createState() => _StoryRingsState();
}

class _StoryRingsState extends State<StoryRings> {
  // The source may be replaced while this is on screen; the listeners leave the one they joined.
  final _source = stories;
  late Map<String, bool> _rings = _read();
  Timer? _expiry;

  @override
  void initState() {
    super.initState();
    _source.supported.addListener(_changed);
    _source.feed.addListener(_changed);
    _schedule();
  }

  @override
  void dispose() {
    _source.supported.removeListener(_changed);
    _source.feed.removeListener(_changed);
    _expiry?.cancel();
    super.dispose();
  }

  Map<String, bool> _read() => _source.supported.value ? storyRings(_source.feed.value, storyNow()) : const {};

  void _changed() {
    if (!mounted) return;
    setState(() => _rings = _read());
    _schedule();
  }

  /// Wakes up when the next post expires.
  void _schedule() {
    _expiry?.cancel();
    _expiry = null;
    if (_rings.isEmpty) return;
    final now = storyNow();
    final next = [for (final a in _source.feed.value.live(now).authors) for (final p in a.posts) p.expiresAt];
    if (next.isNotEmpty) _expiry = Timer(Duration(milliseconds: next.reduce(math.min) - now), _changed);
  }

  @override
  Widget build(BuildContext context) => _Rings(rings: _rings, child: widget.child);
}

class _Rings extends InheritedWidget {
  const _Rings({required this.rings, required super.child});
  final Map<String, bool> rings;

  @override
  bool updateShouldNotify(_Rings old) => !mapEquals(old.rings, rings);
}

/// A ring outside [child] (an avatar), which keeps its size: the row does not move. What is
/// behind the row shows in the gap.
class StoryAvatarRing extends StatelessWidget {
  const StoryAvatarRing({super.key, required this.accountId, required this.name, required this.fresh, required this.child});
  final String accountId;
  final String name;

  /// Something in it was not seen yet.
  final bool fresh;
  final Widget child;

  static const _gap = 2.0;
  static const _width = 2.5;

  @override
  Widget build(BuildContext context) {
    void open() => openAuthorStories(context, accountId);
    return Semantics(
      container: true,
      button: true,
      excludeSemantics: true,
      label: context.t(fresh ? 'mobile.story.viewNew' : 'mobile.story.viewSeen', args: {'name': name}),
      onTap: open,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: open,
        child: Stack(clipBehavior: Clip.none, children: [
          child,
          Positioned.fill(
            left: -_gap - _width,
            top: -_gap - _width,
            right: -_gap - _width,
            bottom: -_gap - _width,
            child: IgnorePointer(
              child: DecoratedBox(
                decoration: BoxDecoration(shape: BoxShape.circle, border: Border.all(color: storyRingColor(context, fresh: fresh), width: _width)),
              ),
            ),
          ),
        ]),
      ),
    );
  }
}
