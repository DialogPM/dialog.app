// The video of a story: one player over one file, for the viewer (the core's encrypted file, played
// from a decrypted copy that goes with the player) and for the editor (the picked file, the chosen
// piece over and over).

import 'dart:async';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:video_player/video_player.dart';

import '../../l10n/i18n.dart';
import '../../services/media.dart';
import '../../state/inline_playback.dart';
import '../../state/stories.dart' show kStoryVideoMax;
import '../../widgets/ui.dart';

/// Whether the videos of stories are heard; kept until the app is closed.
final storySound = ValueNotifier(true);

/// A stand-in for the system's player in the tests; no copy of the file is made then.
@visibleForTesting
VideoPlayerController Function(String path)? debugStoryPlayer;

class StoryClip extends ChangeNotifier {
  /// [path]: a media file of the core.
  StoryClip.media(this.path)
      : _encrypted = true,
        _loop = false,
        // The core allows a received video to run over by a second.
        _limit = kStoryVideoMax + const Duration(seconds: 1) {
    _init();
  }

  /// [path]: a plain file, of any length. Plays [kStoryVideoMax] of it from [start], again and again.
  StoryClip.preview(this.path)
      : _encrypted = false,
        _loop = true,
        _limit = kStoryVideoMax {
    _init();
  }

  final String path;
  final bool _encrypted;
  final bool _loop;

  /// However long the file is, it is over after this.
  final Duration _limit;

  VideoPlayerController? _player;
  File? _copy;
  Duration _start = Duration.zero;
  bool _broken = false;
  bool _gone = false;

  /// Should play, as soon as it can.
  bool _wanted = false;
  bool _seeking = false;
  bool _seekAgain = false;

  VideoPlayerController? get player => _player;

  /// It cannot be played here.
  bool get failed => _broken || (_player?.value.hasError ?? false);

  bool get ready => _player != null && !failed;

  /// A picture of it is on screen: the still frame is no longer needed.
  bool get started => ready && (_player!.value.position > _start || _player!.value.isCompleted);

  /// Of the whole file; null until it is known.
  Duration? get length => ready && _player!.value.duration > Duration.zero ? _player!.value.duration : null;

  /// How much of what is to be seen was played, 0 to 1. It follows the player, so it stands still
  /// while the player waits.
  double get progress {
    if (!ready) return 0;
    final all = (length ?? _limit) - _start;
    final shown = all < _limit ? all : _limit;
    if (shown <= Duration.zero) return 0;
    return finished ? 1 : ((_player!.value.position - _start).inMilliseconds / shown.inMilliseconds).clamp(0.0, 1.0);
  }

  bool get finished => ready && !_seeking && (_player!.value.isCompleted || _player!.value.position - _start >= _limit);

  void _init() {
    storySound.addListener(_sound);
    unawaited(_open());
  }

  Future<void> _open() async {
    VideoPlayerController? player;
    try {
      final debug = debugStoryPlayer;
      if (debug == null && _encrypted) _copy = await exportMedia(path, 'story.mp4');
      if (_gone) return await _release(null);
      player = debug != null ? debug(path) : VideoPlayerController.file(_copy ?? File(path));
      await player.initialize();
      if (_gone) return await _release(player);
      await player.setVolume(storySound.value ? 1 : 0);
      if (_start > Duration.zero) await player.seekTo(_start);
      if (_gone) return await _release(player);
      _player = player..addListener(_moved);
      if (_wanted) play();
    } catch (e) {
      debugPrint('story video: $e');
      await _release(player);
      _broken = true;
    }
    if (!_gone) notifyListeners();
  }

  /// The player goes first: it still reads the copy.
  Future<void> _release(VideoPlayerController? player) async {
    final copy = _copy;
    _copy = null;
    try {
      await player?.dispose();
    } catch (e) {
      debugPrint('story video: $e');
    } finally {
      if (copy != null) await discardExport(copy);
    }
  }

  void _moved() {
    if (_gone) return;
    if (_loop && finished) unawaited(restart());
    notifyListeners();
  }

  void _sound() => unawaited(_player?.setVolume(storySound.value ? 1 : 0));

  void play() {
    _wanted = true;
    final p = _player;
    // A player asked to play at the end would start over by itself.
    if (p == null || _seeking || finished || p.value.isPlaying) return;
    takePlayback(this, pause);
    unawaited(p.play());
  }

  void pause() {
    _wanted = false;
    final p = _player;
    if (p != null && p.value.isPlaying) unawaited(p.pause());
  }

  /// Where the piece begins; the picture goes there.
  set start(Duration at) {
    _start = at;
    unawaited(restart());
  }

  /// Back to the beginning, playing if it should.
  Future<void> restart() async {
    final p = _player;
    if (p == null) return;
    _seekAgain = true;
    // One at a time: a finger on the slider asks faster than the player answers.
    if (_seeking) return;
    _seeking = true;
    try {
      while (_seekAgain && !_gone) {
        _seekAgain = false;
        await p.seekTo(_start);
      }
    } catch (e) {
      debugPrint('story video: $e');
    } finally {
      _seeking = false;
    }
    if (!_gone && _wanted) play();
  }

  @override
  void dispose() {
    _gone = true;
    storySound.removeListener(_sound);
    releasePlayback(this);
    final p = _player;
    _player = null;
    // While it is being opened, _open cleans up after itself.
    if (p != null) {
      p.removeListener(_moved);
      unawaited(_release(p));
    }
    super.dispose();
  }
}

/// The picture of [clip], over its still frame ([poster]) until it moves. [over]: what stands on top
/// until then.
class StoryClipView extends StatelessWidget {
  const StoryClipView({super.key, required this.clip, this.poster, this.over});
  final StoryClip? clip;
  final ImageProvider? poster;
  final Widget? over;

  @override
  Widget build(BuildContext context) => ListenableBuilder(
        listenable: clip ?? const AlwaysStoppedAnimation(0),
        builder: (context, _) {
          final c = clip;
          final started = c?.started ?? false;
          final v = c?.player?.value;
          return Stack(fit: StackFit.expand, children: [
            if (poster != null && !started) Image(key: const ValueKey('story-poster'), image: poster!, fit: BoxFit.contain, gaplessPlayback: true, errorBuilder: (_, _, _) => const SizedBox()),
            // Before its first picture the player is black: kept in place, not seen.
            if (v != null && !c!.failed)
              Opacity(
                opacity: started ? 1 : 0,
                child: Center(child: AspectRatio(aspectRatio: v.aspectRatio, child: VideoPlayer(c.player!))),
              ),
            if (!started && over != null) over!,
          ]);
        },
      );
}

class StorySoundButton extends StatelessWidget {
  const StorySoundButton({super.key, this.bg});
  final Color? bg;

  @override
  Widget build(BuildContext context) => ValueListenableBuilder(
        valueListenable: storySound,
        builder: (context, on, _) => IconBtn(
          on ? 'speaker' : 'speakeroff',
          key: const ValueKey('story-sound'),
          size: 44,
          iconSize: 22,
          round: bg != null,
          bg: bg,
          color: Colors.white,
          tooltip: context.t(on ? 'stories.soundOff' : 'stories.soundOn'),
          onPressed: () => storySound.value = !on,
        ),
      );
}
