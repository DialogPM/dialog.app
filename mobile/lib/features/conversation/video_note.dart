// Video messages: short round clips recorded with the front camera from the composer, like a
// voice message with the face, and played inside the chat in the same circle.
//
// Started from the attachment panel (attach_panel.dart), it records with buttons for pause, the
// other camera, "stop and watch" (a draft, state/video_note_drafts.dart) and send. At the end
// of the minute the recording becomes a draft, as a voice message does at its limit. Leaving the
// app while recording gives the recording up.
//
// What is sent is an ordinary video marked as a video message (Message.isVideoNote). Where the
// plaintext of the recording lives, and for how long: services/note_recorder.dart. Playing uses a
// temporary decrypted copy like the full-screen viewer (video_viewer.dart), deleted when it stops.

import 'dart:async';
import 'dart:io';
import 'dart:math' as math;

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:video_player/video_player.dart';

import '../../app/globals.dart';
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../services/media.dart';
import '../../services/note_recorder.dart';
import '../../services/video_frame.dart';
import '../../state/calls.dart';
import '../../state/group_calls.dart';
import '../../state/inline_playback.dart';
import '../../state/video_note_drafts.dart';
import '../../theme/app_theme.dart';
import '../../util/format.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/toast.dart';
import '../../widgets/ui.dart';
import 'attachments.dart';
import 'voice.dart' show HeldRecorder;

/// Shorter recordings are dropped, as for voice messages (a tap by mistake).
const _minDuration = Duration(milliseconds: 700);

/// Stopped just before the minute: the encoder still closes its last pictures.
final _stopAt = kMaxVideoNote - const Duration(milliseconds: 200);

/// The camera belongs to a call.
bool get inCall => callState.value != null || groupCallState.value != null;

/// Side of the circle above the composer: what the keyboard leaves free counts.
double _composerCircle(BuildContext context) {
  final mq = MediaQuery.of(context);
  final free = mq.size.height - mq.viewInsets.bottom;
  return math.min(240, math.min(mq.size.width * .66, free * .4)).floorToDouble();
}

/// Side of the circle in the chat.
double noteCircleSize(BuildContext context) => math.min(230, MediaQuery.sizeOf(context).width * .6).floorToDouble();

enum _StopMode { send, draft, cancel }

class VideoNoteRecorder extends StatefulWidget {
  const VideoNoteRecorder({super.key, required this.conversationId, required this.onCancel, required this.onSend, this.holding = false});
  final String conversationId;

  /// The recorder closes (cancelled, or stopped to watch: the draft is then in videoNoteDrafts).
  final VoidCallback onCancel;
  final void Function(OutgoingAttachment att) onSend;

  /// Started by holding a button (see [HeldRecorder]). The attachment panel starts it with a tap.
  final bool holding;

  @override
  State<VideoNoteRecorder> createState() => VideoNoteRecorderState();
}

class VideoNoteRecorderState extends State<VideoNoteRecorder> with WidgetsBindingObserver implements HeldRecorder {
  final _rec = NoteRecording();
  final _clock = Stopwatch();
  Timer? _timer;
  NotePreview? _preview;
  bool _finishing = false;
  late bool _locked = !widget.holding;
  bool _paused = false;
  bool _busy = false;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    callState.addListener(_onCall);
    groupCallState.addListener(_onCall);
    _rec.onFailed = _failed;
    pausePlayback();
    unawaited(_start());
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    callState.removeListener(_onCall);
    groupCallState.removeListener(_onCall);
    _timer?.cancel();
    if (!_finishing) {
      _finishing = true;
      _rec.onFailed = null;
      if (_preview != null && _clock.elapsed >= _minDuration) {
        // Left the chat while recording: kept as a draft for it, as a voice message is.
        final convId = widget.conversationId;
        unawaited(_rec.finish(_clock.elapsed).then((d) {
          if (d != null) setVideoNoteDraft(convId, d);
        }).catchError((_) {}));
      } else {
        unawaited(_rec.cancel());
      }
    }
    super.dispose();
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    // The system takes the camera away: nothing is kept (the permission question and the control
    // center only make the app "inactive").
    if (state == AppLifecycleState.paused || state == AppLifecycleState.hidden) cancel();
  }

  /// A call needs the camera and the microphone: what was recorded waits as a draft.
  void _onCall() {
    if (inCall) unawaited(_finish(_StopMode.draft));
  }

  void _failed() {
    if (_finishing || !mounted) return;
    _finishing = true;
    _timer?.cancel();
    showToast(tr('mobile.videoNote.error'), error: true);
    widget.onCancel();
  }

  Future<void> _start() async {
    try {
      final allowed = await NoteRecording.permission();
      // Let go (or left) while the permission was asked: nothing to record.
      if (_finishing || !mounted) return;
      final preview = allowed ? await _rec.start() : null;
      if (_finishing || !mounted) return;
      if (preview == null) return _failed();
      unawaited(HapticFeedback.selectionClick());
      _clock.start();
      setState(() => _preview = preview);
      _timer = Timer.periodic(const Duration(milliseconds: 100), (_) {
        if (!mounted || _paused) return;
        setState(() {});
        if (_clock.elapsed >= _stopAt) unawaited(_finish(_StopMode.draft));
      });
    } catch (e) {
      debugPrint('video note: $e');
      unawaited(_rec.cancel());
      _failed();
    }
  }

  @override
  void lock() {
    if (_locked || _finishing) return;
    unawaited(HapticFeedback.selectionClick());
    setState(() => _locked = true);
  }

  @override
  void release() {
    if (!_locked) unawaited(_finish(_StopMode.send));
  }

  @override
  void cancel() => unawaited(_finish(_StopMode.cancel));

  Future<void> _togglePause() async {
    if (_finishing || _busy || _preview == null) return;
    _busy = true;
    try {
      if (await _rec.pause(!_paused) && mounted) {
        setState(() {
          _paused = !_paused;
          _paused ? _clock.stop() : _clock.start();
        });
      }
    } catch (e) {
      debugPrint('video note pause: $e');
    } finally {
      _busy = false;
    }
  }

  Future<void> _flip() async {
    if (_finishing || _busy || _preview == null) return;
    _busy = true;
    try {
      final p = await _rec.flip();
      if (p != null && mounted) setState(() => _preview = p);
    } catch (e) {
      debugPrint('video note flip: $e');
    } finally {
      _busy = false;
    }
  }

  Future<void> _finish(_StopMode mode) async {
    if (_finishing) return;
    _finishing = true;
    _timer?.cancel();
    _clock.stop();
    if (mode == _StopMode.cancel || _preview == null || _clock.elapsed < _minDuration) {
      // Closed at once; the file goes as soon as the camera lets go of it.
      unawaited(_rec.cancel());
      widget.onCancel();
      return;
    }
    if (mounted) setState(() {});
    VideoNoteDraft? draft;
    try {
      draft = await _rec.finish(_clock.elapsed);
    } catch (e) {
      debugPrint('video note: $e');
    }
    // The chat was left while the recording was being closed: it waits there as a draft.
    if (!mounted) {
      if (draft != null) setVideoNoteDraft(widget.conversationId, draft);
      return;
    }
    if (draft == null) {
      showToast(tr('mobile.videoNote.error'), error: true);
      widget.onCancel();
    } else if (mode == _StopMode.send) {
      widget.onSend(draft.toAttachment());
    } else {
      setVideoNoteDraft(widget.conversationId, draft);
      widget.onCancel();
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final p = _preview;
    final size = _composerCircle(context);
    final ready = p != null && !_finishing;
    final circle = SizedBox.square(
      dimension: size,
      child: Stack(fit: StackFit.expand, children: [
        Padding(
          padding: const EdgeInsets.all(6),
          child: ClipOval(
            child: ColoredBox(
              color: t.sunk,
              child: p == null
                  ? const Center(child: Spinner(size: 24, padding: 0))
                  : FittedBox(
                      fit: BoxFit.cover,
                      clipBehavior: Clip.hardEdge,
                      child: Transform.flip(
                        // People know themselves from mirrors; what is sent is not mirrored.
                        flipX: p.front,
                        child: SizedBox(width: p.width.toDouble(), height: p.height.toDouble(), child: Texture(textureId: p.texture)),
                      ),
                    ),
            ),
          ),
        ),
        CustomPaint(
          painter: NoteRing(progress: _clock.elapsedMilliseconds / kMaxVideoNote.inMilliseconds, color: t.accent, track: t.line, width: 4),
        ),
      ]),
    );
    final field = Container(
      height: 44,
      padding: EdgeInsets.only(left: _locked ? 4 : 16, right: 12),
      decoration: BoxDecoration(color: t.sunk, borderRadius: BorderRadius.circular(22)),
      child: Row(children: [
        if (_locked)
          IconBtn(
            _paused ? 'video' : 'pause',
            size: 36,
            iconSize: 17,
            round: true,
            color: _paused ? t.danger : t.ink,
            tooltip: context.t(_paused ? 'voice.resumeRecording' : 'voice.pauseRecording'),
            onPressed: ready ? _togglePause : null,
          )
        else
          Container(width: 10, height: 10, decoration: BoxDecoration(color: t.danger, shape: BoxShape.circle)),
        SizedBox(width: _locked ? 4 : 10),
        Text(formatDuration(_clock.elapsedMilliseconds), style: ts(14, weight: 600, color: t.ink, mono: true)),
        const SizedBox(width: 12),
        Expanded(
          child: Text(
            _locked ? (_paused ? context.t('voice.paused') : '') : '‹ ${context.t('voice.slideToCancel')}',
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: ts(13, color: t.muted),
          ),
        ),
      ]),
    );
    return Column(mainAxisSize: MainAxisSize.min, children: [
      Semantics(label: context.t('mobile.videoNote.label'), child: circle),
      const SizedBox(height: 10),
      if (!_locked)
        Row(children: [
          Expanded(child: field),
          const SizedBox(width: 8),
          Semantics(
            label: context.t('voice.slideToLock'),
            child: Container(
              width: 44,
              height: 44,
              decoration: BoxDecoration(color: t.sunk, borderRadius: BorderRadius.circular(22)),
              child: Column(mainAxisAlignment: MainAxisAlignment.center, children: [
                RotatedBox(quarterTurns: 3, child: AppIcon('chevron', size: 12, color: t.muted)),
                AppIcon('lock', size: 16, color: t.ink),
              ]),
            ),
          ),
        ])
      else
        Row(children: [
          IconBtn('trash', size: 40, round: true, color: t.danger, tooltip: context.t('voice.cancel'), onPressed: cancel),
          const SizedBox(width: 6),
          Expanded(child: field),
          const SizedBox(width: 6),
          IconBtn('refresh', size: 40, round: true, bg: t.sunk, color: t.ink, tooltip: context.t('call.devices.switchCamera'), onPressed: ready ? _flip : null),
          const SizedBox(width: 6),
          IconBtn('stop', size: 40, round: true, bg: t.sunk, color: t.ink, tooltip: context.t('mobile.videoNote.review'),
              onPressed: ready ? () => unawaited(_finish(_StopMode.draft)) : null),
          const SizedBox(width: 6),
          IconBtn('send', size: 40, iconSize: 18, round: true, bg: t.accent, color: t.onAccent, tooltip: context.t('composer.send'),
              onPressed: ready ? () => unawaited(_finish(_StopMode.send)) : null),
        ]),
    ]);
  }
}

/// A recorded video message waiting in the composer: watch it, then delete it or send it.
class VideoNoteDraftBar extends StatelessWidget {
  const VideoNoteDraftBar({super.key, required this.conversationId, required this.draft, required this.onSend});
  final String conversationId;
  final VideoNoteDraft draft;
  final void Function(VideoNoteDraft draft) onSend;

  Future<File> _copy() async {
    final f = await newExportFile('note-draft.mp4');
    try {
      await f.writeAsBytes(draft.bytes, flush: true);
    } catch (_) {
      await discardExport(f);
      rethrow;
    }
    return f;
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final still = thumbBytes(draft.thumbnail);
    return Column(mainAxisSize: MainAxisSize.min, children: [
      NoteCircle(
        key: ObjectKey(draft),
        size: _composerCircle(context),
        durationMs: draft.durationMs,
        poster: still == null ? ColoredBox(color: t.sunk) : SafeMemoryImage(still, fit: BoxFit.cover),
        open: _copy,
      ),
      const SizedBox(height: 10),
      Row(children: [
        IconBtn('trash', size: 44, round: true, color: t.danger, tooltip: context.t('voice.discard'), onPressed: () => setVideoNoteDraft(conversationId, null)),
        Expanded(
          child: Text(context.t('mobile.videoNote.label'),
              textAlign: TextAlign.center, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(14, color: t.muted)),
        ),
        IconBtn('send', size: 44, round: true, bg: t.accent, color: t.onAccent, tooltip: context.t('composer.send'), onPressed: () => onSend(draft)),
      ]),
    ]);
  }
}

/// A video message in the chat.
class VideoNoteBubble extends StatelessWidget {
  const VideoNoteBubble({super.key, required this.message, required this.a});
  final Message message;
  final Attachment a;

  @override
  Widget build(BuildContext context) {
    final path = a.localPath;
    return NoteCircle(
      size: noteCircleSize(context),
      durationMs: a.durationMs ?? 0,
      poster: VideoStill(message: message, a: a, placeholder: ColoredBox(color: context.tk.sunk)),
      open: path == null || !isMobilePlatform ? null : () => exportMedia(path, 'note-${a.id}.mp4'),
      onCopy: (copy) => storeFrameOfOpenVideo(message, a, copy),
      onFailed: () => showPlaybackFailure(message, a, tr('mobile.videoFailed')),
      // Not here yet: downloaded first. On a computer the system's player opens it.
      onTap: () => path == null ? downloadAttachment(message, a) : unawaited(openAttachment(message, a)),
      badge: path != null
          ? null
          : Column(mainAxisSize: MainAxisSize.min, children: [
              DownloadBadge(a: a, onTap: () => downloadAttachment(message, a)),
              if (a.downloadState != 'downloading') ...[
                const SizedBox(height: 6),
                Text(formatBytes(a.size, context.lang), style: ts(12, weight: 600, color: Colors.white, shadows: const [Shadow(blurRadius: 4)])),
              ],
            ]),
      badgeLabel: path == null ? context.t('message.download') : null,
    );
  }
}

/// The circle a video message plays in: a tap plays it with sound, another pauses it. One plays
/// at a time (voice messages included); it stops when scrolled away, when another page covers the
/// chat and when the app is left.
class NoteCircle extends StatefulWidget {
  const NoteCircle({super.key, required this.size, required this.durationMs, required this.poster, required this.open, this.onCopy, this.onFailed, this.onTap, this.badge, this.badgeLabel});
  final double size;
  final int durationMs;

  /// Shown until it plays.
  final Widget poster;

  /// Makes the temporary copy to play, deleted when it stops; null when it cannot play here
  /// ([onTap] is then called instead).
  final Future<File> Function()? open;

  /// Gets the path of that copy once it plays.
  final Future<void> Function(String path)? onCopy;

  /// It did not play; without this a short message says so.
  final VoidCallback? onFailed;
  final VoidCallback? onTap;

  /// In place of the play sign, and what a screen reader says for it.
  final Widget? badge;
  final String? badgeLabel;

  @override
  State<NoteCircle> createState() => _NoteCircleState();
}

class _NoteCircleState extends State<NoteCircle> with WidgetsBindingObserver {
  VideoPlayerController? _video;
  File? _file;
  bool _opening = false;

  /// Grows with every stop: an opening that finishes after it is dropped.
  int _turn = 0;
  ScrollPosition? _scroll;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final scroll = Scrollable.maybeOf(context)?.position;
    if (scroll != _scroll) {
      _scroll?.removeListener(_onScroll);
      _scroll = scroll?..addListener(_onScroll);
    }
    // Another page covers this one.
    if (!TickerMode.valuesOf(context).enabled && (_opening || _video != null)) {
      WidgetsBinding.instance.addPostFrameCallback((_) => _stop());
    }
  }

  @override
  void didUpdateWidget(NoteCircle old) {
    super.didUpdateWidget(old);
    // Erased or gone while it plays.
    if (widget.open == null && old.open != null) WidgetsBinding.instance.addPostFrameCallback((_) => _stop());
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (state == AppLifecycleState.paused || state == AppLifecycleState.hidden) _stop();
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    _scroll?.removeListener(_onScroll);
    _stop(show: false);
    super.dispose();
  }

  void _onScroll() {
    if (_video == null && !_opening) return;
    final box = context.findRenderObject();
    final view = Scrollable.maybeOf(context)?.context.findRenderObject();
    if (box is! RenderBox || view is! RenderBox || !box.attached || !box.hasSize) return;
    final top = box.localToGlobal(Offset.zero, ancestor: view).dy;
    if (top + box.size.height <= 0 || top >= view.size.height) _stop();
  }

  /// Back to the still picture; the player and the temporary copy go.
  void _stop({bool show = true}) {
    _turn++;
    releasePlayback(this);
    final c = _video;
    final f = _file;
    if (c == null && f == null && !_opening) return;
    _video = null;
    _file = null;
    _opening = false;
    c?.removeListener(_onVideo);
    unawaited(() async {
      try {
        await c?.dispose();
      } finally {
        if (f != null) await discardExport(f);
      }
    }());
    if (show && mounted) setState(() {});
  }

  void _onVideo() {
    final v = _video?.value;
    if (v == null || !mounted) return;
    if (v.isCompleted || v.hasError) return _stop();
    setState(() {});
  }

  Future<void> _tap() async {
    final open = widget.open;
    if (open == null) return widget.onTap?.call();
    final c = _video;
    if (c != null) {
      if (c.value.isPlaying) {
        await c.pause();
      } else {
        takePlayback(this, _stop);
        await c.play();
      }
      return;
    }
    if (_opening) return _stop();
    takePlayback(this, _stop);
    final mine = ++_turn;
    setState(() => _opening = true);
    try {
      final file = await open();
      // Stopped meanwhile: what _stop could not know of goes here.
      if (mine != _turn) return await discardExport(file);
      _file = file;
      final player = VideoPlayerController.file(file);
      try {
        await player.initialize();
      } catch (_) {
        unawaited(player.dispose());
        rethrow;
      }
      if (mine != _turn) return await player.dispose();
      _video = player..addListener(_onVideo);
      _opening = false;
      await player.play();
      if (mine != _turn) return;
      setState(() {});
      unawaited(widget.onCopy?.call(file.path));
    } catch (e) {
      debugPrint('video note: $e');
      if (mine != _turn) return;
      final onFailed = widget.onFailed;
      if (onFailed != null) {
        onFailed();
      } else {
        showToast(tr('mobile.videoFailed'), error: true);
      }
      _stop();
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final c = _video;
    final v = c?.value;
    final playing = v?.isPlaying ?? false;
    final total = v != null && v.duration > Duration.zero ? v.duration.inMilliseconds : widget.durationMs;
    final at = v?.position.inMilliseconds ?? 0;
    final Widget? sign = _opening
        ? const SizedBox.square(dimension: 30, child: CircularProgressIndicator(strokeWidth: 2.5, color: Colors.white))
        : playing
            ? null
            : widget.badge ??
                Container(
                  width: 52,
                  height: 52,
                  decoration: const BoxDecoration(color: Color.fromRGBO(0, 0, 0, .45), shape: BoxShape.circle),
                  child: const Center(child: AppIcon('play', size: 28, color: Colors.white)),
                );
    return Semantics(
      button: true,
      label: '${context.t('mobile.videoNote.label')}, ${widget.badgeLabel ?? context.t(playing ? 'voice.pause' : 'voice.play')}',
      child: GestureDetector(
        onTap: () => unawaited(_tap()),
        child: SizedBox.square(
          dimension: widget.size,
          child: Stack(fit: StackFit.expand, children: [
            ClipOval(child: widget.poster),
            if (c != null && v != null && v.isInitialized)
              ClipOval(
                child: FittedBox(
                  fit: BoxFit.cover,
                  clipBehavior: Clip.hardEdge,
                  child: SizedBox(width: math.max(1, v.size.width), height: math.max(1, v.size.height), child: VideoPlayer(c)),
                ),
              ),
            if (c != null)
              CustomPaint(painter: NoteRing(progress: total > 0 ? at / total : 0, color: t.accent, track: Colors.white24, width: 3)),
            if (sign != null) Center(child: sign),
            if (total > 0)
              Positioned(
                left: 0,
                bottom: 4,
                child: Container(
                  padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 3),
                  decoration: BoxDecoration(color: const Color.fromRGBO(0, 0, 0, .45), borderRadius: BorderRadius.circular(999)),
                  // What is left while it plays.
                  child: Text(formatDuration(c == null ? total : math.max(0, total - at)), style: ts(11.5, color: Colors.white)),
                ),
              ),
          ]),
        ),
      ),
    );
  }
}

/// A thin ring around a video message: how much of it was recorded or played, from the top.
class NoteRing extends CustomPainter {
  const NoteRing({required this.progress, required this.color, required this.track, required this.width});
  final double progress;
  final Color color;
  final Color track;
  final double width;

  @override
  void paint(Canvas canvas, Size size) {
    final rect = (Offset.zero & size).deflate(width / 2);
    final p = Paint()
      ..style = PaintingStyle.stroke
      ..strokeWidth = width
      ..strokeCap = StrokeCap.round
      ..color = track;
    canvas.drawOval(rect, p);
    if (progress > 0) canvas.drawArc(rect, -math.pi / 2, 2 * math.pi * progress.clamp(0, 1), false, p..color = color);
  }

  @override
  bool shouldRepaint(NoteRing old) => old.progress != progress || old.color != color || old.track != track || old.width != width;
}
