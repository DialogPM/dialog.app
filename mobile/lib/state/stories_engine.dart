// The stories of the core (crates/chat-core/src/engine/stories.rs) as [StoriesSource].

import 'dart:async';
import 'dart:io';
import 'dart:ui' as ui;

import 'package:flutter/foundation.dart';

import '../app/globals.dart' show store;
import '../core/backend.dart';
import '../core/models.dart';
import '../services/media.dart';
import 'stories.dart';

/// "#rrggbb" (what the core speaks) as an opaque ARGB color; null when it is not one.
int? storyColor(String? hex) {
  if (hex == null || !RegExp(r'^#[0-9a-fA-F]{6}$').hasMatch(hex)) return null;
  return 0xFF000000 | int.parse(hex.substring(1), radix: 16);
}

/// An ARGB color as "#rrggbb"; the alpha is dropped.
String storyHex(int argb) => '#${(argb & 0xFFFFFF).toRadixString(16).padLeft(6, '0')}';

StoryPost storyPostFrom(Story s) => StoryPost(
      id: s.id,
      authorId: s.authorId,
      kind: switch (s.kind) { 'photo' => StoryKind.photo, 'video' => StoryKind.video, _ => StoryKind.text },
      text: s.text ?? '',
      background: storyColor(s.background),
      link: s.link,
      localPath: s.photo?.localPath,
      thumbnail: s.photo?.thumbnail,
      durationMs: s.photo?.durationMs,
      photoFailed: s.photo?.downloadState == 'failed',
      createdAt: s.createdAt,
      expiresAt: s.expiresAt,
      seen: s.seen,
      liked: s.liked,
      views: s.views,
      likes: s.likes,
      public: s.public,
      canLike: s.canLike,
      state: switch (s.state) {
        'sending' => StoryState.sending,
        'sent' => StoryState.sent,
        'failed' => StoryState.failed,
        _ => null,
      },
    );

StoryFeed storyFeedFrom(Stories s) => StoryFeed(
      publicDurations: s.canPostPublic ? s.publicDurations : const [],
      mine: [for (final p in s.mine) storyPostFrom(p)],
      authors: [
        for (final a in s.authors)
          if (a.stories.isNotEmpty)
            StoryAuthor(accountId: a.accountId, name: a.name, avatarPath: a.avatarPath, official: a.official, posts: [for (final p in a.stories) storyPostFrom(p)]),
      ],
    );

/// Whether the core reads this picture itself (JPEG, PNG, GIF, WebP), from its first bytes. It
/// refuses the others as a story, HEIC first of all.
bool coreReadsImage(List<int> head) {
  bool at(int i, List<int> b) => head.length >= i + b.length && listEquals(head.sublist(i, i + b.length), b);
  return at(0, const [0xFF, 0xD8, 0xFF]) ||
      at(0, const [0x89, 0x50, 0x4E, 0x47]) ||
      at(0, const [0x47, 0x49, 0x46, 0x38]) ||
      (at(0, const [0x52, 0x49, 0x46, 0x46]) && at(8, const [0x57, 0x45, 0x42, 0x50]));
}

/// Longest side of a converted photo, the same as of a chat photo in standard quality.
const _convertedSide = 2560;

/// A temporary copy of [path] that the core can read, decoded by the system; null when the file
/// is good as it is. The copy is a PNG, so nothing is lost twice: the core writes the final JPEG,
/// smaller and without metadata, like for a chat photo.
Future<String?> convertStoryPhoto(String path) async {
  final file = await File(path).open();
  final Uint8List head;
  try {
    head = await file.read(16);
  } finally {
    await file.close();
  }
  if (coreReadsImage(head)) return null;
  final buffer = await ui.ImmutableBuffer.fromUint8List(await File(path).readAsBytes());
  // The buffer is disposed by the codec.
  final codec = await ui.instantiateImageCodecWithSize(buffer, getTargetSize: (w, h) {
    if (!imageSizeAllowed(w, h)) throw const CoreError('invalid_input', 'the photo is too large');
    if (w <= _convertedSide && h <= _convertedSide) return const ui.TargetImageSize();
    return w >= h ? const ui.TargetImageSize(width: _convertedSide) : const ui.TargetImageSize(height: _convertedSide);
  });
  ui.Image? image;
  try {
    image = (await codec.getNextFrame()).image;
    final png = await image.toByteData(format: ui.ImageByteFormat.png);
    if (png == null) throw const CoreError('invalid_input', 'the photo could not be converted');
    final out = await appTempPath('story.png');
    await File(out).writeAsBytes(png.buffer.asUint8List(png.offsetInBytes, png.lengthInBytes), flush: true);
    return out;
  } finally {
    image?.dispose();
    codec.dispose();
  }
}

class EngineStoriesSource implements StoriesSource {
  /// [convert]: see [convertStoryPhoto].
  EngineStoriesSource(this._backend, {this._convert = convertStoryPhoto}) {
    _sub = _backend.onStoriesChanged.listen((_) => unawaited(_reread()));
  }

  final Backend _backend;
  final Future<String?> Function(String path) _convert;
  late final StreamSubscription<void> _sub;

  final _supported = ValueNotifier(false);
  final _feed = ValueNotifier(StoryFeed.empty);

  @override
  ValueListenable<bool> get supported => _supported;

  @override
  ValueListenable<StoryFeed> get feed => _feed;

  Future<void>? _reading;
  bool _again = false;

  /// Changes with the account: an answer about the one before is dropped.
  int _session = 0;

  void dispose() => unawaited(_sub.cancel());

  /// One read at a time; whoever asks meanwhile gets the read after it.
  @override
  Future<void> refresh() {
    if (_reading != null) {
      _again = true;
      return _reading!;
    }
    return _reading = _read();
  }

  Future<void> _read() async {
    try {
      while (true) {
        _again = false;
        final session = _session;
        try {
          final s = await _backend.storiesFeed();
          if (session == _session) {
            _supported.value = s.supported;
            _feed.value = storyFeedFrom(s);
          }
        } catch (_) {
          if (!_again) rethrow;
        }
        if (!_again) return;
      }
    } finally {
      _reading = null;
    }
  }

  /// [refresh] where nobody waits for the answer, or where what was asked for is already done.
  Future<void> _reread() => refresh().catchError((Object e) => debugPrint('stories: $e'));

  @override
  void reset() {
    _session++;
    _supported.value = false;
    _feed.value = StoryFeed.empty;
  }

  /// Refused: we may no longer post for everybody. The feed then says so to the screens.
  Future<void> _rightLost(Object e) async {
    if (e is CoreError && e.code == 'forbidden') await _reread();
  }

  @override
  Future<void> post(StoryDraft draft) async {
    final photo = draft.photoPath;
    final video = draft.videoPath;
    final converted = photo == null ? null : await _convert(photo);
    try {
      await _backend.storyPost(
        kind: draft.kind.name,
        text: draft.text.isEmpty ? null : draft.text,
        background: draft.background == null ? null : storyHex(draft.background!),
        link: draft.link,
        photoPath: converted ?? photo,
        video: video == null ? null : (path: video, width: draft.width, height: draft.height, thumbnail: draft.thumbnail),
        publicFor: draft.publicFor,
      );
    } catch (e) {
      await _rightLost(e);
      rethrow;
    } finally {
      if (converted != null) unawaited(deleteTempCopy(converted));
    }
    await _reread();
  }

  @override
  Future<void> retry(String postId) async {
    try {
      await _backend.storyRetry(postId);
    } catch (e) {
      await _rightLost(e);
      rethrow;
    }
    await _reread();
  }

  @override
  Future<void> delete(String postId) async {
    await _backend.storyDelete(postId);
    await _reread();
  }

  @override
  Future<void> markSeen(StoryPost post) async {
    await _backend.storyMarkSeen(post.id);
    await _reread();
  }

  @override
  Future<void> reply(StoryPost post, String text) async => store.upsertMessage(await _backend.storyReply(post.id, text));

  @override
  Future<void> setLiked(StoryPost post, bool liked) async {
    await _backend.storyLike(post.id, liked);
    await _reread();
  }

  @override
  Future<void> download(StoryPost post) async {
    await _backend.storyDownload(post.id);
    await _reread();
  }

  @override
  Future<StoryViewers> viewers(String postId) => _backend.storyViewers(postId);
}
