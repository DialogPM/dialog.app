// Stories kept in memory, for the tests of the screens.

import 'dart:async';

import 'package:flutter/foundation.dart';

import 'package:chatapp/core/models.dart' show StoryViewers;
import 'package:chatapp/state/stories.dart';

/// A post made [ago] and gone [lasts] after it was made. [public]: for everybody.
StoryPost fakePost(
  String id, {
  String author = 'a',
  StoryKind kind = StoryKind.text,
  String? text,
  String? link,
  String? localPath,
  String? thumbnail,
  bool seen = false,
  int? views,
  StoryState? state,
  Duration ago = const Duration(minutes: 12),
  Duration lasts = const Duration(hours: 24),
  bool public = false,
}) {
  final at = DateTime.now().subtract(ago).millisecondsSinceEpoch;
  return StoryPost(
    id: id,
    authorId: author,
    kind: kind,
    text: text ?? 'post $id',
    background: kind == StoryKind.text ? kStoryBackgrounds.first : null,
    link: link,
    localPath: localPath,
    thumbnail: thumbnail,
    createdAt: at,
    expiresAt: at + lasts.inMilliseconds,
    seen: seen,
    views: views,
    state: state,
    public: public,
    canLike: author != 'me' && !public,
  );
}

class FakeStoriesSource implements StoriesSource {
  FakeStoriesSource({List<StoryPost> mine = const [], List<StoryAuthor> authors = const [], List<int> publicDurations = const [], bool supported = true})
      : supported = ValueNotifier(supported),
        feed = ValueNotifier(StoryFeed(mine: mine, authors: authors, publicDurations: publicDurations));

  @override
  final ValueNotifier<bool> supported;
  @override
  final ValueNotifier<StoryFeed> feed;

  final drafts = <StoryDraft>[];
  final replies = <(String, String)>[];
  final downloads = <String>[];
  final retried = <String>[];

  /// Whose viewers were asked for.
  final asked = <String>[];
  StoryViewers seenBy = const StoryViewers();

  /// When set, every action fails with it.
  Object? failure;
  int _next = 0;

  Future<void> _check() async {
    if (failure != null) throw failure!;
  }

  void _change(StoryPost Function(StoryPost) f, String id) {
    final v = feed.value;
    feed.value = v.copyWith(authors: [
      for (final a in v.authors) a.withPosts([for (final p in a.posts) p.id == id ? f(p) : p]),
    ]);
  }

  @override
  Future<void> refresh() async {}

  @override
  void reset() => feed.value = StoryFeed.empty;

  @override
  Future<void> post(StoryDraft draft) async {
    await _check();
    drafts.add(draft);
    final p = fakePost('mine-${_next++}', author: 'me', kind: draft.kind, text: draft.text, link: draft.link, localPath: draft.photoPath ?? draft.videoPath, seen: true, ago: Duration.zero);
    feed.value = feed.value.copyWith(mine: [...feed.value.mine, p]);
  }

  @override
  Future<void> retry(String postId) async {
    await _check();
    retried.add(postId);
    feed.value = feed.value.copyWith(mine: [for (final p in feed.value.mine) p.id == postId ? p.copyWith(state: StoryState.sending) : p]);
  }

  @override
  Future<StoryViewers> viewers(String postId) async {
    asked.add(postId);
    await _check();
    return seenBy;
  }

  @override
  Future<void> delete(String postId) async {
    await _check();
    feed.value = feed.value.copyWith(mine: [for (final p in feed.value.mine) if (p.id != postId) p]);
  }

  @override
  Future<void> markSeen(StoryPost post) async {
    await _check();
    _change((p) => p.copyWith(seen: true), post.id);
  }

  @override
  Future<void> reply(StoryPost post, String text) async {
    await _check();
    replies.add((post.id, text));
  }

  @override
  Future<void> setLiked(StoryPost post, bool liked) async {
    await _check();
    _change((p) => p.copyWith(liked: liked), post.id);
  }

  @override
  Future<void> download(StoryPost post) async {
    downloads.add(post.id);
    await _check();
    _change((p) => p.copyWith(localPath: '/none/${post.id}.jpg'), post.id);
  }
}
