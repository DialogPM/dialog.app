// Stories: posts (a photo, a short video or a text, each with an optional link) that friends see for 24 hours, or,
// from an account the server's operator allows it, every user for up to a week.
// The screens (features/stories/) talk only to [StoriesSource]; which implementation is behind it
// is decided in one place, [stories].

import 'dart:async';

import 'package:flutter/foundation.dart';

import '../core/models.dart' show StoryViewers;

/// Longest text of a text story, and longest caption of a photo or video, in Unicode characters.
const kStoryTextMax = 500;

/// Longest link a story carries.
const kStoryLinkMax = 2048;

/// Backgrounds of a text story (ARGB), all dark enough for white text.
const kStoryBackgrounds = [0xFF0B6B52, 0xFF1F4E79, 0xFF5B3A8C, 0xFF8C2F4B, 0xFF7A4A12, 0xFF2B2F33];

/// Longest video of a story, and its largest file: the core refuses more
/// (crates/chat-core/src/engine/stories.rs).
const kStoryVideoMax = Duration(seconds: 30);
const kStoryVideoMaxBytes = 24 * 1024 * 1024;

/// A file is allowed to run over [kStoryVideoMax] by this much: a cut ends on a whole picture and
/// its sound a little after. The core allows the same when posting.
const kStoryVideoSlack = Duration(milliseconds: 500);

enum StoryKind { photo, video, text }

/// Whether one of our own posts went out.
enum StoryState { sending, sent, failed }

@immutable
class StoryPost {
  const StoryPost({
    required this.id,
    required this.authorId,
    required this.kind,
    this.text = '',
    this.background,
    this.link,
    this.localPath,
    this.thumbnail,
    this.durationMs,
    this.photoFailed = false,
    required this.createdAt,
    required this.expiresAt,
    this.seen = false,
    this.liked = false,
    this.views,
    this.likes,
    this.state,
    this.public = false,
    this.canLike = true,
  });

  final String id;

  /// Account id of whoever posted it.
  final String authorId;
  final StoryKind kind;

  /// The text of a text story, or the caption of a photo or video (may be empty).
  final String text;

  /// Background of a text story (ARGB); null on the others.
  final int? background;

  /// As the author sent it: the screens open it only when [storyLink] accepts it.
  final String? link;

  /// The photo or video on this device (a media file of the core, or a plain file); null until
  /// [StoriesSource.download] brought it.
  final String? localPath;

  /// Tiny preview of the photo or a still frame of the video, as a data: URL.
  final String? thumbnail;

  /// How long the video is, as its author's app said until the file is here.
  final int? durationMs;

  /// The last try to bring the photo or video failed.
  final bool photoFailed;

  /// Milliseconds since the epoch, in this device's clock.
  final int createdAt;
  final int expiresAt;

  /// We have seen it (always true on our own).
  final bool seen;
  final bool liked;

  /// How many people saw our own post; null when unknown.
  final int? views;

  /// How many people like our own post; null when unknown.
  final int? likes;

  /// Our own posts only.
  final StoryState? state;

  /// Every user of the server sees it, not only friends.
  final bool public;

  /// We may like it (someone else's, and not a public one).
  final bool canLike;

  /// What it shows is in this post itself or already on this device.
  bool get isHere => kind == StoryKind.text || localPath != null;

  bool isLive(int now) => expiresAt > now;

  StoryPost copyWith({String? localPath, bool? seen, bool? liked, int? views, StoryState? state}) => StoryPost(
        id: id,
        authorId: authorId,
        kind: kind,
        text: text,
        background: background,
        link: link,
        localPath: localPath ?? this.localPath,
        thumbnail: thumbnail,
        durationMs: durationMs,
        photoFailed: photoFailed,
        createdAt: createdAt,
        expiresAt: expiresAt,
        seen: seen ?? this.seen,
        liked: liked ?? this.liked,
        views: views ?? this.views,
        likes: likes,
        state: state ?? this.state,
        public: public,
        canLike: canLike,
      );
}

/// Someone with at least one post, oldest post first.
@immutable
class StoryAuthor {
  const StoryAuthor({required this.accountId, required this.name, this.avatarPath, this.official, required this.posts});

  final String accountId;
  final String name;
  final String? avatarPath;

  /// Badge label of an official account, null otherwise.
  final String? official;
  final List<StoryPost> posts;

  StoryAuthor withPosts(List<StoryPost> posts) => StoryAuthor(accountId: accountId, name: name, avatarPath: avatarPath, official: official, posts: posts);

  bool get hasNew => posts.any((p) => !p.seen);

  /// Has a post that everybody sees.
  bool get public => posts.any((p) => p.public);
  StoryPost get latest => posts.last;

  /// Where the viewer starts: the first post not seen yet, or the first one.
  int get startIndex {
    final i = posts.indexWhere((p) => !p.seen);
    return i < 0 ? 0 : i;
  }
}

@immutable
class StoryFeed {
  const StoryFeed({this.mine = const [], this.authors = const [], this.publicDurations = const []});

  /// Our own posts, oldest first.
  final List<StoryPost> mine;

  /// People with posts, in the order of the engine: see [grouped].
  final List<StoryAuthor> authors;

  /// How long a post for everybody may last (seconds, shortest first); empty when we may not
  /// post one.
  final List<int> publicDurations;

  bool get canPostPublic => publicDurations.isNotEmpty;

  StoryFeed copyWith({List<StoryPost>? mine, List<StoryAuthor>? authors, List<int>? publicDurations}) =>
      StoryFeed(mine: mine ?? this.mine, authors: authors ?? this.authors, publicDurations: publicDurations ?? this.publicDurations);

  static const empty = StoryFeed();

  /// Without what has expired at [now].
  StoryFeed live(int now) => copyWith(
        mine: [for (final p in mine) if (p.isLive(now)) p],
        authors: [
          for (final a in authors)
            if (a.posts.any((p) => p.isLive(now)))
              a.withPosts([for (final p in a.posts) if (p.isLive(now)) p]),
        ],
      );

  /// The parts of the list: whoever posts for everybody, then the friends with something not seen
  /// yet, then the others. Each keeps the engine's order (something new first, then the latest).
  ({List<StoryAuthor> public, List<StoryAuthor> fresh, List<StoryAuthor> seen}) grouped() => (
        public: [for (final a in authors) if (a.public) a],
        fresh: [for (final a in authors) if (!a.public && a.hasNew) a],
        seen: [for (final a in authors) if (!a.public && !a.hasNew) a],
      );

  StoryPost? post(String id) {
    for (final p in mine) {
      if (p.id == id) return p;
    }
    for (final a in authors) {
      for (final p in a.posts) {
        if (p.id == id) return p;
      }
    }
    return null;
  }
}

/// A story about to be posted: to all friends and for 24 hours, or to everybody.
@immutable
class StoryDraft {
  const StoryDraft.photo({required String path, this.text = '', this.link, this.publicFor})
      : kind = StoryKind.photo,
        photoPath = path,
        videoPath = null,
        width = null,
        height = null,
        thumbnail = null,
        background = null;

  /// [width] and [height]: of the picture as it is shown. [thumbnail]: a still frame (data: URL)
  /// that stands for the video until it is here.
  const StoryDraft.video({required String path, this.width, this.height, this.thumbnail, this.text = '', this.link})
      : kind = StoryKind.video,
        videoPath = path,
        photoPath = null,
        background = null,
        publicFor = null;

  const StoryDraft.text({required this.text, required int this.background, this.link, this.publicFor})
      : kind = StoryKind.text,
        photoPath = null,
        videoPath = null,
        width = null,
        height = null,
        thumbnail = null;

  final StoryKind kind;

  /// The picked photo, a plain file. It may be deleted once [StoriesSource.post] completes.
  final String? photoPath;

  /// The same for the video, already cut to [kStoryVideoMax].
  final String? videoPath;
  final int? width;
  final int? height;
  final String? thumbnail;

  /// The text, or the caption.
  final String text;
  final int? background;
  final String? link;

  /// Every user of the server sees it for this many seconds, one of
  /// [StoryFeed.publicDurations]; null: friends see it for 24 hours. Never a video: the server
  /// takes only texts and photos for everybody.
  final int? publicFor;
}

/// Everything the screens need from whatever keeps the stories. The actions throw on failure and
/// change [feed] when they succeed.
abstract class StoriesSource {
  /// The server offers stories. False: the tab is not there and nothing else speaks of stories,
  /// except a message that answered one. It can change at any time, both ways.
  ValueListenable<bool> get supported;

  ValueListenable<StoryFeed> get feed;

  /// Reads the feed again (the session started, the tab was opened).
  Future<void> refresh();

  /// The session ended or another account was opened: forgets everything shown so far.
  void reset();

  Future<void> post(StoryDraft draft);

  /// Sends again one of our own posts that failed.
  Future<void> retry(String postId);

  /// Deletes one of our own posts for everyone.
  Future<void> delete(String postId);

  Future<void> markSeen(StoryPost post);

  /// Sends [text] to the author as a private message about [post].
  Future<void> reply(StoryPost post, String text);

  Future<void> setLiked(StoryPost post, bool liked);

  /// Brings the photo or video to this device; [feed] then has the post with its [StoryPost.localPath].
  Future<void> download(StoryPost post);

  /// Who saw one of our own posts, and who likes it.
  Future<StoryViewers> viewers(String postId);
}

/// No stories: the engine does not offer them.
class UnavailableStoriesSource implements StoriesSource {
  UnavailableStoriesSource();

  @override
  final ValueListenable<bool> supported = ValueNotifier(false);

  @override
  final ValueListenable<StoryFeed> feed = ValueNotifier(StoryFeed.empty);

  @override
  Future<void> refresh() async {}

  @override
  void reset() {}

  Future<T> _no<T>() => Future.error(UnsupportedError('stories are not available'));

  @override
  Future<void> post(StoryDraft draft) => _no();

  @override
  Future<void> retry(String postId) => _no();

  @override
  Future<void> delete(String postId) => _no();

  @override
  Future<void> markSeen(StoryPost post) => _no();

  @override
  Future<void> reply(StoryPost post, String text) => _no();

  @override
  Future<void> setLiked(StoryPost post, bool liked) => _no();

  @override
  Future<void> download(StoryPost post) => _no();

  @override
  Future<StoryViewers> viewers(String postId) => _no();
}

/// The source the app uses; set before the first screen is built.
StoriesSource stories = UnavailableStoriesSource();

/// The web address in [raw], or null when it is not one a story may carry: only http and https,
/// with a host and without a user name in front of it (which would hide the real host). An address
/// typed without a scheme gets https.
Uri? storyLink(String? raw) {
  var s = raw?.trim() ?? '';
  if (s.isEmpty || s.length > kStoryLinkMax || s.contains(RegExp(r'\s'))) return null;
  if (!s.contains('://')) s = 'https://$s';
  final uri = Uri.tryParse(s);
  if (uri == null || (uri.scheme != 'http' && uri.scheme != 'https') || uri.userInfo.isNotEmpty) return null;
  if (!RegExp(r'^[^.]+(\.[^.]+)+$').hasMatch(uri.host)) return null;
  return uri;
}
