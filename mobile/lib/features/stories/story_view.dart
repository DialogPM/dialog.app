// The story viewer: one person's posts one after the other, then the next person's. A tap on the
// right goes on, one on the left goes back, holding pauses. A video stays as long as it plays; what
// comes next is brought while the current one is watched. A reply goes to the author as a
// private message.

import 'dart:async';

import 'package:flutter/material.dart';

import '../../app/globals.dart';
import '../../l10n/i18n.dart';
import '../../services/media.dart';
import '../../state/actions.dart' show notifyError, notifyOk;
import '../../state/stories.dart';
import '../../theme/app_theme.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/official_badge.dart';
import '../../widgets/toast.dart';
import '../../widgets/ui.dart';
import '../chats/chat_actions.dart' show confirmReportSpam;
import '../conversation/attachments.dart' show thumbBytes;
import '../conversation/message_bubble.dart' show openTextLink;
import 'story_video.dart';
import 'story_viewers.dart';
import 'story_widgets.dart';

/// Opens the posts of [authors], starting with the one at [index]. [own]: they are ours, so there
/// is no reply but a menu to delete them. [post]: start with this one instead of the first unseen.
void openStoryViewer(BuildContext context, {required List<StoryAuthor> authors, required int index, bool own = false, String? post}) {
  Navigator.of(context).push(PageRouteBuilder<void>(
    settings: const RouteSettings(name: 'story'),
    pageBuilder: (_, _, _) => StoryViewer(authors: authors, index: index, own: own, post: post),
    transitionsBuilder: (_, anim, _, child) => FadeTransition(opacity: anim, child: child),
  ));
}

/// Opens our own posts.
void openMyStories(BuildContext context, List<StoryPost> mine, {String? post}) => openStoryViewer(
      context,
      own: true,
      authors: [StoryAuthor(accountId: mine.first.authorId, name: context.t('mobile.story.mine'), avatarPath: appData.profile?.avatarPath, posts: mine)],
      index: 0,
      post: post,
    );

/// Opens the posts of one person, starting with the first one not seen. Nothing happens when they
/// have just expired.
void openAuthorStories(BuildContext context, String accountId) {
  for (final a in stories.feed.value.live(storyNow()).authors) {
    if (a.accountId == accountId) return openStoryViewer(context, authors: [a], index: 0);
  }
}

/// Opens the post [id] a message answers, or says that it is gone.
Future<void> openQuotedStory(BuildContext context, String id) async {
  StoryFeed live() => stories.feed.value.live(storyNow());
  if (live().post(id) == null) await stories.refresh().catchError((Object e) => debugPrint('stories: $e'));
  if (!context.mounted) return;
  final feed = live();
  if (feed.mine.any((p) => p.id == id)) return openMyStories(context, feed.mine, post: id);
  for (final a in feed.authors) {
    if (a.posts.any((p) => p.id == id)) return openStoryViewer(context, authors: [a], index: 0, post: id);
  }
  showToast(tr('mobile.story.gone'));
}

/// How long a photo or a text stays: longer for a longer text. A video stays until its end.
Duration storyDuration(StoryPost p) => Duration(milliseconds: (5000 + p.text.runes.length * 40).clamp(5000, 12000));

class StoryViewer extends StatefulWidget {
  const StoryViewer({super.key, required this.authors, required this.index, this.own = false, this.post});
  final List<StoryAuthor> authors;
  final int index;
  final bool own;

  /// Id of the post to start with.
  final String? post;

  @override
  State<StoryViewer> createState() => _StoryViewerState();
}

class _StoryViewerState extends State<StoryViewer> with SingleTickerProviderStateMixin {
  // The order stays as it was when the viewer opened; the posts themselves follow the feed.
  late final List<StoryAuthor> _authors = [...widget.authors];
  late int _a = widget.index;
  late int _p = _start();

  // `preserve`: with animations turned off in the system the posts must not fly by.
  late final AnimationController _progress = AnimationController(vsync: this, animationBehavior: AnimationBehavior.preserve)
    ..addStatusListener((s) {
      // The bar of a video only follows its player, which says itself when it is over.
      if (s == AnimationStatus.completed && _post.kind != StoryKind.video) _next();
    });
  final _reply = TextEditingController();
  final _replyFocus = FocusNode();
  late final AppLifecycleListener _lifecycle;

  bool _pressed = false;
  bool _hidden = false;
  bool _sending = false;
  bool _liking = false;
  bool _deleting = false;

  /// Posts whose photo or video could not be brought, and those on their way.
  final _failed = <String>{};
  final _loading = <String>{};

  /// The player of the current post, when it is a video that is here. Only one at a time.
  StoryClip? _clip;

  /// The still frame of the post with this id, decoded once.
  (String, ImageProvider?)? _posterOf;

  int _start() {
    final i = _author.posts.indexWhere((p) => p.id == widget.post);
    return i < 0 ? _author.startIndex : i;
  }

  StoryAuthor get _author => _authors[_a];

  /// The current post, as the feed has it now.
  StoryPost get _post => stories.feed.value.post(_author.posts[_p].id) ?? _author.posts[_p];

  /// The post that [_next] goes to, as the feed has it now; null at the end.
  StoryPost? get _following {
    final StoryPost next;
    if (_p < _author.posts.length - 1) {
      next = _author.posts[_p + 1];
    } else if (_a < _authors.length - 1) {
      final a = _authors[_a + 1];
      next = a.posts[a.startIndex];
    } else {
      return null;
    }
    return stories.feed.value.post(next.id) ?? next;
  }

  @override
  void initState() {
    super.initState();
    stories.feed.addListener(_feedChanged);
    _replyFocus.addListener(_changed);
    _lifecycle = AppLifecycleListener(
      onInactive: () => _setHidden(true),
      onResume: () => _setHidden(false),
    );
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) _show();
    });
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    // A sheet, a dialog or the app lock came on top, or left.
    ModalRoute.isCurrentOf(context);
    MediaQuery.accessibleNavigationOf(context);
    _run();
  }

  @override
  void dispose() {
    stories.feed.removeListener(_feedChanged);
    _lifecycle.dispose();
    _dropClip();
    _progress.dispose();
    _reply.dispose();
    _replyFocus.dispose();
    super.dispose();
  }

  void _setHidden(bool hidden) {
    _hidden = hidden;
    _run();
  }

  void _changed() {
    if (!mounted) return;
    _followClip();
    setState(() {});
    _run();
    _fetchAhead();
  }

  void _feedChanged() => _changed();

  /// Starts or stops the bar of the current post.
  void _run() {
    final held = _pressed || _hidden || _sending || _deleting || _replyFocus.hasFocus || _reply.text.isNotEmpty || !(ModalRoute.of(context)?.isCurrent ?? true);
    if (_post.kind == StoryKind.video) {
      _progress.stop();
      held ? _clip?.pause() : _clip?.play();
      return;
    }
    // With a screen reader the user goes on by hand.
    if (held || !_post.isHere || MediaQuery.of(context).accessibleNavigation) {
      _progress.stop();
    } else if (!_progress.isAnimating && !_progress.isCompleted) {
      _progress.duration = storyDuration(_post);
      _progress.forward();
    }
  }

  /// A post came on screen: its bar starts over, it is marked seen and its photo or video is brought.
  void _show() {
    _progress.stop();
    _progress.value = 0;
    final post = _post;
    if (!widget.own && !post.seen) {
      unawaited(stories.markSeen(post).catchError((Object e) => debugPrint('story seen: $e')));
    }
    // How many saw a public one is asked of the server; the feed then has the new number.
    if (widget.own && post.public && post.state == StoryState.sent) {
      unawaited(stories.viewers(post.id).then((_) {}, onError: (Object e) => debugPrint('story views: $e')));
    }
    if (!post.isHere) unawaited(_download(post));
    _followClip(restart: true);
    setState(() {});
    _run();
    _fetchAhead();
  }

  /// Keeps the player with the post on screen: a new one when its video is here, none otherwise.
  void _followClip({bool restart = false}) {
    final post = _post;
    final path = post.kind == StoryKind.video ? post.localPath : null;
    if (path != null && path == _clip?.path) {
      if (restart) unawaited(_clip!.restart());
      return;
    }
    _dropClip();
    if (path == null) return;
    final clip = StoryClip.media(path);
    _clip = clip..addListener(() => _clipMoved(clip));
  }

  void _dropClip() {
    final clip = _clip;
    _clip = null;
    clip?.dispose();
  }

  void _clipMoved(StoryClip clip) {
    if (!mounted || clip != _clip) return;
    _progress.value = clip.progress;
    // With a screen reader the user goes on by hand.
    if (!clip.finished || MediaQuery.of(context).accessibleNavigation) return;
    // Not from inside the player's own notice: going on throws the player away.
    scheduleMicrotask(() {
      if (mounted && clip == _clip && clip.finished) _next();
    });
  }

  /// Brings the next post too once the current one is here, so that nobody waits between them.
  void _fetchAhead() {
    if (!_post.isHere) return;
    final next = _following;
    if (next != null && !next.isHere && !next.photoFailed && !_failed.contains(next.id)) unawaited(_download(next));
  }

  Future<void> _download(StoryPost post) async {
    if (!_loading.add(post.id)) return;
    _failed.remove(post.id);
    try {
      await stories.download(post);
    } catch (e) {
      debugPrint('story media: $e');
      _failed.add(post.id);
    } finally {
      _loading.remove(post.id);
      _changed();
    }
  }

  void _next() {
    if (!mounted) return;
    _reply.clear();
    if (_p < _author.posts.length - 1) {
      _p++;
    } else if (_a < _authors.length - 1) {
      _a++;
      _p = _author.startIndex;
    } else {
      _close();
      return;
    }
    _show();
  }

  void _previous() {
    _reply.clear();
    if (_p > 0) {
      _p--;
    } else if (_a > 0) {
      _a--;
      _p = _author.posts.length - 1;
    }
    _show();
  }

  void _close() {
    _progress.stop();
    _clip?.pause();
    // Only this page, never something above it (the app lock).
    final route = ModalRoute.of(context);
    if (route == null || !route.isActive) return;
    route.isCurrent ? route.navigator?.pop() : route.navigator?.removeRoute(route);
  }

  void _press(bool down) {
    _pressed = down;
    _run();
  }

  void _tapped(TapUpDetails d) {
    _pressed = false;
    if (_replyFocus.hasFocus) {
      _replyFocus.unfocus();
      return;
    }
    final width = context.size?.width ?? 1;
    final x = Directionality.of(context) == TextDirection.rtl ? width - d.globalPosition.dx : d.globalPosition.dx;
    x < width / 3 ? _previous() : _next();
  }

  Future<void> _sendReply() async {
    final text = _reply.text.trim();
    if (text.isEmpty || _sending) return;
    final post = _post;
    setState(() => _sending = true);
    _run();
    try {
      await stories.reply(post, text);
      if (!mounted) return;
      _reply.clear();
      _replyFocus.unfocus();
      notifyOk(tr('status.sent'));
    } catch (e) {
      notifyError(e);
    } finally {
      _sending = false;
      _changed();
    }
  }

  Future<void> _like() async {
    if (_liking) return;
    _liking = true;
    final post = _post;
    try {
      await stories.setLiked(post, !post.liked);
    } catch (e) {
      notifyError(e);
    } finally {
      _liking = false;
    }
  }

  /// The menu of the post. The story waits under it, and under what an action opens.
  void _more() => unawaited(showActionSheet(context, actions: widget.own ? _ownActions() : _authorActions()));

  /// What can be done with one of our own posts.
  List<SheetAction> _ownActions() => [
        SheetAction(label: context.t('message.delete'), icon: 'trash', danger: true, onTap: _delete),
      ];

  /// What can be done about somebody else. The author of a public story too, contact or not:
  /// blocking is how one stops seeing them.
  List<SheetAction> _authorActions() {
    final id = _author.accountId;
    return [
      SheetAction(
        label: context.t('security.reportConfirm'),
        icon: 'alert',
        danger: true,
        onTap: () async {
          await confirmReportSpam(context, id);
          if (mounted && (appData.contacts[id]?.blocked ?? false)) _close();
        },
      ),
    ];
  }

  Future<void> _retry() async {
    try {
      await stories.retry(_post.id);
    } catch (e) {
      notifyError(e);
    }
  }

  Future<void> _delete() async {
    final post = _post;
    final ok = await showConfirm(context, title: context.t('mobile.story.deleteTitle'), confirmLabel: context.t('message.delete'));
    if (!ok || !mounted) return;
    // It stays on screen until it is gone.
    _deleting = true;
    _run();
    try {
      await stories.delete(post.id);
    } catch (e) {
      notifyError(e);
      return;
    } finally {
      _deleting = false;
      if (mounted) _run();
    }
    if (!mounted) return;
    final shown = _author.posts[_p].id;
    final left = [for (final p in _author.posts) if (p.id != post.id) p];
    if (left.isEmpty) return _close();
    _authors[_a] = _author.withPosts(left);
    // The user may have gone to another post meanwhile: that one stays.
    final at = left.indexWhere((p) => p.id == shown);
    if (at >= 0) {
      setState(() => _p = at);
      return;
    }
    if (_p >= left.length) _p = left.length - 1;
    _show();
  }

  @override
  Widget build(BuildContext context) => StoryDark(builder: _page);

  Widget _page(BuildContext context) {
    final t = context.tk;
    final mq = MediaQuery.of(context);
    final post = _post;
    final text = post.kind == StoryKind.text;
    final typing = _replyFocus.hasFocus;
    final link = storyLink(post.link);
    return Scaffold(
      backgroundColor: t.callBg,
      resizeToAvoidBottomInset: false,
      body: Stack(fit: StackFit.expand, children: [
        Semantics(
          label: '${_author.name}, ${_p + 1}/${_author.posts.length}',
          hint: context.t('common.next'),
          onTap: _next,
          child: GestureDetector(
            key: const ValueKey('story-surface'),
            behavior: HitTestBehavior.opaque,
            excludeFromSemantics: true,
            onTapDown: (_) => _press(true),
            onTapUp: _tapped,
            onTapCancel: () => _press(false),
            onLongPressStart: (_) => _press(true),
            onLongPressEnd: (_) => _press(false),
            onLongPressCancel: () => _press(false),
            child: text ? _TextStory(post: post) : _media(context, post),
          ),
        ),
        const Align(alignment: Alignment.topCenter, child: StoryShade(top: true, height: 190)),
        const Align(alignment: Alignment.bottomCenter, child: StoryShade(top: false, height: 230)),
        Positioned(top: mq.padding.top + 10, left: 4, right: 4, child: _header(context, post)),
        Positioned(
          left: 12,
          right: 12,
          bottom: (mq.viewInsets.bottom > 0 ? mq.viewInsets.bottom : mq.padding.bottom) + 12,
          child: Column(mainAxisSize: MainAxisSize.min, children: [
            if (!typing && !text && post.text.isNotEmpty)
              IgnorePointer(
                child: Container(
                  constraints: BoxConstraints(maxHeight: mq.size.height * .32),
                  padding: const EdgeInsets.symmetric(horizontal: 12),
                  child: _FitText(post.text, style: ts(17, weight: 600, color: Colors.white, height: 1.4)),
                ),
              ),
            if (!typing && link != null) ...[const SizedBox(height: 12), StoryLinkChip(uri: link, onTap: () => openTextLink(context, link.toString()))],
            const SizedBox(height: 16),
            widget.own ? _ownFooter(context, post) : _footer(context, post),
          ]),
        ),
      ]),
    );
  }

  ImageProvider? _poster(StoryPost post) {
    if (_posterOf?.$1 != post.id) {
      final bytes = thumbBytes(post.thumbnail);
      _posterOf = (post.id, bytes == null ? null : MemoryImage(bytes));
    }
    return _posterOf!.$2;
  }

  Widget _media(BuildContext context, StoryPost post) {
    final path = post.localPath;
    if (post.kind == StoryKind.photo) return path != null ? MediaImage(path, fit: BoxFit.contain, key: ValueKey(path)) : _waiting(context, post);
    final clip = _clip;
    return StoryClipView(
      key: ValueKey(post.id),
      clip: clip,
      poster: _poster(post),
      over: clip == null
          ? _waiting(context, post)
          : ListenableBuilder(
              listenable: clip,
              builder: (context, _) => clip.failed
                  ? _problem(context, text: context.t('notices.videoUnplayable'), onRetry: () {
                      _dropClip();
                      _changed();
                    })
                  : clip.ready
                      ? const SizedBox()
                      : const Spinner(),
            ),
    );
  }

  /// The photo or video is on its way, or could not be brought.
  Widget _waiting(BuildContext context, StoryPost post) {
    // The core may have tried by itself, before or while the post was on screen.
    final failed = _failed.contains(post.id) || (post.photoFailed && !_loading.contains(post.id));
    if (!failed) return const Spinner();
    return _problem(context, onRetry: () {
      unawaited(_download(post));
      setState(() {});
    });
  }

  Widget _problem(BuildContext context, {String? text, required VoidCallback onRetry}) => Center(
        child: Column(mainAxisSize: MainAxisSize.min, children: [
          const AppIcon('alert', size: 30, color: Colors.white70),
          if (text != null)
            Padding(
              padding: const EdgeInsets.fromLTRB(32, 12, 32, 0),
              child: Text(text, textAlign: TextAlign.center, style: ts(14, weight: 600, color: Colors.white)),
            ),
          const SizedBox(height: 14),
          Btn(label: context.t('profile.cameraRetry'), kind: BtnKind.secondary, height: 42, expand: false, onPressed: onRetry),
        ]),
      );

  Widget _header(BuildContext context, StoryPost post) => Column(children: [
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: 8),
          child: ExcludeSemantics(
            child: Row(key: const ValueKey('story-bars'), children: [
              for (var i = 0; i < _author.posts.length; i++) ...[
                if (i > 0) const SizedBox(width: 4),
                Expanded(
                  child: ClipRRect(
                    borderRadius: BorderRadius.circular(2),
                    child: Container(
                      height: 3,
                      color: const Color(0x59FFFFFF),
                      child: i > _p
                          ? null
                          : i < _p
                              ? const ColoredBox(color: Colors.white)
                              : AnimatedBuilder(
                                  animation: _progress,
                                  builder: (_, _) => FractionallySizedBox(
                                    alignment: AlignmentDirectional.centerStart,
                                    widthFactor: _progress.value,
                                    child: const ColoredBox(color: Colors.white),
                                  ),
                                ),
                    ),
                  ),
                ),
              ],
            ]),
          ),
        ),
        const SizedBox(height: 7),
        Row(children: [
          IconBtn('x', size: 44, iconSize: 22, color: Colors.white, tooltip: context.t('common.close'), onPressed: _close),
          // Our own stories are titled "My story"; the initials are still those of our name.
          Avatar(name: widget.own && (appData.profile?.name.isNotEmpty ?? false) ? appData.profile!.name : _author.name, path: _author.avatarPath, seed: widget.own ? 'me' : _author.accountId, size: 36),
          const SizedBox(width: 10),
          Expanded(
            child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
              Row(children: [
                Flexible(child: Text(_author.name, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(15, weight: 700, color: Colors.white))),
                OfficialBadge(_author.official),
                if (post.public) ...[const SizedBox(width: 8), const Flexible(child: StoryPublicMark(color: Color(0xFFDCE4E0), size: 12.5))],
              ]),
              Text(
                '${storyAgo(context, post.createdAt)} · ${storyLeft(context, post.expiresAt)}',
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: ts(12.5, color: const Color(0xFFDCE4E0)),
              ),
            ]),
          ),
          if (post.kind == StoryKind.video) const StorySoundButton(),
          IconBtn('more', key: const ValueKey('story-more'), size: 44, iconSize: 22, color: Colors.white, tooltip: context.t('common.more'), onPressed: _more),
        ]),
      ]);

  Widget _round(BuildContext context, {Key? key, required String icon, required String tooltip, VoidCallback? onPressed, Color? bg, Color color = Colors.white}) => DecoratedBox(
        decoration: BoxDecoration(shape: BoxShape.circle, border: bg == null ? Border.all(color: const Color(0xB3FFFFFF), width: 1.5) : null),
        child: IconBtn(icon, key: key, size: 48, iconSize: 21, round: true, color: color, bg: bg, tooltip: tooltip, onPressed: onPressed),
      );

  Widget _footer(BuildContext context, StoryPost post) {
    final t = context.tk;
    return Row(children: [
      Expanded(
        child: StoryField(
          key: const ValueKey('story-reply'),
          controller: _reply,
          focusNode: _replyFocus,
          hint: context.t('mobile.story.replyTo', args: {'name': _author.name}),
          onChanged: (_) => _changed(),
          onSubmitted: (_) => _sendReply(),
        ),
      ),
      if (post.canLike) ...[
        const SizedBox(width: 8),
        Semantics(
          toggled: post.liked,
          child: _round(context, key: const ValueKey('story-like'), icon: post.liked ? 'heartfill' : 'heart', tooltip: context.t('mobile.story.like'), onPressed: _like),
        ),
      ],
      const SizedBox(width: 8),
      _round(
        context,
        key: const ValueKey('story-send'),
        icon: 'send',
        tooltip: context.t('composer.send'),
        bg: t.accent,
        color: t.onAccent,
        onPressed: _sending || _reply.text.trim().isEmpty ? null : _sendReply,
      ),
    ]);
  }

  Widget _ownFooter(BuildContext context, StoryPost post) => Row(children: [
        Expanded(
          child: Align(
            alignment: AlignmentDirectional.centerStart,
            child: switch (post.state) {
              StoryState.failed => _StateLine(icon: 'alert', text: context.t('status.failed')),
              StoryState.sending => _StateLine(icon: 'clock', text: context.t('status.pending')),
              _ when post.views != null => Tap(
                  key: const ValueKey('story-views'),
                  // Who saw a public one is not known, only how many.
                  onTap: post.public ? null : () => showStoryViewers(context, post.id),
                  radius: BorderRadius.circular(22),
                  child: Container(
                    constraints: const BoxConstraints(minHeight: 44),
                    padding: const EdgeInsets.symmetric(horizontal: 8),
                    child: StoryCounts(views: post.views!, likes: post.likes ?? 0, color: Colors.white),
                  ),
                ),
              _ => const SizedBox(),
            },
          ),
        ),
        if (post.state == StoryState.failed)
          _round(context, key: const ValueKey('story-retry'), icon: 'refresh', tooltip: context.t('message.retry'), onPressed: _retry),
      ]);
}

/// How the sending of our own post is doing.
class _StateLine extends StatelessWidget {
  const _StateLine({required this.icon, required this.text});
  final String icon;
  final String text;

  @override
  Widget build(BuildContext context) => Row(mainAxisSize: MainAxisSize.min, children: [
        AppIcon(icon, size: 19, color: Colors.white),
        const SizedBox(width: 8),
        Flexible(child: Text(text, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(15, weight: 650, color: Colors.white))),
      ]);
}

/// Where a story's link leads: its host is always shown, so that nobody taps blindly.
class StoryLinkChip extends StatelessWidget {
  const StoryLinkChip({super.key, required this.uri, this.onTap, this.onRemove});
  final Uri uri;
  final VoidCallback? onTap;
  final VoidCallback? onRemove;

  @override
  Widget build(BuildContext context) => Row(mainAxisSize: MainAxisSize.min, children: [
        Flexible(
          child: Tap(
            onTap: onTap,
            color: context.tk.callBg.withValues(alpha: .7),
            radius: BorderRadius.circular(22),
            child: Container(
              constraints: const BoxConstraints(minHeight: 44),
              padding: EdgeInsetsDirectional.only(start: 14, end: onRemove == null ? 16 : 4),
              child: Row(mainAxisSize: MainAxisSize.min, children: [
                const AppIcon('link', size: 17, color: Colors.white),
                const SizedBox(width: 8),
                Flexible(child: Text(uri.host, textDirection: TextDirection.ltr, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(14, weight: 650, color: Colors.white))),
                if (onRemove != null) IconBtn('x', size: 40, iconSize: 15, round: true, color: Colors.white, tooltip: context.t('common.remove'), onPressed: onRemove),
              ]),
            ),
          ),
        ),
      ]);
}

/// Centered text that gets smaller instead of running out of its place.
class _FitText extends StatelessWidget {
  const _FitText(this.text, {required this.style});
  final String text;
  final TextStyle style;

  @override
  Widget build(BuildContext context) => LayoutBuilder(
        builder: (context, c) => FittedBox(
          fit: BoxFit.scaleDown,
          child: SizedBox(width: c.maxWidth, child: Text(text, textAlign: TextAlign.center, style: style)),
        ),
      );
}

class _TextStory extends StatelessWidget {
  const _TextStory({required this.post});
  final StoryPost post;

  @override
  Widget build(BuildContext context) {
    final bg = storyBackground(post.background);
    final mq = MediaQuery.of(context);
    return Container(
      color: bg,
      padding: EdgeInsets.fromLTRB(28, mq.padding.top + 90, 28, mq.padding.bottom + 150),
      alignment: Alignment.center,
      child: _FitText(post.text, style: ts(storyTextSize(post.text), weight: 800, color: storyInk(bg), height: 1.25, letterSpacing: -.4)),
    );
  }
}
