// Making a story: first a photo or a video (camera or gallery) or a text, then the caption, the link
// and "Post". Of a video longer than a story may be, the piece to post is chosen here. It goes to all friends and lasts 24 hours; an account that may post for everybody
// chooses between the two, and for how long.

import 'dart:async';
import 'dart:io';
import 'dart:math' show min;

import 'package:flutter/material.dart';

import '../../app/globals.dart';
import '../../l10n/i18n.dart';
import '../../services/device_class.dart' show maxDisplaySide;
import '../../services/files.dart';
import '../../services/video_frame.dart';
import '../../services/video_shrink.dart';
import '../../state/actions.dart' show notifyError;
import '../../core/backend.dart' show CoreError;
import '../../state/stories.dart';
import '../../theme/app_theme.dart';
import '../../util/format.dart' show formatDuration;
import '../../widgets/app_icon.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/toast.dart';
import '../../widgets/ui.dart';
import '../conversation/send_media.dart' show ShrinkBar;
import 'story_video.dart';
import 'story_view.dart' show StoryLinkChip;
import 'story_widgets.dart';

void openNewStory(BuildContext context) => Navigator.of(context).push(MaterialPageRoute<void>(builder: (_) => const StoryNewPage(), settings: const RouteSettings(name: 'story_new')));

/// The editor of [photo] or [video], or of a text story without one; true once it was posted.
Future<bool> openStoryEditor(BuildContext context, {PickedFile? photo, PickedFile? video}) async =>
    await Navigator.of(context).push(MaterialPageRoute<bool>(builder: (_) => StoryEditPage(photo: photo, video: video), settings: const RouteSettings(name: 'story_edit'))) ?? false;

/// What a new story starts from.
enum _Start { text, photo, video }

/// Photo, video or text, and where the photo or video comes from.
class StoryNewPage extends StatefulWidget {
  const StoryNewPage({super.key});

  @override
  State<StoryNewPage> createState() => _StoryNewPageState();
}

class _StoryNewPageState extends State<StoryNewPage> {
  _Start _kind = _Start.photo;
  bool _picking = false;

  Future<void> _media(Future<PickedFile?> Function() pick) async {
    if (_picking) return;
    _picking = true;
    try {
      final f = await pick();
      if (f == null) return;
      if (mounted) {
        unawaited(_kind == _Start.video ? _edit(video: f) : _edit(photo: f));
      } else {
        discardPicked([f]);
      }
    } finally {
      _picking = false;
    }
  }

  /// Going back from the editor returns here, to choose again; a posted story closes this too.
  Future<void> _edit({PickedFile? photo, PickedFile? video}) async {
    if (await openStoryEditor(context, photo: photo, video: video) && mounted) Navigator.of(context).pop();
  }

  void _gallery() {
    final kind = _kind == _Start.video ? 'video' : 'image';
    unawaited(_media(() async => (await pickFiles(kind: kind)).firstOrNull));
  }

  void _main() {
    if (_kind == _Start.text) return unawaited(_edit());
    // Without a camera (a computer) it is a file.
    if (!isMobilePlatform) return _gallery();
    unawaited(_media(_kind == _Start.video ? () => recordVideo(limit: kStoryVideoMax) : takePhoto));
  }

  @override
  Widget build(BuildContext context) => StoryDark(builder: _page);

  Widget _page(BuildContext context) {
    final t = context.tk;
    final (icon, action) = switch (_kind) {
      _Start.text => ('text', context.t('mobile.story.write')),
      _Start.photo => ('camera', context.t(isMobilePlatform ? 'mobile.takePhoto' : 'mobile.choosePhoto')),
      _Start.video => ('video', context.t(isMobilePlatform ? 'mobile.recordVideo' : 'mobile.gallery')),
    };
    return Scaffold(
      backgroundColor: t.callBg,
      body: SafeArea(
        child: Column(children: [
          SizedBox(
            height: 52,
            child: Row(children: [
              const SizedBox(width: 8),
              IconBtn('x', size: 44, iconSize: 22, color: Colors.white, tooltip: context.t('common.close'), onPressed: () => Navigator.of(context).pop()),
              Expanded(
                child: Semantics(
                  header: true,
                  child: Text(context.t('mobile.story.newTitle'), maxLines: 1, overflow: TextOverflow.ellipsis, textAlign: TextAlign.center, style: ts(16, weight: 700, color: Colors.white)),
                ),
              ),
              const SizedBox(width: 52),
            ]),
          ),
          const SizedBox(height: 4),
          Expanded(
            child: Tap(
              key: const ValueKey('story-panel'),
              onTap: _main,
              color: t.callTile,
              radius: BorderRadius.circular(24),
              child: Center(
                child: Padding(
                  padding: const EdgeInsets.all(24),
                  child: Column(mainAxisSize: MainAxisSize.min, children: [
                    AppIcon(icon, size: 34, color: Colors.white70),
                    const SizedBox(height: 10),
                    Text(action, textAlign: TextAlign.center, style: ts(14, weight: 600, color: Colors.white70)),
                    if (_kind == _Start.video) ...[
                      const SizedBox(height: 6),
                      Text(context.t('mobile.story.videoLimit'), textAlign: TextAlign.center, style: ts(13, color: Colors.white70)),
                    ],
                  ]),
                ),
              ),
            ),
          ),
          const SizedBox(height: 14),
          Container(
            padding: const EdgeInsets.all(4),
            decoration: BoxDecoration(color: t.callTile, borderRadius: BorderRadius.circular(22)),
            child: Row(mainAxisSize: MainAxisSize.min, children: [
              for (final (kind, label) in [(_Start.text, context.t('annotate.text')), (_Start.photo, context.t('kinds.photo')), (_Start.video, context.t('kinds.video'))])
                Semantics(
                  selected: _kind == kind,
                  child: Tap(
                    key: ValueKey('story-kind-${kind.name}'),
                    onTap: () => setState(() => _kind = kind),
                    color: _kind == kind ? Colors.white : null,
                    radius: BorderRadius.circular(18),
                    padding: const EdgeInsets.symmetric(horizontal: 22, vertical: 9),
                    child: Text(label, style: ts(13.5, weight: 700, color: _kind == kind ? const Color(0xFF0B1210) : const Color(0xFFDCE4E0))),
                  ),
                ),
            ]),
          ),
          Padding(
            padding: const EdgeInsets.fromLTRB(40, 14, 40, 14),
            child: Row(mainAxisAlignment: MainAxisAlignment.spaceBetween, children: [
              SizedBox.square(
                dimension: 48,
                child: _kind != _Start.text && isMobilePlatform
                    ? IconBtn('image', size: 48, iconSize: 21, round: true, bg: t.callTile, color: Colors.white, tooltip: context.t('mobile.gallery'), onPressed: _gallery)
                    : null,
              ),
              Semantics(
                button: true,
                label: action,
                child: GestureDetector(
                  key: const ValueKey('story-shutter'),
                  onTap: _main,
                  child: Container(
                    width: 76,
                    height: 76,
                    padding: const EdgeInsets.all(5),
                    decoration: BoxDecoration(shape: BoxShape.circle, border: Border.all(color: Colors.white, width: 4)),
                    child: const DecoratedBox(decoration: BoxDecoration(shape: BoxShape.circle, color: Colors.white)),
                  ),
                ),
              ),
              const SizedBox.square(dimension: 48),
            ]),
          ),
        ]),
      ),
    );
  }
}

class StoryEditPage extends StatefulWidget {
  const StoryEditPage({super.key, this.photo, this.video});

  /// Without a photo and a video: a text story.
  final PickedFile? photo;
  final PickedFile? video;

  @override
  State<StoryEditPage> createState() => _StoryEditPageState();
}

class _StoryEditPageState extends State<StoryEditPage> {
  /// The caption, or the text of a text story.
  final _text = TextEditingController();
  int _background = kStoryBackgrounds.first;
  Uri? _link;
  bool _busy = false;

  /// The preview of the video, and a still frame of it until it plays.
  StoryClip? _clip;
  VideoFrame? _frame;

  /// Nothing more will be known of the video from [_frame].
  bool _framed = false;

  /// Where the piece to post begins, in a video longer than [kStoryVideoMax].
  Duration _from = Duration.zero;

  /// The video being made ready.
  ShrinkJob? _job;

  /// How long everybody sees it (seconds); null: friends only.
  int? _publicFor;

  /// [_publicFor], unless the feed no longer allows it. A video is for friends only.
  int? get _public => widget.video == null && stories.feed.value.publicDurations.contains(_publicFor) ? _publicFor : null;

  bool get _canPostPublic => widget.video == null && stories.feed.value.canPostPublic;

  /// Of the whole video; null while it is not known, or when it cannot be told.
  Duration? get _length {
    final ms = _frame?.durationMs;
    return _clip?.length ?? (ms == null ? null : Duration(milliseconds: ms));
  }

  /// The video is longer than a story may be: a piece of it is posted.
  bool get _tooLong => (_length ?? Duration.zero) > kStoryVideoMax + kStoryVideoSlack;

  /// This phone cannot read the video.
  bool get _unreadable => widget.video != null && _length == null && _framed && (_clip?.failed ?? true);

  @override
  void initState() {
    super.initState();
    final video = widget.video;
    if (video == null) return;
    _clip = StoryClip.preview(video.path)
      ..addListener(_clipMoved)
      ..play();
    unawaited(videoFrameOfFile(video.path).then((f) {
      if (!mounted) return;
      setState(() {
        _frame = f;
        _framed = true;
      });
    }));
  }

  /// What the page shows of the preview besides its picture.
  (Duration?, bool) _known = (null, false);

  void _clipMoved() {
    final known = (_clip?.length, _clip?.failed ?? false);
    if (!mounted || known == _known) return;
    setState(() => _known = known);
  }

  @override
  void dispose() {
    _clip?.dispose();
    _job?.cancel();
    // While it is being posted the file is still needed: _publish removes it then.
    if (!_busy) _discard();
    _text.dispose();
    super.dispose();
  }

  void _discard() {
    discardPicked([?widget.photo, ?widget.video]);
  }

  bool get _canPost => !_busy && (widget.photo != null || (widget.video != null ? _length != null : _text.text.trim().isNotEmpty));

  Future<void> _publish() async {
    if (!_canPost) return;
    FocusScope.of(context).unfocus();
    final text = String.fromCharCodes(_text.text.trim().runes.take(kStoryTextMax));
    final link = _link?.toString();
    final photo = widget.photo;
    final video = widget.video;
    setState(() => _busy = true);
    var posted = false;
    try {
      if (video != null) {
        posted = await _postVideo(video, text, link);
      } else {
        await stories.post(photo != null ? StoryDraft.photo(path: photo.path, text: text, link: link, publicFor: _public) : StoryDraft.text(text: text, background: _background, link: link, publicFor: _public));
        posted = true;
      }
    } catch (e) {
      notifyError(e);
    }
    if (!mounted) return _discard();
    setState(() => _busy = false);
    if (posted) {
      Navigator.of(context).pop(true);
    } else {
      _clip?.play();
    }
  }

  /// Makes the video ready (the chosen piece, in the one format every app plays) and posts it;
  /// false when it was given up or could not be done, which is then already said.
  Future<bool> _postVideo(PickedFile video, String text, String? link) async {
    _clip?.pause();
    final cut = _tooLong;
    final job = ShrinkJob();
    setState(() => _job = job);
    PickedFile? made;
    try {
      made = await cutStoryVideo(video, job, maxBytes: kStoryVideoMaxBytes, from: cut ? _from : null, to: cut ? _from + kStoryVideoMax : null);
    } finally {
      _job = null;
      job.dispose();
      if (mounted) setState(() {});
    }
    try {
      if (job.cancelled) return false;
      // A phone that could not make it again: a short and small one goes as it is. The core takes
      // the metadata out of it, as it does of every video.
      final file = made ?? (!cut && (video.size ?? kStoryVideoMaxBytes + 1) <= kStoryVideoMaxBytes ? video : null);
      if (file == null) {
        showToast(tr('mobile.story.videoFailed'), error: true);
        return false;
      }
      // From the piece itself, which may begin far from the frame shown here.
      final frame = await videoFrameOfFile(file.path) ?? (cut ? null : _frame);
      await stories.post(StoryDraft.video(path: file.path, width: frame?.width, height: frame?.height, thumbnail: frame?.dataUrl, text: text, link: link));
      return true;
    } on CoreError catch (e) {
      if (e.code != 'invalid_input') rethrow;
      debugPrint('story video: $e');
      showToast(tr('mobile.story.videoFailed'), error: true);
      return false;
    } finally {
      if (made != null) discardPicked([made]);
    }
  }

  Future<void> _editLink() async {
    final link = await showStoryLinkDialog(context, initial: _link);
    if (link != null && mounted) setState(() => _link = link);
  }

  Future<void> _chooseAudience(BuildContext context) async {
    final everyone = await _showAudienceSheet(context, everyone: _public != null);
    if (everyone == null || !mounted) return;
    setState(() => _publicFor = everyone ? _public ?? stories.feed.value.publicDurations.firstOrNull : null);
  }

  late final ImageProvider? _posterImage = _frame == null ? null : MemoryImage(_frame!.jpeg);
  ImageProvider? get _poster => _framed ? _posterImage : null;

  void _movePiece(Duration from) {
    setState(() => _from = from);
    _clip?.start = from;
  }

  // The right to post for everybody may come and go while the page is open.
  @override
  Widget build(BuildContext context) => PopScope(
        canPop: !_busy,
        child: StoryDark(builder: (context) => ListenableBuilder(listenable: stories.feed, builder: (context, _) => _page(context))),
      );

  Widget _page(BuildContext context) {
    final t = context.tk;
    final mq = MediaQuery.of(context);
    final photo = widget.photo;
    final video = widget.video;
    final media = photo != null || video != null;
    final bg = media ? t.callBg : Color(_background);
    final tool = t.callBg.withValues(alpha: .6);
    final public = _public;
    return Scaffold(
      backgroundColor: bg,
      body: Stack(fit: StackFit.expand, children: [
        if (video != null)
          _unreadable
              ? Center(
                  child: Padding(
                    padding: const EdgeInsets.symmetric(horizontal: 32),
                    child: Text(context.t('mobile.story.videoFailed'), textAlign: TextAlign.center, style: ts(15, weight: 600, color: Colors.white)),
                  ),
                )
              : StoryClipView(clip: _clip, poster: _poster, over: _length == null ? const Spinner() : null),
        if (photo != null)
          Image.file(File(photo.path),
              fit: BoxFit.contain, cacheWidth: min(1600, maxDisplaySide), errorBuilder: (_, _, _) => const Center(child: AppIcon('image', size: 34, color: Colors.white70))),
        if (media) ...[
          const Align(alignment: Alignment.topCenter, child: StoryShade(top: true, height: 190)),
          const Align(alignment: Alignment.bottomCenter, child: StoryShade(top: false, height: 260)),
        ],
        SafeArea(
          minimum: const EdgeInsets.fromLTRB(12, 8, 12, 12),
          child: Column(children: [
            Row(children: [
              IconBtn('back', size: 44, iconSize: 22, round: true, bg: tool, color: Colors.white, tooltip: context.t('common.back'), onPressed: _busy ? null : () => Navigator.of(context).pop()),
              const SizedBox(width: 8),
              Expanded(
                child: media
                    ? const SizedBox()
                    : SingleChildScrollView(
                        scrollDirection: Axis.horizontal,
                        reverse: true,
                        child: Row(children: [
                          for (final (i, c) in kStoryBackgrounds.indexed)
                            Semantics(
                              button: true,
                              selected: c == _background,
                              label: '${context.t('mobile.story.background')} ${i + 1}',
                              child: GestureDetector(
                                key: ValueKey('story-bg-$i'),
                                behavior: HitTestBehavior.opaque,
                                onTap: _busy ? null : () => setState(() => _background = c),
                                child: Padding(
                                  padding: const EdgeInsets.symmetric(horizontal: 5, vertical: 8),
                                  child: Container(
                                    width: 28,
                                    height: 28,
                                    decoration: BoxDecoration(color: Color(c), shape: BoxShape.circle, border: Border.all(color: c == _background ? Colors.white : Colors.white38, width: c == _background ? 3 : 1.5)),
                                  ),
                                ),
                              ),
                            ),
                        ]),
                      ),
              ),
              if (video != null) StorySoundButton(bg: tool),
            ]),
            Expanded(
              child: media
                  ? const SizedBox()
                  : Center(
                      child: TextField(
                        key: const ValueKey('story-text'),
                        controller: _text,
                        autofocus: true,
                        enabled: !_busy,
                        maxLines: null,
                        maxLength: kStoryTextMax,
                        textAlign: TextAlign.center,
                        textCapitalization: TextCapitalization.sentences,
                        onChanged: (_) => setState(() {}),
                        cursorColor: Colors.white,
                        style: ts(storyTextSize(_text.text), weight: 800, color: Colors.white, height: 1.25, letterSpacing: -.4),
                        decoration: InputDecoration(
                          border: InputBorder.none,
                          counterText: '',
                          contentPadding: const EdgeInsets.symmetric(horizontal: 16, vertical: 12),
                          hintText: context.t('mobile.story.write'),
                          hintMaxLines: 3,
                          hintStyle: ts(30, weight: 800, color: Colors.white60, height: 1.25, letterSpacing: -.4),
                        ),
                      ),
                    ),
            ),
            Align(
              alignment: AlignmentDirectional.centerStart,
              child: _link != null
                  ? StoryLinkChip(uri: _link!, onTap: _busy ? null : _editLink, onRemove: _busy ? null : () => setState(() => _link = null))
                  : Tap(
                      key: const ValueKey('story-add-link'),
                      onTap: _busy ? null : _editLink,
                      color: tool,
                      radius: BorderRadius.circular(22),
                      child: Container(
                        constraints: const BoxConstraints(minHeight: 44),
                        padding: const EdgeInsets.symmetric(horizontal: 14),
                        child: Row(mainAxisSize: MainAxisSize.min, children: [
                          const AppIcon('link', size: 17, color: Colors.white),
                          const SizedBox(width: 8),
                          Flexible(child: Text(context.t('mobile.story.addLink'), style: ts(14, weight: 650, color: Colors.white))),
                        ]),
                      ),
                    ),
            ),
            const SizedBox(height: 10),
            if (_tooLong) ...[
              _PieceSlider(length: _length!, from: _from, color: tool, onChanged: _busy ? null : _movePiece),
              const SizedBox(height: 10),
            ],
            if (media) ...[
              StoryField(key: const ValueKey('story-caption'), controller: _text, hint: context.t('composer.caption'), maxLength: kStoryTextMax),
              const SizedBox(height: 10),
            ],
            if (_job != null)
              Container(
                margin: const EdgeInsets.only(bottom: 10),
                padding: const EdgeInsets.fromLTRB(8, 12, 8, 0),
                decoration: BoxDecoration(color: tool, borderRadius: BorderRadius.circular(18)),
                child: ShrinkBar(job: _job!, canSendOriginal: false),
              ),
            if (public != null) ...[
              _PublicOptions(durations: stories.feed.value.publicDurations, chosen: public, color: tool, onChoose: _busy ? null : (s) => setState(() => _publicFor = s)),
              const SizedBox(height: 10),
            ],
            Row(children: [
              Expanded(
                child: Tap(
                  key: const ValueKey('story-audience'),
                  onTap: _canPostPublic && !_busy ? () => _chooseAudience(context) : null,
                  color: tool,
                  radius: BorderRadius.circular(26),
                  child: Container(
                    constraints: const BoxConstraints(minHeight: 52),
                    padding: const EdgeInsets.fromLTRB(14, 6, 14, 6),
                    child: Row(children: [
                      AppIcon(public == null ? 'users' : 'globe', size: 20, color: Colors.white),
                      const SizedBox(width: 10),
                      Expanded(
                        child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                          Text(context.t(public == null ? 'mobile.story.friends' : 'stories.everyone'), maxLines: public == null ? 1 : 2, overflow: TextOverflow.ellipsis, style: ts(14, weight: 700, color: Colors.white)),
                          Text(public == null ? context.t('mobile.story.visible') : storyVisibleFor(context, public), maxLines: 2, overflow: TextOverflow.ellipsis, style: ts(12, color: const Color(0xFFDCE4E0))),
                        ]),
                      ),
                      if (_canPostPublic) const RotatedBox(quarterTurns: 1, child: AppIcon('chevron', size: 16, color: Colors.white)),
                    ]),
                  ),
                ),
              ),
              const SizedBox(width: 8),
              ConstrainedBox(
                constraints: BoxConstraints(maxWidth: mq.size.width * .5),
                child: Btn(
                  key: const ValueKey('story-publish'),
                  label: context.t('mobile.story.publish'),
                  icon: 'send',
                  height: 52,
                  expand: false,
                  busy: _busy,
                  onPressed: _canPost ? _publish : null,
                ),
              ),
            ]),
          ]),
        ),
      ]),
    );
  }
}

/// Which [kStoryVideoMax] of a longer video are posted.
class _PieceSlider extends StatelessWidget {
  const _PieceSlider({required this.length, required this.from, required this.color, required this.onChanged});
  final Duration length;
  final Duration from;
  final Color color;
  final ValueChanged<Duration>? onChanged;

  @override
  Widget build(BuildContext context) {
    final last = (length - kStoryVideoMax).inMilliseconds.toDouble();
    String time(Duration d) => formatDuration(d.inMilliseconds);
    final piece = '${time(from)} – ${time(from + kStoryVideoMax)}';
    return Container(
      padding: const EdgeInsets.fromLTRB(14, 10, 14, 10),
      decoration: BoxDecoration(color: color, borderRadius: BorderRadius.circular(18)),
      child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Row(children: [
          Expanded(child: Text(context.t('mobile.story.videoPart'), style: ts(13, weight: 600, color: Colors.white))),
          const SizedBox(width: 8),
          Text(piece, textDirection: TextDirection.ltr, style: ts(13, color: const Color(0xFFDCE4E0), mono: true)),
        ]),
        const SizedBox(height: 6),
        SliderTheme(
          data: SliderThemeData(
            trackHeight: 3,
            activeTrackColor: Colors.white,
            inactiveTrackColor: Colors.white24,
            thumbColor: Colors.white,
            disabledThumbColor: Colors.white54,
            overlayShape: SliderComponentShape.noOverlay,
          ),
          child: Slider(
            key: const ValueKey('story-piece'),
            value: from.inMilliseconds.toDouble().clamp(0, last),
            max: last,
            semanticFormatterCallback: (_) => piece,
            onChanged: onChanged == null ? null : (v) => onChanged!(Duration(milliseconds: v.round())),
          ),
        ),
      ]),
    );
  }
}

/// What goes with a story for everybody: that it is not private, and how long it stays.
class _PublicOptions extends StatelessWidget {
  const _PublicOptions({required this.durations, required this.chosen, required this.color, required this.onChoose});
  final List<int> durations;
  final int chosen;
  final Color color;
  final ValueChanged<int>? onChoose;

  @override
  Widget build(BuildContext context) => Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
        Container(
          padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 8),
          decoration: BoxDecoration(color: color, borderRadius: BorderRadius.circular(18)),
          child: Text(context.t('stories.publicNote'), style: ts(12.5, color: Colors.white, height: 1.35)),
        ),
        const SizedBox(height: 8),
        Wrap(spacing: 6, runSpacing: 6, children: [
          for (final s in durations)
            Semantics(
              selected: s == chosen,
              child: Tap(
                key: ValueKey('story-for-$s'),
                onTap: onChoose == null ? null : () => onChoose!(s),
                color: s == chosen ? Colors.white : color,
                radius: BorderRadius.circular(20),
                padding: const EdgeInsets.symmetric(horizontal: 13, vertical: 11),
                child: Text(storyDurationLabel(context, s), style: ts(13, weight: 700, color: s == chosen ? const Color(0xFF0B1210) : const Color(0xFFDCE4E0))),
              ),
            ),
        ]),
      ]);
}

/// Who sees the story: true for everybody, false for friends, null when closed.
Future<bool?> _showAudienceSheet(BuildContext context, {required bool everyone}) => showModalBottomSheet<bool>(
      context: context,
      useSafeArea: true,
      isScrollControlled: true,
      builder: (ctx) {
        final t = ctx.tk;
        Widget choice(bool value, {required String icon, required String label, required String sub}) => Semantics(
              selected: everyone == value,
              child: Tap(
                key: ValueKey(value ? 'story-to-everyone' : 'story-to-friends'),
                onTap: () => Navigator.of(ctx).pop(value),
                padding: const EdgeInsets.symmetric(horizontal: 20, vertical: 12),
                child: Row(children: [
                  AppIcon(icon, size: 21, color: t.muted),
                  const SizedBox(width: 16),
                  Expanded(
                    child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                      Text(label, style: ts(15.5, weight: 650, color: t.ink)),
                      const SizedBox(height: 2),
                      Text(sub, style: ts(13, color: t.muted, height: 1.35)),
                    ]),
                  ),
                  const SizedBox(width: 12),
                  RadioDot(on: everyone == value),
                ]),
              ),
            );
        return SafeArea(
          top: false,
          child: SingleChildScrollView(
            padding: const EdgeInsets.only(top: 10, bottom: 8),
            child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, mainAxisSize: MainAxisSize.min, children: [
              Center(child: Container(width: 40, height: 4, decoration: BoxDecoration(color: t.line, borderRadius: BorderRadius.circular(2)))),
              Padding(
                padding: const EdgeInsets.fromLTRB(20, 14, 20, 6),
                child: Text(ctx.t('stories.audience'), style: ts(13, weight: 600, color: t.muted)),
              ),
              choice(false, icon: 'users', label: ctx.t('mobile.story.friends'), sub: ctx.t('mobile.story.visible')),
              choice(true, icon: 'globe', label: ctx.t('stories.everyone'), sub: ctx.t('stories.publicNote')),
            ]),
          ),
        );
      },
    );

/// Asks for the link of a story; null when closed. Only a web address is let through.
Future<Uri?> showStoryLinkDialog(BuildContext context, {Uri? initial}) =>
    showAppDialog<Uri>(context, title: context.t('mobile.story.addLink'), builder: (_) => _LinkForm(initial: initial));

class _LinkForm extends StatefulWidget {
  const _LinkForm({this.initial});
  final Uri? initial;

  @override
  State<_LinkForm> createState() => _LinkFormState();
}

class _LinkFormState extends State<_LinkForm> {
  late final _url = TextEditingController(text: widget.initial?.toString() ?? '');
  bool _wrong = false;

  @override
  void dispose() {
    _url.dispose();
    super.dispose();
  }

  void _done() {
    final uri = storyLink(_url.text);
    if (uri == null) {
      setState(() => _wrong = true);
    } else {
      Navigator.of(context).pop(uri);
    }
  }

  @override
  Widget build(BuildContext context) => Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        AppField(
          key: const ValueKey('story-link-field'),
          controller: _url,
          hint: 'https://',
          autofocus: true,
          keyboardType: TextInputType.url,
          maxLength: kStoryLinkMax,
          error: _wrong ? context.t('assistant.conn.errUrl') : null,
          onChanged: (_) => setState(() => _wrong = false),
          onSubmitted: (_) => _done(),
        ),
        const SizedBox(height: 18),
        DialogActions(children: [
          Btn(label: context.t('common.cancel'), kind: BtnKind.secondary, height: 42, expand: false, onPressed: () => Navigator.of(context).pop()),
          Btn(key: const ValueKey('story-link-ok'), label: context.t('common.add'), height: 42, expand: false, onPressed: _url.text.trim().isEmpty ? null : _done),
        ]),
      ]);
}
