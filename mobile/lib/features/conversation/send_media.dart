// "Send to …" screen for picked photos / videos / documents, with a caption.

import 'dart:io';
import 'dart:math' show min;
import 'dart:typed_data';
import 'dart:ui' as ui;

import 'package:flutter/material.dart';

import '../../app/globals.dart';
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../services/device_class.dart' show maxDisplaySide;
import '../../services/files.dart';
import '../../services/media.dart';
import '../../services/video_frame.dart';
import '../../services/video_shrink.dart';
import '../../state/media_settings.dart';
import '../../state/actions.dart';
import '../../theme/app_theme.dart';
import '../../util/format.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/toast.dart';
import '../../widgets/ui.dart';
import 'attachments.dart';
import 'image_editor.dart';
import 'scheduled.dart';
import 'view_once_bubble.dart' show ViewOnceToggle;

void openSendMedia(BuildContext context, String conversationId, List<PickedFile> files, {required bool media, bool viewOnce = false}) {
  Navigator.of(context).push(MaterialPageRoute<void>(builder: (_) => SendMediaPage(conversationId: conversationId, files: files, media: media, viewOnce: viewOnce)));
}

Future<({int width, int height})?> imageSize(String path) async {
  try {
    final buffer = await ui.ImmutableBuffer.fromFilePath(path);
    final desc = await ui.ImageDescriptor.encoded(buffer);
    final r = (width: desc.width, height: desc.height);
    desc.dispose();
    buffer.dispose();
    return r;
  } catch (_) {
    return null;
  }
}

class SendMediaPage extends StatefulWidget {
  const SendMediaPage({super.key, required this.conversationId, required this.files, required this.media, this.alsoTo = const [], this.caption, this.onSent, this.viewOnce = false});
  final String conversationId;
  final List<PickedFile> files;
  final bool media;

  /// More chats the same files go to ("Share to Dialog", chats/share_in_page.dart).
  final List<String> alsoTo;

  /// What the caption starts with.
  final String? caption;

  /// "View once" starts turned on.
  final bool viewOnce;

  /// After the files were sent and the page closed.
  final VoidCallback? onSent;

  @override
  State<SendMediaPage> createState() => _SendMediaPageState();
}

class _SendMediaPageState extends State<SendMediaPage> {
  late final List<PickedFile> _files = [...widget.files];
  // Every file shown here: their temporary copies are removed when the page closes (sent or not).
  late final List<PickedFile> _picked = [...widget.files];
  late final _caption = TextEditingController(text: widget.caption ?? '');
  List<String> get _targets => [widget.conversationId, ...widget.alsoTo];

  /// Videos being shrunk before they are sent.
  ShrinkJob? _job;
  bool _sending = false;
  late bool _viewOnceOn = widget.viewOnce;
  // Photos and videos covered until each person reveals them (not files).
  bool _spoiler = false;
  // HD: this send in high (or standard) quality instead of the media setting.
  bool _hd = mediaSettings.value.highQuality;

  /// The HD button: photos always; videos where they can be shrunk.
  bool get _canHd => widget.media && _files.any((f) => f.isImage || (f.isVideo && canShrinkVideos));

  /// The still frames of the videos in this send, by the path of the file that goes: taken once,
  /// however many chats it goes to.
  final _frames = <String, Future<VideoFrame?>>{};

  /// Starts taking the frames of the picked videos, one after the other, while they are being
  /// shrunk. Never for a view-once video: nothing of it is shown before it is opened.
  void _takeFrames() {
    _frames.clear();
    if (!widget.media || _viewOnce) return;
    Future<void> last = Future.value();
    for (final f in _files.where((f) => f.isVideo)) {
      last = _frames[f.path] = last.then((_) => videoFrameOfFile(f.path));
    }
  }

  /// A video as it goes, with its frame when one could be taken.
  Future<OutgoingAttachment> _video(PickedFile f) async {
    final frame = await _frames[f.path];
    return OutgoingAttachment(
      path: f.path,
      fileName: f.name,
      mime: f.mime,
      kind: 'video',
      width: frame?.width,
      height: frame?.height,
      durationMs: frame?.durationMs,
      thumbnail: frame?.dataUrl,
      spoiler: _spoiler,
    );
  }

  /// Every file as it goes: videos shrunk to 720p in standard quality where possible
  /// (temporary copies, removed with the picked files), the rest as they are. All of them before
  /// anything is sent, so that giving up sends nothing: null then.
  Future<List<PickedFile>?> _prepared() async {
    if (!widget.media || _hd || !canShrinkVideos) return [..._files];
    final job = ShrinkJob();
    final out = <PickedFile>[];
    if (mounted) setState(() => _job = job);
    try {
      for (final f in [..._files]) {
        final small = f.isVideo ? await shrinkVideo(f, job) : null;
        if (small != null) {
          _picked.add(small);
          // The frame of the original, with the size of the copy.
          final frame = _frames[f.path];
          if (frame != null) {
            _frames[small.path] = frame.then((v) {
              if (v == null) return null;
              final size = shrunkVideoSize(v.width, v.height);
              return VideoFrame(jpeg: v.jpeg, width: size.width, height: size.height, durationMs: v.durationMs);
            });
          }
        }
        if (job.cancelled) return null;
        out.add(small ?? f);
      }
      return out;
    } finally {
      if (mounted) setState(() => _job = null);
      // After the frame that no longer shows it.
      WidgetsBinding.instance.addPostFrameCallback((_) => job.dispose());
    }
  }

  void _close() {
    if (!mounted) return;
    Navigator.of(context).pop();
    widget.onSent?.call();
  }

  /// View once is possible only for exactly one photo or video.
  bool get _canViewOnce => widget.media && _files.length == 1 && (_files.first.isImage || _files.first.isVideo);
  bool get _viewOnce => _viewOnceOn && _canViewOnce;

  void _toggleViewOnce() {
    setState(() {
      _viewOnceOn = !_viewOnce;
      // A view-once message carries no caption.
      if (_viewOnceOn) _caption.clear();
    });
    showToast(tr(_viewOnceOn ? 'mobile.viewOnce.on' : 'mobile.viewOnce.off'));
  }

  @override
  void dispose() {
    _caption.dispose();
    if (!_sending) discardPicked(_picked);
    super.dispose();
  }

  Future<void> _sendViewOnce(String conversationId, PickedFile f, bool silent) async {
    final size = f.isImage ? await imageSize(f.path) : null;
    await sendMessage(
      conversationId: conversationId,
      attachments: [
        OutgoingAttachment(
          path: f.path,
          fileName: f.name,
          mime: f.mime,
          kind: f.isImage ? 'image' : 'video',
          width: size?.width,
          height: size?.height,
          hd: f.isImage ? _hd : null,
          spoiler: _spoiler,
        ),
      ],
      viewOnce: true,
      silent: silent,
    );
  }

  /// The photos in one message, then each video and each other file in its own; the caption with
  /// the first of them.
  Future<void> _sendTo(String conversationId, List<PickedFile> files, String? text, bool silent) async {
    final images = widget.media ? files.where((f) => f.isImage).toList() : <PickedFile>[];
    final videos = widget.media ? files.where((f) => f.isVideo).toList() : <PickedFile>[];
    final others = files.where((f) => !images.contains(f) && !videos.contains(f)).toList();
    var captionUsed = false;
    if (images.isNotEmpty) {
      final atts = <OutgoingAttachment>[];
      for (final f in images) {
        final size = await imageSize(f.path);
        atts.add(OutgoingAttachment(path: f.path, fileName: f.name, mime: f.mime, kind: 'image', width: size?.width, height: size?.height, hd: _hd, spoiler: _spoiler));
      }
      await sendMessage(conversationId: conversationId, text: text, attachments: atts, silent: silent);
      captionUsed = true;
    }
    for (final (f, kind) in [for (final v in videos) (v, 'video'), for (final o in others) (o, 'file')]) {
      await sendMessage(
        conversationId: conversationId,
        text: captionUsed ? null : text,
        attachments: [kind == 'video' ? await _video(f) : OutgoingAttachment(path: f.path, fileName: f.name, mime: f.mime, kind: kind)],
        silent: silent,
      );
      captionUsed = true;
    }
  }

  /// Long press on Send: without sound, or later. View once and private replies cannot be
  /// scheduled; in the chat with ourselves nobody is notified.
  Future<void> _sendOptions() async {
    final later = !_viewOnce && !_privateReply;
    if (_targets.every((id) => appData.conversations[id]?.noteToSelf ?? false)) {
      if (later) await _sendLater();
      return;
    }
    final how = await askSendHow(context, later: later);
    if (how == null || !mounted || _sending) return;
    await (how.later ? _sendLater(silent: how.silent) : _send(silent: how.silent));
  }

  Future<void> _send({bool silent = false}) async {
    setState(() => _sending = true);
    try {
      _takeFrames();
      final files = await _prepared();
      if (files == null) return;
      // Checked as they go: a video over the limit may fit once shrunk.
      final max = appData.serverInfo?.maxAttachmentBytes ?? 0;
      final tooBig = max > 0 ? files.where((f) => (f.size ?? 0) > max).firstOrNull : null;
      if (tooBig != null) {
        showToast(tr('composer.tooBig', args: {'name': tooBig.name, 'max': formatBytes(max, currentLanguage)}), error: true);
        return;
      }
      final viewOnce = _viewOnce;
      final text = _caption.text.trim().isEmpty ? null : _caption.text.trim();
      for (final id in _targets) {
        await (viewOnce ? _sendViewOnce(id, files.first, silent) : _sendTo(id, files, text, silent));
      }
      _close();
    } finally {
      if (mounted) {
        setState(() => _sending = false);
      } else {
        // Closed while sending: the copies were kept until the core had read them.
        discardPicked(_picked);
      }
    }
  }

  /// A private reply (quoting a group's message) cannot be sent later (state/actions.dart).
  bool get _privateReply => isPrivateReply(appData.composing[widget.conversationId]?.replyTo, widget.conversationId);

  /// "Send later": all the files in one message, with the caption, at a
  /// chosen time from this phone.
  Future<void> _sendLater({bool silent = false}) async {
    if (_viewOnce || _sending || _privateReply) return;
    final at = await pickSendLater(context);
    if (at == null || !mounted) return;
    setState(() => _sending = true);
    try {
      _takeFrames();
      final files = await _prepared();
      if (files == null) return;
      final atts = <OutgoingAttachment>[];
      for (final f in files) {
        if (widget.media && f.isVideo) {
          atts.add(await _video(f));
          continue;
        }
        final image = widget.media && f.isImage;
        final size = image ? await imageSize(f.path) : null;
        atts.add(OutgoingAttachment(
          path: f.path,
          fileName: f.name,
          mime: f.mime,
          kind: image ? 'image' : 'file',
          width: size?.width,
          height: size?.height,
          hd: image ? _hd : null,
          spoiler: image && _spoiler,
        ));
      }
      final text = _caption.text.trim().isEmpty ? null : _caption.text.trim();
      var all = true;
      for (final id in _targets) {
        all = await scheduleMessage(conversationId: id, sendAt: at, text: text, attachments: atts, silent: silent) != null && all;
      }
      if (all) {
        showToast(tr('scheduled.scheduledFor', args: {'when': formatDateTime(at, currentLanguage)}));
        _close();
      }
    } finally {
      if (mounted) {
        setState(() => _sending = false);
      } else {
        discardPicked(_picked);
      }
    }
  }

  Future<void> _addMore() async {
    final more = await pickFiles(kind: widget.media ? 'media' : 'any', multiple: true);
    if (more.isNotEmpty) {
      _picked.addAll(more);
      setState(() => _files.addAll(more));
    }
  }

  /// Opens a picked image in the editor; the edited copy takes its place.
  Future<void> _edit(PickedFile f) async {
    final Uint8List bytes;
    try {
      bytes = await File(f.path).readAsBytes();
    } catch (_) {
      showToast(tr('annotate.loadFailed'), error: true);
      return;
    }
    if (!mounted) return;
    final edited = await openImageEditor(context, bytes: bytes);
    if (edited == null || !mounted) return;
    final name = editedFileName(f.name);
    final file = File(await appTempPath('edit-$name'));
    await file.writeAsBytes(edited.bytes, flush: true);
    final next = PickedFile(path: file.path, name: name, mime: 'image/png', size: edited.bytes.length);
    // Temporary like the picked copies: removed when the page closes.
    _picked.add(next);
    if (!mounted) return;
    setState(() {
      final i = _files.indexOf(f);
      if (i >= 0) _files[i] = next;
    });
  }

  void _remove(PickedFile f) {
    if (_sending) return;
    setState(() => _files.remove(f));
    if (_files.isEmpty) Navigator.of(context).pop();
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final title = [for (final id in _targets) appData.conversations[id]?.title ?? ''].join(', ');
    final lang = context.lang;
    Widget removeBtn(PickedFile f) => Positioned(
          top: 6,
          right: 6,
          child: GestureDetector(
            onTap: () => _remove(f),
            child: Container(
              width: 26,
              height: 26,
              decoration: BoxDecoration(color: t.ink, shape: BoxShape.circle),
              child: Center(child: AppIcon('x', size: 14, color: t.pane)),
            ),
          ),
        );
    Widget editBtn(PickedFile f) => Positioned(
          top: 6,
          left: 6,
          child: Semantics(
            button: true,
            label: context.t('annotate.title'),
            child: GestureDetector(
              onTap: _sending ? null : () => _edit(f),
              child: Container(
                width: 34,
                height: 34,
                decoration: BoxDecoration(color: t.ink, shape: BoxShape.circle),
                child: Center(child: AppIcon('edit', size: 16, color: t.pane)),
              ),
            ),
          ),
        );
    bool editable(PickedFile f) => f.isImage && !f.mime.startsWith('image/gif') && !f.mime.startsWith('image/svg');
    Widget preview(PickedFile f, {double? height}) => ClipRRect(
          borderRadius: BorderRadius.circular(12),
          child: f.isImage
              ? Image.file(File(f.path), height: height, fit: height == null ? BoxFit.cover : BoxFit.contain, cacheWidth: min(1200, maxDisplaySide))
              : Container(
                  color: t.sunk,
                  child: Column(mainAxisAlignment: MainAxisAlignment.center, children: [
                    AppIcon('movie', size: 36, color: t.muted),
                    const SizedBox(height: 4),
                    Padding(
                      padding: const EdgeInsets.symmetric(horizontal: 8),
                      child: Text(f.name, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(12, color: t.muted)),
                    ),
                  ]),
                ),
        );
    Widget body;
    if (widget.media && _files.length == 1) {
      body = Padding(
        padding: const EdgeInsets.all(16),
        child: Stack(children: [
          Center(child: preview(_files.first, height: double.infinity)),
          removeBtn(_files.first),
          if (editable(_files.first)) editBtn(_files.first),
        ]),
      );
    } else if (widget.media) {
      body = GridView.count(
        crossAxisCount: 2,
        padding: const EdgeInsets.all(16),
        mainAxisSpacing: 8,
        crossAxisSpacing: 8,
        children: [
          for (final f in _files) Stack(fit: StackFit.expand, children: [preview(f), removeBtn(f), if (editable(f)) editBtn(f)]),
        ],
      );
    } else {
      body = ListView(padding: const EdgeInsets.all(16), children: [
        for (final f in _files)
          Container(
            margin: const EdgeInsets.only(bottom: 8),
            padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
            decoration: BoxDecoration(color: t.sunk, borderRadius: BorderRadius.circular(12)),
            child: Row(children: [
              FileIcon(name: f.name, bg: t.pane),
              const SizedBox(width: 12),
              Expanded(
                child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                  Text(f.name, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(14, weight: 600, color: t.ink)),
                  Text(f.size != null ? formatBytes(f.size!, lang) : f.mime, style: ts(12, color: t.muted)),
                ]),
              ),
              IconBtn('x', size: 32, iconSize: 16, color: t.muted, tooltip: context.t('common.remove'), onPressed: () => _remove(f)),
            ]),
          ),
      ]);
    }
    return PaneScaffold(
      header: PaneHeader(title: context.t('composer.sendTo', args: {'name': title}), backIcon: 'x'),
      body: body,
      bottom: Container(
        padding: EdgeInsets.fromLTRB(10, 10, 10, 12 + MediaQuery.of(context).padding.bottom),
        decoration: BoxDecoration(color: t.pane, border: Border(top: BorderSide(color: t.line))),
        child: Column(mainAxisSize: MainAxisSize.min, children: [
          if (_job != null) ShrinkBar(job: _job!),
          if (widget.media)
            Padding(
              padding: const EdgeInsets.fromLTRB(6, 0, 6, 6),
              child: Tap(
                key: const ValueKey('spoiler-toggle'),
                onTap: _sending ? null : () => setState(() => _spoiler = !_spoiler),
                radius: BorderRadius.circular(10),
                padding: const EdgeInsets.symmetric(vertical: 6),
                child: Row(children: [
                  AppIcon('eyeoff', size: 18, color: _spoiler ? t.accentText : t.muted),
                  const SizedBox(width: 10),
                  Expanded(
                    child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                      Text(context.t('spoiler.toggle'), style: ts(14, weight: 600, color: t.ink)),
                      Text(context.t('spoiler.hint'), style: ts(12, color: t.muted)),
                    ]),
                  ),
                  ToggleSwitch(on: _spoiler),
                ]),
              ),
            ),
          Row(crossAxisAlignment: CrossAxisAlignment.end, children: [
            IconBtn('plus', size: 44, iconSize: 20, round: true, bg: t.sunk, color: t.ink, tooltip: context.t('composer.addMore'), onPressed: _sending ? null : _addMore),
            const SizedBox(width: 8),
            Expanded(
              child: Container(
                constraints: const BoxConstraints(minHeight: 44),
                padding: const EdgeInsets.symmetric(horizontal: 16),
                decoration: BoxDecoration(color: t.sunk, borderRadius: BorderRadius.circular(t.rInput.clamp(0, 22))),
                child: TextField(
                  enableIMEPersonalizedLearning: imePersonalizedLearning,
                  controller: _caption,
                  enabled: !_viewOnce,
                  minLines: 1,
                  maxLines: 4,
                  style: ts(15, color: t.ink),
                  decoration: InputDecoration(
                    isDense: true,
                    border: InputBorder.none,
                    hintText: context.t(_viewOnce ? 'viewOnce.noCaption' : 'composer.caption'),
                    hintStyle: ts(15, color: t.ink.withValues(alpha: .5)),
                    contentPadding: const EdgeInsets.symmetric(vertical: 12),
                  ),
                ),
              ),
            ),
            if (_canHd) ...[
              const SizedBox(width: 8),
              Tooltip(
                message: context.t(_hd ? 'mediaSettings.hdOn' : 'mediaSettings.hdOff'),
                child: SizedBox(
                  width: 44,
                  height: 44,
                  child: Tap(
                    onTap: _sending ? null : () => setState(() => _hd = !_hd),
                    color: _hd ? t.accent : t.sunk,
                    radius: BorderRadius.circular(22),
                    semanticLabel: context.t(_hd ? 'mediaSettings.hdOn' : 'mediaSettings.hdOff'),
                    child: Center(child: Text(context.t('mediaSettings.hd'), style: ts(13, weight: 700, color: _hd ? t.onAccent : t.ink))),
                  ),
                ),
              ),
            ],
            if (_canViewOnce) ...[
              const SizedBox(width: 8),
              ViewOnceToggle(on: _viewOnce, onPressed: _sending ? null : _toggleViewOnce),
            ],
            const SizedBox(width: 8),
            GestureDetector(
              onLongPress: _sending ? null : () => _sendOptions(),
              child: Btn(
                label: _files.length > 1 ? '${context.t('composer.send')} (${_files.length})' : context.t('composer.send'),
                icon: 'send',
                height: 44,
                expand: false,
                busy: _sending,
                onPressed: _send,
              ),
            ),
          ]),
        ]),
      ),
    );
  }
}

/// "Compressing video…" above the send row, with giving up and sending the original.
class ShrinkBar extends StatelessWidget {
  const ShrinkBar({super.key, required this.job, this.canSendOriginal = true});
  final ShrinkJob job;

  /// A story always takes the shrunk one.
  final bool canSendOriginal;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return Padding(
      padding: const EdgeInsets.fromLTRB(6, 0, 6, 10),
      child: ValueListenableBuilder<double>(
        valueListenable: job.progress,
        builder: (context, p, _) => Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Row(children: [
            Expanded(child: Text(context.t('mobile.video.compressing'), style: ts(13, weight: 600, color: t.ink))),
            Text('${(p * 100).round()}%', style: ts(13, color: t.muted)),
          ]),
          const SizedBox(height: 8),
          LinearProgressIndicator(value: p == 0 ? null : p, minHeight: 4, color: t.accent, backgroundColor: t.sunk, borderRadius: BorderRadius.circular(2)),
          const SizedBox(height: 8),
          Wrap(spacing: 8, runSpacing: 8, children: [
            ChipBtn(label: context.t('common.cancel'), onPressed: job.cancel),
            if (canSendOriginal) ChipBtn(label: context.t('mobile.video.sendOriginal'), onPressed: job.sendOriginal),
          ]),
        ]),
      ),
    );
  }
}
