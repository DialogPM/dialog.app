// Full-screen video player for a received or sent video, or the one of a notice: play / pause,
// seek, share.
//
// Media files are encrypted at rest, and the system player needs a real file: the video plays
// from a temporary decrypted copy that is deleted when the viewer closes (and by the sweep at
// the next start if the app is killed meanwhile).

import 'dart:async';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:video_player/video_player.dart';

import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../services/media.dart';
import '../../services/video_frame.dart';
import '../../theme/app_theme.dart';
import '../../util/format.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/ui.dart';
import 'attachments.dart';

void openVideoViewer(BuildContext context, Message message, Attachment a) {
  final path = a.localPath;
  if (path != null && !File(path).existsSync()) {
    showPlaybackFailure(message, a, tr('mobile.videoFailed'));
    return;
  }
  openVideoFile(
    context,
    path: path,
    fileName: a.fileName,
    title: message.outgoing ? context.t('common.you') : message.senderName,
    at: message.sentAt,
    onShare: () => shareAttachment(message, a),
    onCopy: (path) => storeFrameOfOpenVideo(message, a, path),
  );
}

/// Plays one of our (encrypted) media files; [title] and [at] say whose it is and from when.
/// [onCopy] gets the path of the decrypted copy once it plays; the copy goes with the viewer.
void openVideoFile(BuildContext context,
    {required String? path, required String fileName, required String title, required int at, required VoidCallback onShare, Future<void> Function(String path)? onCopy}) {
  Navigator.of(context).push(PageRouteBuilder<void>(
    opaque: false,
    barrierColor: Colors.black,
    pageBuilder: (_, _, _) => VideoViewer(path: path, fileName: fileName, title: title, at: at, onShare: onShare, onCopy: onCopy),
    transitionsBuilder: (_, anim, _, child) => FadeTransition(opacity: anim, child: child),
  ));
}

class VideoViewer extends StatefulWidget {
  const VideoViewer({super.key, required this.path, required this.fileName, required this.title, required this.at, required this.onShare, this.onCopy});
  final String? path;
  final String fileName;
  final String title;
  final int at;
  final VoidCallback onShare;
  final Future<void> Function(String path)? onCopy;

  @override
  State<VideoViewer> createState() => _VideoViewerState();
}

class _VideoViewerState extends State<VideoViewer> {
  VideoPlayerController? _video;
  File? _file;
  bool _failed = false;
  bool _closed = false;
  bool _controls = true;
  Timer? _hide;

  @override
  void initState() {
    super.initState();
    unawaited(_open());
  }

  Future<void> _open() async {
    final path = widget.path;
    if (path == null) {
      setState(() => _failed = true);
      return;
    }
    try {
      final f = await exportMedia(path, widget.fileName.isEmpty ? 'video.mp4' : widget.fileName);
      _file = f;
      if (_closed) return await _cleanup();
      final c = VideoPlayerController.file(f);
      _video = c;
      await c.initialize();
      if (_closed) return await _cleanup();
      c.addListener(_onVideo);
      await c.play();
      _hideSoon();
      if (mounted) setState(() {});
      if (!_closed) unawaited(widget.onCopy?.call(f.path));
    } catch (e) {
      debugPrint('video: $e');
      if (_closed) return await _cleanup();
      if (mounted) setState(() => _failed = true);
    }
  }

  void _onVideo() {
    if (!mounted) return;
    final v = _video?.value;
    // At the end the controls come back, ready to play again.
    if (v != null && v.isInitialized && !v.isPlaying && v.position >= v.duration) {
      _hide?.cancel();
      _controls = true;
    }
    setState(() {});
  }

  void _hideSoon() {
    _hide?.cancel();
    _hide = Timer(const Duration(seconds: 3), () {
      if (mounted && (_video?.value.isPlaying ?? false)) setState(() => _controls = false);
    });
  }

  void _toggleControls() {
    setState(() => _controls = !_controls);
    if (_controls) _hideSoon();
  }

  Future<void> _playPause() async {
    final c = _video;
    if (c == null || !c.value.isInitialized) return;
    if (c.value.isPlaying) {
      _hide?.cancel();
      await c.pause();
    } else {
      if (c.value.position >= c.value.duration) await c.seekTo(Duration.zero);
      await c.play();
      _hideSoon();
    }
  }

  Future<void> _cleanup() async {
    _hide?.cancel();
    final c = _video;
    _video = null;
    if (c != null) {
      c.removeListener(_onVideo);
      await c.dispose();
    }
    final f = _file;
    _file = null;
    if (f != null) await discardExport(f);
  }

  @override
  void dispose() {
    _closed = true;
    unawaited(_cleanup());
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final c = _video;
    final ready = c != null && c.value.isInitialized;
    final Widget body;
    if (_failed) {
      body = Padding(
        padding: const EdgeInsets.all(28),
        child: Column(mainAxisSize: MainAxisSize.min, children: [
          Text(context.t('mobile.videoFailed'), textAlign: TextAlign.center, style: ts(15, color: Colors.white70)),
          const SizedBox(height: 16),
          Btn(label: context.t('mobile.share'), onPressed: widget.onShare),
        ]),
      );
    } else if (!ready) {
      body = const SizedBox(width: 30, height: 30, child: CircularProgressIndicator(strokeWidth: 2.5, color: Colors.white70));
    } else {
      body = AspectRatio(aspectRatio: c.value.aspectRatio, child: VideoPlayer(c));
    }
    final pos = ready ? c.value.position : Duration.zero;
    final dur = ready ? c.value.duration : Duration.zero;
    final ended = ready && !c.value.isPlaying && pos >= dur;
    return Scaffold(
      backgroundColor: Colors.black,
      body: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: ready ? _toggleControls : null,
        child: Stack(fit: StackFit.expand, children: [
          Center(child: body),
          if (ready && _controls)
            Center(
              child: GestureDetector(
                onTap: _playPause,
                child: Container(
                  width: 68,
                  height: 68,
                  decoration: const BoxDecoration(color: Color.fromRGBO(0, 0, 0, .5), shape: BoxShape.circle),
                  child: Center(child: AppIcon(c.value.isPlaying && !ended ? 'pause' : 'play', size: 32, color: Colors.white)),
                ),
              ),
            ),
          if (_controls || !ready)
            SafeArea(
              child: Column(children: [
                Padding(
                  padding: const EdgeInsets.fromLTRB(6, 8, 8, 8),
                  child: Row(children: [
                    IconBtn('back', color: Colors.white, iconSize: 21, tooltip: context.t('common.close'), onPressed: () => Navigator.of(context).pop()),
                    const SizedBox(width: 6),
                    Expanded(
                      child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                        Text(widget.title,
                            maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(15, weight: 650, color: Colors.white)),
                        Text(formatDateTime(widget.at, context.lang), style: ts(12, color: Colors.white60)),
                      ]),
                    ),
                    IconBtn('share', color: Colors.white, iconSize: 21, tooltip: context.t('mobile.share'), onPressed: widget.onShare),
                  ]),
                ),
                const Spacer(),
                if (ready)
                  Padding(
                    padding: const EdgeInsets.fromLTRB(16, 0, 16, 14),
                    child: Row(children: [
                      Text(formatDuration(pos.inMilliseconds), style: ts(12.5, color: Colors.white, mono: true)),
                      Expanded(
                        child: SliderTheme(
                          data: SliderTheme.of(context).copyWith(
                            trackHeight: 3,
                            activeTrackColor: t.accent,
                            inactiveTrackColor: Colors.white24,
                            thumbColor: Colors.white,
                            overlayShape: SliderComponentShape.noOverlay,
                            thumbShape: const RoundSliderThumbShape(enabledThumbRadius: 7),
                          ),
                          child: Padding(
                            padding: const EdgeInsets.symmetric(horizontal: 12),
                            child: Slider(
                              value: dur.inMilliseconds == 0 ? 0 : pos.inMilliseconds.clamp(0, dur.inMilliseconds).toDouble(),
                              max: dur.inMilliseconds == 0 ? 1 : dur.inMilliseconds.toDouble(),
                              onChangeStart: (_) => _hide?.cancel(),
                              onChanged: (v) => c.seekTo(Duration(milliseconds: v.round())),
                              onChangeEnd: (_) => _hideSoon(),
                            ),
                          ),
                        ),
                      ),
                      Text(formatDuration(dur.inMilliseconds), style: ts(12.5, color: Colors.white, mono: true)),
                    ]),
                  ),
              ]),
            ),
        ]),
      ),
    );
  }
}
