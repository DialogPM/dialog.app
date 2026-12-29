// The Stories tab: our own story, then whoever posts for everybody, the friends with something new
// and those already seen.
// On screen only while there are stories (state/stories.dart, StoriesSource.supported): the tab
// itself is not there otherwise (features/home/home_shell.dart).

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../app/globals.dart';
import '../../l10n/i18n.dart';
import '../../services/files.dart';
import '../../state/stories.dart';
import '../../state/store.dart';
import '../../theme/app_theme.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/official_badge.dart';
import '../../widgets/ui.dart';
import 'story_edit.dart';
import 'story_view.dart';
import 'story_widgets.dart';

class StoriesPane extends ConsumerStatefulWidget {
  const StoriesPane({super.key});

  @override
  ConsumerState<StoriesPane> createState() => _StoriesPaneState();
}

class _StoriesPaneState extends ConsumerState<StoriesPane> {
  // Keeps "12 min ago" right and drops what expired.
  late final Timer _minute;

  @override
  void initState() {
    super.initState();
    _minute = Timer.periodic(const Duration(minutes: 1), (_) {
      if (mounted) setState(() {});
    });
  }

  @override
  void dispose() {
    _minute.cancel();
    super.dispose();
  }

  /// The camera at once; without one (a computer) the page that offers the ways to make a story.
  Future<void> _camera() async {
    if (!isMobilePlatform) return openNewStory(context);
    final photo = await takePhoto();
    if (photo == null) return;
    if (mounted) {
      unawaited(openStoryEditor(context, photo: photo));
    } else {
      discardPicked([photo]);
    }
  }

  @override
  Widget build(BuildContext context) => ListenableBuilder(
        listenable: stories.feed,
        builder: (context, _) => _content(context),
      );

  Widget _content(BuildContext context) {
    final t = context.tk;
    // Somebody blocked disappears from here at once, whatever the engine still holds.
    final contacts = ref.watch(storeProvider.select((s) => s.contacts));
    final live = stories.feed.value.live(storyNow());
    final feed = live.copyWith(authors: [for (final a in live.authors) if (!(contacts[a.accountId]?.blocked ?? false)) a]);
    final (:public, :fresh, :seen) = feed.grouped();
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Padding(
        padding: const EdgeInsets.fromLTRB(20, 12, 14, 6),
        child: ConstrainedBox(
          constraints: const BoxConstraints(minHeight: 40),
          child: Row(children: [
            Expanded(child: Text(context.t('mobile.story.title'), style: ts(25, weight: 750, color: t.ink, letterSpacing: -.6))),
            IconBtn('plus', round: true, iconSize: 21, bg: t.accent, color: t.onAccent, tooltip: context.t('mobile.story.newTitle'), onPressed: () => openNewStory(context)),
          ]),
        ),
      ),
      Expanded(
        child: RefreshIndicator(
          onRefresh: () => stories.refresh().catchError((Object e) => debugPrint('stories: $e')),
          child: ListView(padding: const EdgeInsets.only(bottom: 16), children: [
            _MyStory(mine: feed.mine, onCamera: _camera),
            if (feed.authors.isEmpty) _Empty(context.t('mobile.story.empty')),
            for (final (label, authors) in [('stories.public', public), ('mobile.story.new', fresh), ('mobile.story.seen', seen)])
              if (authors.isNotEmpty) ...[
                _Label(context.t(label)),
                for (var i = 0; i < authors.length; i++) _AuthorRow(author: authors[i], onTap: () => openStoryViewer(context, authors: authors, index: i)),
              ],
            _Note(icon: 'lock', text: context.t('mobile.story.footer')),
            if (feed.canPostPublic || public.isNotEmpty || feed.mine.any((p) => p.public)) _Note(icon: 'globe', text: context.t('stories.publicNote')),
          ]),
        ),
      ),
    ]);
  }
}

/// Who sees the stories, under the list.
class _Note extends StatelessWidget {
  const _Note({required this.icon, required this.text});
  final String icon;
  final String text;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return Padding(
      padding: const EdgeInsets.fromLTRB(20, 14, 20, 0),
      child: Text.rich(
        TextSpan(children: [
          WidgetSpan(alignment: PlaceholderAlignment.middle, child: Padding(padding: const EdgeInsetsDirectional.only(end: 6), child: AppIcon(icon, size: 13, color: t.faint))),
          TextSpan(text: text),
        ]),
        textAlign: TextAlign.center,
        style: ts(12, color: t.faint, height: 1.4),
      ),
    );
  }
}

class _Label extends StatelessWidget {
  const _Label(this.text);
  final String text;

  @override
  Widget build(BuildContext context) => Padding(
        padding: const EdgeInsets.fromLTRB(20, 16, 20, 4),
        child: Semantics(header: true, child: Text(text.toUpperCase(), style: ts(12, weight: 700, color: context.tk.muted, letterSpacing: .7))),
      );
}

class _Empty extends StatelessWidget {
  const _Empty(this.text);
  final String text;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return Padding(
      padding: const EdgeInsets.fromLTRB(28, 48, 28, 24),
      child: Column(children: [
        AppIcon('stories', size: 30, color: t.faint),
        const SizedBox(height: 12),
        Text(text, textAlign: TextAlign.center, style: ts(14, color: t.muted, height: 1.45)),
      ]),
    );
  }
}

/// Our own story: opens it when there is one, otherwise starts a new one.
class _MyStory extends ConsumerWidget {
  const _MyStory({required this.mine, required this.onCamera});
  final List<StoryPost> mine;
  final VoidCallback onCamera;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final t = context.tk;
    final profile = ref.watch(storeProvider.select((s) => s.profile));
    final name = (profile?.name.isNotEmpty ?? false) ? profile!.name : '?';
    final avatar = Avatar(name: name, path: profile?.avatarPath, seed: 'me', size: mine.isEmpty ? 52 : 44);
    final failed = mine.any((p) => p.state == StoryState.failed);
    final sending = mine.any((p) => p.state == StoryState.sending);
    void open() {
      if (mine.isEmpty) return openNewStory(context);
      openMyStories(context, mine);
    }

    return Padding(
      padding: const EdgeInsets.fromLTRB(16, 6, 16, 0),
      child: Tap(
        key: const ValueKey('my-story'),
        onTap: open,
        color: t.sunk,
        radius: BorderRadius.circular(t.rCard),
        padding: const EdgeInsets.all(12),
        child: Row(children: [
          Stack(clipBehavior: Clip.none, children: [
            if (mine.isEmpty) avatar else StoryRing(segments: mine.length, seen: false, size: 52, child: avatar),
            PositionedDirectional(
              end: -3,
              bottom: -3,
              child: Container(
                width: 22,
                height: 22,
                decoration: BoxDecoration(color: t.accent, shape: BoxShape.circle, border: Border.all(color: t.sunk, width: 2)),
                child: Center(child: AppIcon('plus', size: 12, strokeWidth: 2.8, color: t.onAccent)),
              ),
            ),
          ]),
          const SizedBox(width: 12),
          Expanded(
            child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
              Text(context.t('mobile.story.mine'), maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(15.5, weight: 700, color: t.ink)),
              const SizedBox(height: 2),
              Text(
                mine.isEmpty
                    ? context.t('mobile.story.mineHint')
                    : failed
                        ? context.t('status.failed')
                        : '${sending ? context.t('status.pending') : storyAgo(context, mine.last.createdAt)} · ${mine.length}',
                style: ts(13, color: failed ? t.danger : t.muted),
              ),
              if (mine.any((p) => p.public)) Padding(padding: const EdgeInsets.only(top: 3), child: StoryPublicMark(color: t.muted)),
            ]),
          ),
          const SizedBox(width: 8),
          IconBtn('camera', size: 44, iconSize: 21, round: true, bg: t.pane, tooltip: context.t('mobile.takePhoto'), onPressed: onCamera),
        ]),
      ),
    );
  }
}

class _AuthorRow extends StatelessWidget {
  const _AuthorRow({required this.author, required this.onTap});
  final StoryAuthor author;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final kind = storyKindLabel(context, author.latest);
    final ago = storyAgo(context, author.latest.createdAt);
    return Padding(
      padding: EdgeInsets.symmetric(horizontal: t.rowMx),
      child: Semantics(
        button: true,
        excludeSemantics: true,
        onTap: onTap,
        label: [
          author.name,
          if (hasOfficialLabel(author.official)) context.t('mobile.official.label', args: {'label': author.official!.trim()}),
          if (author.public) context.t('stories.public'),
          '${author.posts.length}',
          ago,
          kind.label,
        ].join(', '),
        child: Tap(
          key: ValueKey('story-author-${author.accountId}'),
          onTap: onTap,
          radius: BorderRadius.circular(t.rowRadius),
          padding: EdgeInsets.symmetric(horizontal: t.rowPx, vertical: 6),
          child: Row(children: [
            StoryRing(segments: author.posts.length, seen: !author.hasNew, child: Avatar(name: author.name, path: author.avatarPath, seed: author.accountId, size: 50)),
            const SizedBox(width: 12),
            Expanded(
              child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                Row(children: [
                  Flexible(child: Text(author.name, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(15.5, weight: author.hasNew ? 700 : 600, color: t.ink))),
                  OfficialBadge(author.official),
                ]),
                const SizedBox(height: 3),
                Row(children: [
                  Flexible(child: Text('$ago · ', maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(13, color: t.muted))),
                  AppIcon(kind.icon, size: 14, color: t.muted),
                  const SizedBox(width: 6),
                  Flexible(child: Text(kind.label, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(13, color: t.muted))),
                ]),
              ]),
            ),
            const SizedBox(width: 8),
            Text('${author.posts.length}', style: ts(12, weight: 600, color: t.faint)),
          ]),
        ),
      ),
    );
  }
}
