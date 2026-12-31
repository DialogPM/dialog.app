// Voice notes: recorder (record package, opus / aac) with a live waveform and a "1" toggle
// for view-once voice messages (with "anonymized voice" on, the recording is WAV and masked by
// the core before it is sent; if masking fails nothing is sent, never the original voice), and the player (just_audio) with the waveform, seeking and
// playback speed. View-once voice messages are played by view_once_viewer.dart instead.
//
// Holding the mic button records while held (composer.dart): let go to send, slide up to lock,
// slide aside to cancel. Locked (or started with a tap), the recording can be paused and
// resumed (one file), and "stop and listen" turns it into a draft (VoiceDraftBar, kept in
// memory per chat: state/voice_drafts.dart). When a voice message ends, the next message plays
// on its own if it is a voice message not played yet (nextVoiceId), at the same speed.

import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math' as math;

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:just_audio/just_audio.dart';
import 'package:record/record.dart';

import '../../app/globals.dart';
import '../../services/media.dart';
import '../../services/microphone.dart';
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../state/actions.dart';
import '../../state/inline_playback.dart';
import '../../state/voice_drafts.dart';
import '../../theme/app_theme.dart';
import '../../util/format.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/toast.dart';
import '../../widgets/ui.dart';
import 'attachments.dart';
import 'view_once_bubble.dart' show ViewOnceToggle;

const _wavePoints = 48;
const _bars = 34;
const _maxDuration = Duration(minutes: 15);

/// Reduces recorded levels to [n] normalized peaks (0.05..1).
List<double> downsampleLevels(List<double> levels, int n) {
  if (levels.isEmpty) return List.filled(n, 0.1);
  final out = <double>[];
  for (var i = 0; i < n; i++) {
    final a = (i / n * levels.length).floor();
    final b = math.max(a + 1, ((i + 1) / n * levels.length).floor());
    var peak = 0.0;
    for (var k = a; k < b && k < levels.length; k++) {
      peak = math.max(peak, levels[k]);
    }
    out.add(peak);
  }
  final max = out.fold<double>(0.01, math.max);
  return out.map((v) => (v / max).clamp(0.05, 1.0)).toList();
}

/// dBFS (-160..0) to a 0..1 level.
double levelFromDb(double db) {
  if (db.isNaN || db.isInfinite) return 0;
  final v = (db + 50) / 50;
  return v.clamp(0.0, 1.0);
}

/// A recorder started by holding its button in the composer, which follows the finger: this one
/// and the one of video messages (video_note.dart).
abstract interface class HeldRecorder {
  /// Slid up: keeps recording without the finger.
  void lock();

  /// The finger was lifted: sent, unless locked meanwhile.
  void release();

  /// Slid aside.
  void cancel();
}

/// What happens to a recording when it stops.
enum _StopMode { send, draft, cancel }

class VoiceRecorder extends StatefulWidget {
  const VoiceRecorder({super.key, required this.conversationId, required this.onCancel, required this.onSend, this.holding = false});
  final String conversationId;

  /// The recorder closes (cancelled, or stopped to listen: the draft is then in voiceDrafts).
  final VoidCallback onCancel;

  /// The recording, and whether it goes view-once.
  final void Function(OutgoingAttachment att, bool viewOnce) onSend;

  /// Started by holding the mic button: it records while held and is sent when let go, unless
  /// slid up (locked: [VoiceRecorderState.lock]) or aside (cancelled). See composer.dart.
  final bool holding;

  @override
  State<VoiceRecorder> createState() => VoiceRecorderState();
}

class VoiceRecorderState extends State<VoiceRecorder> implements HeldRecorder {
  // Replaced by a new one when it could not start (services/microphone.dart).
  var _rec = newRecorder();
  final _levels = <double>[];
  final _all = <double>[];
  StreamSubscription<Amplitude>? _ampSub;
  Timer? _timer;
  DateTime? _startedAt;
  Duration _elapsed = Duration.zero;
  String _mime = 'audio/mp4';
  String _ext = 'm4a';
  bool _finishing = false;
  bool _viewOnce = false;
  // Starts as the setting says; the button in the recorder changes it for this note. The
  // format depends on it (masking needs PCM), so changing it starts the recording again.
  bool _mask = prefs.voiceMask;
  bool _masking = false;
  bool _restarting = false;
  // Held (not locked yet): only the hints are shown, the buttons come with the lock.
  late bool _locked = !widget.holding;
  // Paused: the recorder keeps the file open and appends when resumed (one file).
  bool _paused = false;
  DateTime? _pausedAt;
  Duration _pausedTotal = Duration.zero;

  /// What was recorded so far, without the paused stretches.
  Duration get _recorded {
    final s = _startedAt;
    if (s == null) return Duration.zero;
    final now = DateTime.now();
    final pausing = _pausedAt == null ? Duration.zero : now.difference(_pausedAt!);
    return now.difference(s) - _pausedTotal - pausing;
  }

  @override
  void initState() {
    super.initState();
    // What plays in the chat would be recorded too.
    pausePlayback();
    _start();
  }

  @override
  void dispose() {
    _timer?.cancel();
    _ampSub?.cancel();
    final rec = _rec;
    if (_finishing) {
      rec.dispose();
    } else if (!_restarting && _startedAt != null && _recorded >= const Duration(milliseconds: 700)) {
      // Left the chat while recording: what was said is kept as a draft for it.
      _finishing = true;
      final convId = widget.conversationId;
      final (mask, mime, ext, duration, levels, viewOnce) = (_mask, _mime, _ext, _recorded, [..._all], _viewOnce);
      unawaited(() async {
        try {
          final path = await rec.stop();
          if (path == null) return;
          final draft = await _readRecording(path, mask: mask, mime: mime, ext: ext, duration: duration, levels: levels, viewOnce: viewOnce);
          setVoiceDraft(convId, draft);
        } catch (_) {
          // Not kept (the anonymized voice failed): never the original voice instead.
        } finally {
          await rec.dispose();
        }
      }());
    } else {
      // Left without anything worth keeping: the recording is deleted.
      unawaited(rec.cancel().catchError((_) {}).whenComplete(rec.dispose));
    }
    super.dispose();
  }

  Future<void> _start() async {
    try {
      if (!await _rec.hasPermission()) {
        showToast(tr('mobile.micDenied'), error: true);
        widget.onCancel();
        return;
      }
      // Let go (or cancelled) while the permission was asked: nothing to record.
      if (_finishing || !mounted) return;
      // AAC in MP4 plays on every receiver (iOS/macOS, Android, desktop webviews); Opus/Ogg
      // does not play on Apple platforms. The desktop app sends WAV, which also plays here.
      // Masking works on PCM: the recording is then WAV (16 kHz, what the masking outputs).
      final encoder = _mask ? AudioEncoder.wav : AudioEncoder.aacLc;
      _mime = _mask ? 'audio/wav' : 'audio/mp4';
      _ext = _mask ? 'wav' : 'm4a';
      final config = RecordConfig(
        encoder: encoder,
        numChannels: 1,
        sampleRate: _mask ? 16000 : 48000,
        bitRate: 32000,
        // A connected Bluetooth headset records through its own microphone when it is the
        // active input: Android opens the headset's SCO link for the recording, iOS allows
        // the hands-free route (preferred over A2DP, which has no microphone).
        androidConfig: const AndroidRecordConfig(manageBluetooth: true),
        iosConfig: const IosRecordConfig(categoryOptions: [
          IosAudioCategoryOption.defaultToSpeaker,
          IosAudioCategoryOption.allowBluetooth,
          IosAudioCategoryOption.allowBluetoothA2DP,
        ]),
      );
      await startMicrophone(
        start: () async {
          final path = await appTempPath('voice.$_ext');
          try {
            await _rec.start(config, path: path);
          } catch (_) {
            await deleteTempCopy(path);
            rethrow;
          }
        },
        renew: () {
          unawaited(_rec.dispose().catchError((_) {}));
          _rec = newRecorder();
        },
        wanted: () => !_finishing && mounted,
      );
      if (_finishing || !mounted) {
        await _rec.cancel().catchError((_) {});
        return;
      }
      _startedAt = DateTime.now();
      _ampSub = _rec.onAmplitudeChanged(const Duration(milliseconds: 100)).listen((a) {
        if (_paused) return;
        final v = levelFromDb(a.current);
        _all.add(v);
        if (mounted) {
          setState(() {
            _levels.add(v);
            if (_levels.length > 60) _levels.removeAt(0);
          });
        }
      });
      _timer = Timer.periodic(const Duration(milliseconds: 200), (_) {
        if (_startedAt == null || !mounted || _paused) return;
        setState(() => _elapsed = _recorded);
        if (_elapsed > _maxDuration) _finish(_StopMode.draft);
      });
    } catch (e) {
      showToast(tr('voice.micError'), error: true);
      // Already closed when it was let go meanwhile.
      if (mounted && !_finishing) widget.onCancel();
    }
  }

  /// Slid up while holding: keeps recording without the finger, with all the buttons.
  @override
  void lock() {
    if (_locked || _finishing) return;
    unawaited(HapticFeedback.selectionClick());
    setState(() => _locked = true);
  }

  /// The finger was lifted: sent, unless the recording was locked meanwhile.
  @override
  void release() {
    if (!_locked) _finish(_StopMode.send);
  }

  /// Slid aside while holding.
  @override
  void cancel() => _finish(_StopMode.cancel);

  Future<void> _togglePause() async {
    if (_finishing || _restarting || _startedAt == null) return;
    try {
      if (_paused) {
        await _rec.resume();
        final at = _pausedAt;
        setState(() {
          if (at != null) _pausedTotal += DateTime.now().difference(at);
          _pausedAt = null;
          _paused = false;
        });
      } else {
        await _rec.pause();
        setState(() {
          _pausedAt = DateTime.now();
          _paused = true;
          _elapsed = _recorded;
        });
      }
    } catch (e) {
      debugPrint('voice pause: $e');
    }
  }

  /// The ✨ button: the list of voice effects for this note (one button, however many effects
  /// there are; a new effect is one more row here).
  Future<void> _pickEffect() async {
    if (_finishing || _restarting || _masking) return;
    final picked = await showAppDialog<bool>(context, title: context.t('voiceFx.title'), builder: (ctx) {
      final t = ctx.tk;
      Widget row(bool mask, String emoji, String name, [String? note]) => Tap(
            onTap: () => Navigator.of(ctx).pop(mask),
            radius: BorderRadius.circular(12),
            color: mask == _mask ? t.sunk : null,
            padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 12),
            semanticLabel: name,
            child: Row(children: [
              Text(emoji, style: const TextStyle(fontSize: 22)),
              const SizedBox(width: 12),
              Expanded(
                child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                  Text(name, style: ts(15, weight: 600, color: t.ink)),
                  if (note != null) Text(note, style: ts(12.5, color: t.muted, height: 1.4)),
                ]),
              ),
              if (mask == _mask) AppIcon('check', size: 18, color: t.accent),
            ]),
          );
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, mainAxisSize: MainAxisSize.min, children: [
        row(false, '🎙️', ctx.t('voiceFx.none')),
        const SizedBox(height: 4),
        row(true, '🕶️', ctx.t('voiceFx.anonymous'), ctx.t('voice.maskToggleOn')),
      ]);
    });
    if (picked != null && picked != _mask) await _setMask();
  }

  /// Switches the anonymized voice for this note. What was recorded so far is discarded: it
  /// is in the other format (and, when turning it on, it is the original voice).
  Future<void> _setMask() async {
    if (_finishing || _restarting || _masking) return;
    _restarting = true;
    final lost = _elapsed > const Duration(seconds: 1);
    _timer?.cancel();
    await _ampSub?.cancel();
    try {
      await _rec.cancel();
    } catch (_) {}
    if (!mounted) return;
    setState(() {
      _mask = !_mask;
      _levels.clear();
      _all.clear();
      _startedAt = null;
      _elapsed = Duration.zero;
      _paused = false;
      _pausedAt = null;
      _pausedTotal = Duration.zero;
    });
    showToast([tr(_mask ? 'voice.maskToggleOn' : 'voice.maskToggleOff'), if (lost) tr('voice.maskRestarted')].join('. '));
    await _start();
    _restarting = false;
  }

  Future<void> _finish(_StopMode mode) async {
    if (_finishing || _restarting) return;
    _finishing = true;
    _timer?.cancel();
    await _ampSub?.cancel();
    final duration = _recorded;
    String? path;
    try {
      path = await _rec.stop();
    } catch (_) {}
    if (mode == _StopMode.cancel || path == null || duration.inMilliseconds < 700) {
      if (path != null) unawaited(File(path).delete().catchError((_) => File(path!)));
      widget.onCancel();
      return;
    }
    try {
      if (_mask && mounted) setState(() => _masking = true);
      final draft = await _readRecording(path, mask: _mask, mime: _mime, ext: _ext, duration: duration, levels: _all, viewOnce: _viewOnce);
      if (mode == _StopMode.send) {
        widget.onSend(draft.toAttachment(), draft.viewOnce);
      } else {
        setVoiceDraft(widget.conversationId, draft);
        widget.onCancel();
      }
    } on MaskFailed {
      showToast(tr('voice.maskError'), error: true);
      widget.onCancel();
    } catch (e) {
      notifyError(e);
      widget.onCancel();
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final field = Container(
      height: 44,
      padding: EdgeInsets.only(left: _locked ? 4 : 16, right: 12),
      decoration: BoxDecoration(color: t.sunk, borderRadius: BorderRadius.circular(22)),
      child: Row(children: [
        if (_locked)
          // Pause / resume in place of the recording dot.
          IconBtn(
            _paused ? 'mic' : 'pause',
            size: 36,
            iconSize: 17,
            round: true,
            color: _paused ? t.danger : t.ink,
            tooltip: context.t(_paused ? 'voice.resumeRecording' : 'voice.pauseRecording'),
            onPressed: _startedAt == null || _masking ? null : _togglePause,
          )
        else
          _RecDot(color: t.danger),
        SizedBox(width: _locked ? 4 : 10),
        Text(formatDuration(_elapsed.inMilliseconds), style: ts(14, weight: 600, color: t.ink, mono: true)),
        if (_mask) ...[
          const SizedBox(width: 8),
          Semantics(label: context.t('voice.maskOn'), child: AppIcon('shield', size: 16, color: t.accent)),
        ],
        const SizedBox(width: 12),
        if (_masking)
          Expanded(child: Text(context.t('voice.maskProcessing'), maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(13, color: t.muted)))
        else if (!_locked)
          Expanded(
            child: Text('‹ ${context.t('voice.slideToCancel')}', maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(13, color: t.muted)),
          )
        else if (_paused)
          Expanded(child: Text(context.t('voice.paused'), maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(13, color: t.muted)))
        else
          Expanded(
            // Only the most recent levels that fit (5 px per bar): the bars must never spill
            // under the buttons next to the field.
            child: SizedBox(
              height: 28,
              child: ClipRect(
                child: LayoutBuilder(builder: (context, box) {
                  final fit = math.max(0, (box.maxWidth / 5).floor());
                  final shown = _levels.length > fit ? _levels.sublist(_levels.length - fit) : _levels;
                  return Row(mainAxisAlignment: MainAxisAlignment.end, children: [
                    for (final v in shown)
                      Container(
                        width: 3,
                        height: math.max(3.4, v * 28),
                        margin: const EdgeInsets.only(left: 2),
                        decoration: BoxDecoration(color: t.accent, borderRadius: BorderRadius.circular(2)),
                      ),
                  ]);
                }),
              ),
            ),
          ),
      ]),
    );
    if (!_locked) {
      // Held: the field and the lock to slide up to.
      return Row(crossAxisAlignment: CrossAxisAlignment.end, children: [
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
      ]);
    }
    return Row(crossAxisAlignment: CrossAxisAlignment.end, children: [
      IconBtn('trash', size: 40, round: true, color: t.danger, tooltip: context.t('voice.cancel'), onPressed: () => _finish(_StopMode.cancel)),
      const SizedBox(width: 6),
      Expanded(child: field),
      const SizedBox(width: 6),
      Tooltip(
        message: context.t('voiceFx.title'),
        child: SizedBox(
          width: 40,
          height: 40,
          child: Tap(
            onTap: _pickEffect,
            color: _mask ? t.accent : t.sunk,
            radius: BorderRadius.circular(20),
            semanticLabel: '${context.t('voiceFx.title')}: ${context.t(_mask ? 'voiceFx.anonymous' : 'voiceFx.none')}',
            child: Center(child: AppIcon('sparkles', size: 20, color: _mask ? t.onAccent : t.ink)),
          ),
        ),
      ),
      const SizedBox(width: 6),
      ViewOnceToggle(
        on: _viewOnce,
        size: 40,
        onPressed: () {
          setState(() => _viewOnce = !_viewOnce);
          showToast(tr(_viewOnce ? 'mobile.viewOnce.voiceOn' : 'mobile.viewOnce.off'));
        },
      ),
      const SizedBox(width: 6),
      // Stop and listen: the recording becomes a draft to play, delete or send.
      IconBtn('stop', size: 40, round: true, bg: t.sunk, color: t.ink, tooltip: context.t('voice.review'),
          onPressed: _startedAt == null || _masking ? null : () => _finish(_StopMode.draft)),
      const SizedBox(width: 6),
      SizedBox(
        width: 40,
        height: 40,
        child: Tap(
          onTap: () => _finish(_StopMode.send),
          color: t.accent,
          radius: BorderRadius.circular(20),
          semanticLabel: context.t('voice.send'),
          child: Center(child: AppIcon('send', size: 18, color: t.onAccent)),
        ),
      ),
    ]);
  }
}

/// The anonymized voice could not be made: nothing is sent or kept, never the original voice.
class MaskFailed implements Exception {}

/// The recording at [path] (deleted once read) as a draft; anonymized when [mask] is on.
Future<VoiceDraft> _readRecording(String path,
    {required bool mask,
    required String mime,
    required String ext,
    required Duration duration,
    required List<double> levels,
    required bool viewOnce}) async {
  final file = File(path);
  var bytes = await file.readAsBytes();
  unawaited(file.delete().then((_) {}, onError: (_) {}));
  if (mask) {
    try {
      bytes = base64Decode(await backend.maskVoice(base64Encode(bytes)));
    } catch (_) {
      throw MaskFailed();
    }
  }
  return VoiceDraft(
    bytes: bytes,
    mime: mime,
    ext: ext,
    durationMs: duration.inMilliseconds,
    waveform: downsampleLevels(levels, _wavePoints),
    viewOnce: viewOnce,
  );
}

/// A recorded voice message waiting in the composer ("stop and listen"): play it, seek in it,
/// then delete it or send it. The player needs a file: a temporary copy in the app's folder
/// for open copies (protected like the other decrypted copies), removed when the bar goes.
class VoiceDraftBar extends StatefulWidget {
  const VoiceDraftBar({super.key, required this.conversationId, required this.draft, required this.onSend});
  final String conversationId;
  final VoiceDraft draft;
  final void Function(VoiceDraft draft) onSend;

  @override
  State<VoiceDraftBar> createState() => _VoiceDraftBarState();
}

class _VoiceDraftBarState extends State<VoiceDraftBar> {
  final _player = AudioPlayer();
  File? _file;
  bool _ready = false;
  bool _isPlaying = false;
  Duration _pos = Duration.zero;
  StreamSubscription<Duration>? _posSub;
  StreamSubscription<PlayerState>? _stateSub;

  Duration get _duration => Duration(milliseconds: widget.draft.durationMs);

  @override
  void initState() {
    super.initState();
    unawaited(_load());
  }

  Future<void> _load() async {
    try {
      final f = await newExportFile('voice-draft.${widget.draft.ext}');
      await f.writeAsBytes(widget.draft.bytes, flush: true);
      if (!mounted) {
        unawaited(discardExport(f));
        return;
      }
      _file = f;
      await _player.setFilePath(f.path);
      _posSub = _player.positionStream.listen((p) {
        if (mounted) setState(() => _pos = p);
      });
      _stateSub = _player.playerStateStream.listen((s) {
        if (!mounted) return;
        if (s.processingState == ProcessingState.completed) {
          _player.pause();
          _player.seek(Duration.zero);
          setState(() {
            _isPlaying = false;
            _pos = Duration.zero;
          });
        } else {
          setState(() => _isPlaying = s.playing);
        }
      });
      if (mounted) setState(() => _ready = true);
    } catch (e) {
      debugPrint('voice draft playback unavailable: $e');
    }
  }

  @override
  void dispose() {
    _posSub?.cancel();
    _stateSub?.cancel();
    _player.dispose();
    final f = _file;
    if (f != null) unawaited(discardExport(f));
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final d = widget.draft;
    final progress = _duration.inMilliseconds > 0 ? (_pos.inMilliseconds / _duration.inMilliseconds).clamp(0.0, 1.0) : 0.0;
    final shown = _isPlaying || _pos > Duration.zero ? _pos : _duration;
    return Row(crossAxisAlignment: CrossAxisAlignment.end, children: [
      IconBtn('trash', size: 44, round: true, color: t.danger, tooltip: context.t('voice.discard'),
          onPressed: () => setVoiceDraft(widget.conversationId, null)),
      const SizedBox(width: 8),
      Expanded(
        child: Semantics(
          label: context.t('voice.draft'),
          container: true,
          child: Container(
            height: 44,
            padding: const EdgeInsets.only(left: 4, right: 12),
            decoration: BoxDecoration(color: t.sunk, borderRadius: BorderRadius.circular(22)),
            child: Row(children: [
              SizedBox(
                width: 36,
                height: 36,
                child: Tap(
                  onTap: !_ready ? null : () => _isPlaying ? _player.pause() : unawaited(_player.play()),
                  color: t.accent,
                  radius: BorderRadius.circular(18),
                  semanticLabel: context.t(_isPlaying ? 'voice.pause' : 'voice.play'),
                  child: Center(child: AppIcon(_isPlaying ? 'pause' : 'play', size: 16, color: t.onAccent)),
                ),
              ),
              const SizedBox(width: 8),
              Expanded(
                child: Waveform(
                  wave: d.waveform,
                  progress: progress,
                  on: t.accent,
                  off: t.faint,
                  onSeek: _ready ? (p) => _player.seek(_duration * p) : null,
                ),
              ),
              const SizedBox(width: 8),
              Text(formatDuration(shown.inMilliseconds), style: ts(13, weight: 600, color: t.ink, mono: true)),
            ]),
          ),
        ),
      ),
      const SizedBox(width: 8),
      ViewOnceToggle(
        on: d.viewOnce,
        onPressed: () => setVoiceDraft(widget.conversationId, d.withViewOnce(!d.viewOnce)),
      ),
      const SizedBox(width: 8),
      SizedBox(
        width: 44,
        height: 44,
        child: Tap(
          onTap: () => widget.onSend(d),
          color: t.accent,
          radius: BorderRadius.circular(22),
          semanticLabel: context.t('voice.send'),
          child: Center(child: AppIcon('send', size: 19, color: t.onAccent)),
        ),
      ),
    ]);
  }
}

class _RecDot extends StatefulWidget {
  const _RecDot({required this.color});
  final Color color;

  @override
  State<_RecDot> createState() => _RecDotState();
}

class _RecDotState extends State<_RecDot> with SingleTickerProviderStateMixin {
  late final _c = AnimationController(vsync: this, duration: const Duration(milliseconds: 900))..repeat(reverse: true);

  @override
  void dispose() {
    _c.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => FadeTransition(
        opacity: Tween(begin: .35, end: 1.0).animate(_c),
        child: Container(width: 10, height: 10, decoration: BoxDecoration(color: widget.color, shape: BoxShape.circle)),
      );
}

// ---------------------------------------------------------------------------
// player
// ---------------------------------------------------------------------------

List<double> _resample(List<double>? wave, int n) {
  if (wave == null || wave.isEmpty) return List.filled(n, 0.3);
  return List.generate(n, (i) => (wave[(i / n * wave.length).floor()]).clamp(0.1, 1.0));
}

class Waveform extends StatelessWidget {
  const Waveform({super.key, required this.wave, required this.progress, required this.on, required this.off, this.onSeek});

  final List<double>? wave;
  final double progress;
  final Color on;
  final Color off;
  final ValueChanged<double>? onSeek;

  @override
  Widget build(BuildContext context) {
    return LayoutBuilder(builder: (context, c) {
      // As many as there is room for, spread over the whole recording.
      final bars = _resample(wave, math.min(_bars, ((c.maxWidth + .01) / 5).floor()));
      void seek(Offset p) => onSeek?.call((p.dx / c.maxWidth).clamp(0.0, 1.0));
      return GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTapDown: onSeek == null ? null : (d) => seek(d.localPosition),
        onHorizontalDragUpdate: onSeek == null ? null : (d) => seek(d.localPosition),
        child: SizedBox(
          height: 28,
          child: ClipRect(
            child: Row(children: [
              for (var i = 0; i < bars.length; i++)
                Container(
                  width: 3,
                  height: 5 + (bars[i] * 21).roundToDouble(),
                  margin: const EdgeInsets.only(right: 2),
                  decoration: BoxDecoration(color: i / bars.length < progress ? on : off, borderRadius: BorderRadius.circular(2)),
                ),
            ]),
          ),
        ),
      );
    });
  }
}

/// Only one voice note plays at a time.
_VoicePlayerState? _playing;

// Continuous playback: the players on screen, by message id, and the voice messages played in
// this run of the app (whether one was played is not stored). Same rule as the desktop app
// (app/src/lib/voiceQueue.ts).
final _players = <String, _VoicePlayerState>{};
final _played = <String>{};

/// The voice message to play after [currentId], or null (the next message is something else).
String? nextVoiceId(List<String> ids, Map<String, Message> messages, String currentId, Set<String> played) {
  final i = ids.indexOf(currentId);
  if (i < 0 || i + 1 >= ids.length) return null;
  final m = messages[ids[i + 1]];
  if (m == null || m.kind != 'voice' || m.deleted || m.viewOnce != null || played.contains(m.id)) return null;
  return m.attachments.isNotEmpty ? m.id : null;
}

class VoicePlayer extends StatefulWidget {
  const VoicePlayer({
    super.key,
    required this.message,
    required this.a,
    required this.playBg,
    required this.playFg,
    required this.waveOn,
    required this.waveOff,
    required this.meta,
    this.trailing,
  });

  final Message message;
  final Attachment a;
  final Color playBg, playFg, waveOn, waveOff, meta;

  /// At the end of the row, after the waveform; brings its own margin.
  final Widget? trailing;

  @override
  State<VoicePlayer> createState() => _VoicePlayerState();
}

class _VoicePlayerState extends State<VoicePlayer> {
  AudioPlayer? _player;
  StreamSubscription<Duration>? _posSub;
  StreamSubscription<PlayerState>? _stateSub;
  bool _isPlaying = false;
  Duration _pos = Duration.zero;
  late Duration _duration = Duration(milliseconds: widget.a.durationMs ?? 0);
  double _speed = 1;
  String? _loadedPath;
  File? _copy;

  @override
  void initState() {
    super.initState();
    _players[widget.message.id] = this;
  }

  @override
  void dispose() {
    if (_players[widget.message.id] == this) _players.remove(widget.message.id);
    if (_playing == this) _playing = null;
    releasePlayback(this);
    _posSub?.cancel();
    _stateSub?.cancel();
    _player?.dispose();
    final copy = _copy;
    if (copy != null) unawaited(discardExport(copy));
    super.dispose();
  }

  Future<AudioPlayer?> _ensure() async {
    final path = widget.a.localPath;
    if (path == null) return null;
    try {
      final p = _player ??= AudioPlayer();
      if (_loadedPath != path) {
        // The player needs a real file: a temporary decrypted copy, removed on dispose.
        final copy = _copy ??= await exportMedia(path, 'voice-${widget.a.id}.${path.split('.').last}');
        final d = await p.setFilePath(copy.path);
        _loadedPath = path;
        if (d != null && d > Duration.zero) setState(() => _duration = d);
        _posSub ??= p.positionStream.listen((pos) {
          if (mounted) setState(() => _pos = pos);
        });
        _stateSub ??= p.playerStateStream.listen((s) {
          if (!mounted) return;
          if (s.processingState == ProcessingState.completed) {
            final ended = s.playing;
            p.pause();
            p.seek(Duration.zero);
            setState(() {
              _isPlaying = false;
              _pos = Duration.zero;
            });
            if (ended) _playNext();
          } else {
            setState(() => _isPlaying = s.playing);
          }
        });
      }
      return p;
    } catch (e) {
      debugPrint('voice playback unavailable: $e');
      _playbackFailed();
      return null;
    }
  }

  /// It cannot be played: says so. The next try makes a new copy.
  void _playbackFailed() {
    final copy = _copy;
    _copy = null;
    _loadedPath = null;
    if (copy != null) unawaited(discardExport(copy));
    if (mounted) showPlaybackFailure(widget.message, widget.a, tr('mobile.viewOnce.openFailed'));
  }

  Future<void> _toggle() async {
    final p = await _ensure();
    if (p == null) return;
    if (p.playing) {
      await p.pause();
    } else {
      await _play(p);
    }
  }

  Future<void> _play(AudioPlayer p) async {
    final other = _playing;
    if (other != null && other != this) await other._player?.pause();
    _playing = this;
    // Video messages play in the chat too: never both.
    takePlayback(this, () => unawaited(_player?.pause()));
    _played.add(widget.message.id);
    await p.setSpeed(_speed);
    unawaited(p.play().catchError((Object e) {
      debugPrint('voice playback failed: $e');
      _playbackFailed();
    }));
  }

  void _takeSpeed(double speed) => setState(() => _speed = speed);

  /// This one ended: the next voice message of the chat plays, at the same speed.
  void _playNext() {
    final ids = appData.convMessages[widget.message.conversationId]?.ids ?? const <String>[];
    final next = nextVoiceId(ids, appData.messages, widget.message.id, _played);
    final player = next == null ? null : _players[next];
    if (player == null || !player.mounted || player.widget.a.localPath == null) return;
    unawaited(() async {
      player._takeSpeed(_speed);
      unawaited(Scrollable.ensureVisible(player.context, alignment: .5, duration: const Duration(milliseconds: 250)).catchError((_) {}));
      final p = await player._ensure();
      if (p != null && player.mounted) await player._play(p);
    }());
  }

  Future<void> _cycleSpeed() async {
    const speeds = [1.0, 1.5, 2.0];
    final next = speeds[(speeds.indexOf(_speed) + 1) % speeds.length];
    setState(() => _speed = next);
    await _player?.setSpeed(next);
  }

  @override
  Widget build(BuildContext context) {
    final a = widget.a;
    // Erased by the retention period: nothing to play.
    if (a.isExpired) return ExpiredMediaCard(attachments: [a], voice: true, metaColor: widget.meta);
    final has = a.localPath != null;
    final progress = _duration.inMilliseconds > 0 ? (_pos.inMilliseconds / _duration.inMilliseconds).clamp(0.0, 1.0) : 0.0;
    Widget button;
    if (!has) {
      button = a.downloadState == 'downloading'
          ? SizedBox.square(dimension: 18, child: CircularProgressIndicator(strokeWidth: 2, color: widget.playFg))
          : AppIcon('download', size: 19, color: widget.playFg);
    } else {
      button = AppIcon(_isPlaying ? 'pause' : 'play', size: 18, color: widget.playFg);
    }
    final shown = _isPlaying || _pos > Duration.zero ? _pos : _duration;
    return SizedBox(
      width: 250,
      child: Row(children: [
        SizedBox(
          width: 42,
          height: 42,
          child: Tap(
            onTap: has ? _toggle : () => downloadAttachment(widget.message, a),
            color: widget.playBg,
            radius: BorderRadius.circular(21),
            semanticLabel: context.t(!has ? 'message.download' : _isPlaying ? 'voice.pause' : 'voice.play'),
            child: Center(child: button),
          ),
        ),
        const SizedBox(width: 11),
        Expanded(
          child: Column(crossAxisAlignment: CrossAxisAlignment.start, mainAxisSize: MainAxisSize.min, children: [
            Waveform(
              wave: a.waveform,
              progress: progress,
              on: widget.waveOn,
              off: widget.waveOff,
              onSeek: has
                  ? (p) async {
                      final pl = await _ensure();
                      if (pl != null && _duration > Duration.zero) await pl.seek(_duration * p);
                    }
                  : null,
            ),
            const SizedBox(height: 4),
            Row(children: [
              Text(formatDuration(shown.inMilliseconds), style: ts(11.5, color: widget.meta, mono: true)),
              if (has && (_isPlaying || _speed != 1)) ...[
                const SizedBox(width: 8),
                GestureDetector(
                  onTap: _cycleSpeed,
                  child: Container(
                    padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 1),
                    decoration: BoxDecoration(color: widget.meta.withValues(alpha: .18), borderRadius: BorderRadius.circular(999)),
                    child: Text('${_speed == _speed.roundToDouble() ? _speed.toInt() : _speed}×', style: ts(11, weight: 700, color: widget.meta)),
                  ),
                ),
              ],
            ]),
          ]),
        ),
        ?widget.trailing,
      ]),
    );
  }
}
