// Attachment views inside bubbles: image grid, video, file card; download / save / share.

import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';
import 'dart:ui' show ImageFilter;

import 'package:flutter/material.dart';
import 'package:url_launcher/url_launcher.dart';

import '../../services/media.dart';
import '../../app/globals.dart';
import '../../core/backend.dart' show CoreError;
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../services/device_class.dart' show coverDecodeWidth;
import '../../services/files.dart';
import '../../services/video_frame.dart';
import '../../state/actions.dart';
import '../../theme/app_theme.dart';
import '../../util/format.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/toast.dart';
import '../../widgets/ui.dart';
import 'lightbox.dart';
import 'request_bar.dart' show downloadChecked;
import 'spoiler.dart';
import 'video_viewer.dart';

void downloadAttachment(Message m, Attachment a) {
  if (a.downloadState == 'downloading') return;
  downloadChecked(m, a, () async {
    try {
      await backend.downloadAttachment(m.id, a.id);
    } catch (e) {
      // Gone from the server (or older than this device): another device of ours may have it.
      if (e is CoreError && (e.code == 'not_found' || e.message.contains('no remote copy'))) {
        _offerBackfill(m, a);
      } else {
        notifyError(e);
      }
    }
  });
}

/// [a] could not be played: says so with [message], and offers the download again when its file
/// is no longer on this device.
void showPlaybackFailure(Message m, Attachment a, String message) {
  final path = a.localPath;
  final gone = path != null && !File(path).existsSync();
  showToast(
    message,
    error: true,
    action: gone ? tr('message.download') : null,
    onAction: gone ? () => downloadAttachment(m, a) : null,
  );
}

/// Asks our other devices for an attachment (crates/chat-core/src/engine/attachment_backfill.rs).
void requestFromDevices(Message m, Attachment a) =>
    unawaited(attempt(() => backend.requestAttachmentFromDevices(m.id, a.id)));

void _offerBackfill(Message m, Attachment a) {
  final ctx = navigatorKey.currentContext;
  if (ctx == null || !ctx.mounted) return;
  unawaited(showConfirm(
    ctx,
    title: ctx.t('message.backfillTitle'),
    body: ctx.t('message.backfillBody'),
    confirmLabel: ctx.t('message.backfillAsk'),
    danger: false,
  ).then((ok) {
    if (ok) requestFromDevices(m, a);
  }));
}

/// An attachment asked of our other devices: waiting for them, or none had it (ask again).
class BackfillNote extends StatelessWidget {
  const BackfillNote({super.key, required this.message, required this.a, required this.metaColor});
  final Message message;
  final Attachment a;
  final Color metaColor;

  @override
  Widget build(BuildContext context) {
    if (a.backfill == null || a.localPath != null) return const SizedBox.shrink();
    final waiting = a.backfill == 'requested';
    return Padding(
      padding: const EdgeInsets.fromLTRB(4, 2, 4, 4),
      child: Row(mainAxisSize: MainAxisSize.min, children: [
        if (waiting) ...[SizedBox.square(dimension: 12, child: CircularProgressIndicator(strokeWidth: 1.5, color: metaColor)), const SizedBox(width: 6)],
        Flexible(child: Text(context.t(waiting ? 'message.backfillRequested' : 'message.backfillUnavailable'), style: ts(12, color: metaColor))),
        if (!waiting)
          TextButton(onPressed: () => requestFromDevices(message, a), child: Text(context.t('message.backfillAsk'), style: ts(12, weight: 600))),
      ]),
    );
  }
}

/// Saves a decrypted attachment where the user chooses.
Future<void> saveAttachment(Message m, Attachment a) async {
  final path = a.localPath;
  if (path == null) {
    downloadAttachment(m, a);
    return;
  }
  if (!await confirmDangerousSave([(a.fileName, a.mime)])) return;
  final ok = await attempt(() => saveFileAs(path, a.fileName, a.mime));
  if (ok == true) notifyOk(tr('message.saved'));
}

/// Files that can run code when opened (programs, scripts, installers, disk images, documents with
/// macros, web pages). The same list as the desktop's (app/src/lib/fileSafety.ts); its tests
/// compare the two.
const _dangerousExtensions = {
  // Windows programs, installers and system files
  'exe', 'com', 'scr', 'pif', 'msi', 'msp', 'mst', 'msix', 'msixbundle', 'appx', 'appxbundle', 'dll', 'sys', 'drv',
  'cpl', 'ocx', 'vxd', 'inf', 'ins', 'isp', 'cab', 'diagcab', 'msc', 'gadget', 'application', 'appref-ms',
  // Windows scripts and shortcuts
  'bat', 'cmd', 'ps1', 'ps1xml', 'ps2', 'psc1', 'psm1', 'psd1', 'psrc', 'vb', 'vbe', 'vbs', 'js', 'jse', 'wsf', 'wsh',
  'wsc', 'sct', 'hta', 'chm', 'lnk', 'url', 'scf', 'reg', 'shb', 'settingcontent-ms', 'mht', 'mhtml', 'xbap', 'nsh',
  'ade', 'adp', 'mde', 'lib', 'library-ms', 'searchconnector-ms', 'rdp',
  // Disk images: what is inside loses the mark of a downloaded file
  'iso', 'img', 'vhd', 'vhdx',
  // Office documents with macros, add-ins, data connections, notebooks with embedded files
  'docm', 'dotm', 'xlsm', 'xltm', 'xlam', 'xlsb', 'pptm', 'potm', 'ppam', 'iqy', 'slk', 'one',
  // Pages that open in the browser and can run scripts
  'html', 'htm', 'xhtml', 'svg',
  // macOS
  'app', 'dmg', 'pkg', 'mpkg', 'command', 'tool', 'workflow', 'terminal', 'scpt', 'applescript', 'osax', 'kext',
  'webloc', 'fileloc', 'inetloc', 'action', 'mobileconfig',
  // Linux and cross-platform
  'sh', 'bash', 'zsh', 'csh', 'ksh', 'run', 'bin', 'elf', 'deb', 'rpm', 'appimage', 'snap', 'flatpakref', 'desktop',
  'jar', 'jnlp', 'py', 'pyw', 'pl', 'rb', 'php',
  // Android
  'apk', 'apks', 'aab', 'xapk',
};

/// Bidi controls can make a name display with another extension than its own.
final _bidiControls = RegExp(r'[\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]');

bool isFileDangerous(String fileName, [String mime = '']) {
  if (mime == 'application/vnd.android.package-archive' || _bidiControls.hasMatch(fileName)) return true;
  // Trailing dots and spaces are ignored by some systems.
  final name = fileName.replaceFirst(RegExp(r'[\s.]+$'), '').toLowerCase();
  final dot = name.lastIndexOf('.');
  return dot >= 0 && _dangerousExtensions.contains(name.substring(dot + 1));
}

/// Asks before a dangerous file leaves the app (open / share); true when it may go on.
Future<bool> confirmDangerousFile(Attachment a) => _confirmDangerous([(a.fileName, a.mime)], tr('mobile.dangerousFileOpen'));

/// The same before received files (name, type) are saved outside the app, asked once for all.
Future<bool> confirmDangerousSave(List<(String, String)> files) => _confirmDangerous(files, tr('message.dangerousConfirm'));

Future<bool> _confirmDangerous(List<(String, String)> files, String confirmLabel) async {
  final names = [for (final (name, mime) in files) if (isFileDangerous(name, mime)) name];
  if (names.isEmpty) return true;
  final ctx = navigatorKey.currentContext;
  if (ctx == null || !ctx.mounted) return false;
  return showConfirm(
    ctx,
    title: tr('mobile.dangerousFileTitle'),
    body: tr('mobile.dangerousFileBody', args: {'name': names.take(3).join(', ') + (names.length > 3 ? ', …' : '')}),
    confirmLabel: confirmLabel,
  );
}

Future<void> shareAttachment(Message m, Attachment a) async {
  final path = a.localPath;
  if (path == null) {
    downloadAttachment(m, a);
    return;
  }
  if (!await confirmDangerousFile(a)) return;
  await attempt(() => shareFile(path, a.fileName, a.mime));
}

/// Opens a downloaded file with the system viewer (desktop), or the share sheet (phones).
Future<void> openAttachment(Message m, Attachment a) async {
  final path = a.localPath;
  if (path == null) {
    downloadAttachment(m, a);
    return;
  }
  if (isMobilePlatform) {
    await shareAttachment(m, a);
  } else {
    if (!await confirmDangerousFile(a)) return;
    // The system viewer needs a real file: a temporary decrypted copy (removed at next start).
    await attempt(() async => launchUrl(Uri.file((await exportMedia(path, a.fileName, inUse: false)).path)));
  }
}

/// Decodes a `data:` URL thumbnail.
Uint8List? thumbBytes(String? dataUrl) {
  if (dataUrl == null) return null;
  final i = dataUrl.indexOf('base64,');
  if (i < 0) return null;
  try {
    return base64Decode(dataUrl.substring(i + 7));
  } catch (_) {
    return null;
  }
}

class DownloadBadge extends StatelessWidget {
  const DownloadBadge({super.key, required this.a, required this.onTap});
  final Attachment a;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    if (a.downloadState == 'downloading') {
      final p = a.progress ?? 0;
      return SizedBox.square(
        dimension: 48,
        child: Stack(alignment: Alignment.center, children: [
          CircularProgressIndicator(value: p > 0 ? p : null, strokeWidth: 3.5, color: Colors.white, backgroundColor: Colors.white24),
          if (p > 0) Text('${(p * 100).round()}%', style: ts(11, color: Colors.white)),
        ]),
      );
    }
    return GestureDetector(
      onTap: onTap,
      child: Container(
        width: 48,
        height: 48,
        decoration: const BoxDecoration(color: Color.fromRGBO(0, 0, 0, .45), shape: BoxShape.circle),
        child: const Center(child: AppIcon('download', size: 22, color: Colors.white)),
      ),
    );
  }
}

Widget _placeholder(BuildContext context, Attachment a) {
  final bytes = thumbBytes(a.thumbnail);
  if (bytes != null) {
    return ImageFiltered(
      imageFilter: ImageFilterBlur.sigma(8),
      child: SafeMemoryImage(bytes, fit: BoxFit.cover, cacheWidth: 400),
    );
  }
  return const ImgPlaceholder();
}

/// Striped placeholder of the design (--img-ph).
class ImgPlaceholder extends StatelessWidget {
  const ImgPlaceholder({super.key, this.label});
  final String? label;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return CustomPaint(
      painter: _StripePainter(t.sunk, t.line),
      child: label == null ? const SizedBox.expand() : Center(child: Text(label!, style: ts(11, color: t.faint, mono: true))),
    );
  }
}

class _StripePainter extends CustomPainter {
  const _StripePainter(this.bg, this.line);
  final Color bg;
  final Color line;

  @override
  void paint(Canvas canvas, Size size) {
    canvas.drawRect(Offset.zero & size, Paint()..color = bg);
    final p = Paint()
      ..color = line
      ..strokeWidth = 1;
    canvas.save();
    canvas.clipRect(Offset.zero & size);
    for (double d = -size.height; d < size.width + size.height; d += 12 * 1.4142) {
      canvas.drawLine(Offset(d, 0), Offset(d + size.height, size.height), p);
    }
    canvas.restore();
  }

  @override
  bool shouldRepaint(_StripePainter old) => old.bg != bg || old.line != line;
}

double? _ratioOf(Attachment a) => a.width != null && a.height != null && a.height! > 0 ? a.width! / a.height! : null;

/// One or more images (up to 4 tiles, "+N" on the last one).
class ImageGrid extends StatelessWidget {
  const ImageGrid({super.key, required this.message, required this.attachments});
  final Message message;
  final List<Attachment> attachments;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final shown = attachments.take(4).toList();
    final extra = attachments.length - shown.length;
    final radius = BorderRadius.circular((t.rBubble - 5).clamp(4, 40));
    final dpr = MediaQuery.devicePixelRatioOf(context);
    // [w] x [h]: the size of the tile.
    Widget tile(int i, Attachment a, double w, double h) {
      if (a.isCovered) return CoveredMedia(message: message, a: a);
      final path = a.localPath;
      final has = path != null && File(path).existsSync();
      return GestureDetector(
        onTap: () => has ? openLightbox(context, message, i) : downloadAttachment(message, a),
        child: Stack(fit: StackFit.expand, children: [
          if (has)
            MediaImage(path, fit: BoxFit.cover, cacheWidth: coverDecodeWidth(normal: 900, width: w, height: h, devicePixelRatio: dpr, ratio: _ratioOf(a)))
          else _placeholder(context, a),
          if (!has)
            Container(
              color: Colors.black12,
              child: Column(mainAxisAlignment: MainAxisAlignment.center, children: [
                DownloadBadge(a: a, onTap: () => downloadAttachment(message, a)),
                if (a.downloadState != 'downloading') ...[
                  const SizedBox(height: 6),
                  Text(formatBytes(a.size, context.lang), style: ts(12, weight: 600, color: Colors.white, shadows: const [Shadow(blurRadius: 4)])),
                ],
              ]),
            ),
          if (extra > 0 && i == shown.length - 1 && has)
            Container(color: Colors.black45, alignment: Alignment.center, child: Text('+$extra', style: ts(24, weight: 700, color: Colors.white))),
        ]),
      );
    }

    if (shown.length == 1) {
      final a = shown.first;
      final ratio = _ratioOf(a)?.clamp(0.6, 1.9) ?? 1.5;
      return ClipRRect(
        borderRadius: radius,
        child: SizedBox(width: 300, child: AspectRatio(aspectRatio: ratio, child: tile(0, a, 300, 300 / ratio))),
      );
    }
    return ClipRRect(
      borderRadius: radius,
      child: SizedBox(
        width: 300,
        child: GridView.count(
          crossAxisCount: 2,
          shrinkWrap: true,
          physics: const NeverScrollableScrollPhysics(),
          mainAxisSpacing: 3,
          crossAxisSpacing: 3,
          padding: EdgeInsets.zero,
          children: [for (var i = 0; i < shown.length; i++) tile(i, shown[i], 148.5, 148.5)],
        ),
      ),
    );
  }
}

/// The still frame of a video ([Attachment.thumbnail]), sharp, or [placeholder] without one. A
/// video that is on this device without a frame has it taken once it is shown.
class VideoStill extends StatefulWidget {
  const VideoStill({super.key, required this.message, required this.a, required this.placeholder});
  final Message message;
  final Attachment a;
  final Widget placeholder;

  @override
  State<VideoStill> createState() => _VideoStillState();
}

class _VideoStillState extends State<VideoStill> {
  // Decoded once: download progress rebuilds the tile many times.
  late Uint8List? _bytes = thumbBytes(widget.a.thumbnail);

  @override
  void initState() {
    super.initState();
    _request();
  }

  @override
  void didUpdateWidget(VideoStill old) {
    super.didUpdateWidget(old);
    if (old.a.thumbnail != widget.a.thumbnail) _bytes = thumbBytes(widget.a.thumbnail);
    if (old.a.id != widget.a.id || old.a.localPath != widget.a.localPath) _request();
  }

  void _request() {
    final id = widget.a.id;
    requestVideoFrame(widget.message, widget.a, wanted: () => mounted && widget.a.id == id && widget.a.thumbnail == null);
  }

  @override
  Widget build(BuildContext context) {
    final bytes = _bytes;
    if (bytes == null) return widget.placeholder;
    return SafeMemoryImage(bytes, fit: BoxFit.cover, placeholder: widget.placeholder);
  }
}

class VideoAttachment extends StatelessWidget {
  const VideoAttachment({super.key, required this.message, required this.a});
  final Message message;
  final Attachment a;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    // The shape of the video only with its frame to show in it.
    final ratio = a.thumbnail != null && (a.width ?? 0) > 0 && (a.height ?? 0) > 0 ? (a.width! / a.height!).clamp(0.6, 1.9) : 16 / 10;
    final has = a.localPath != null;
    return ClipRRect(
      borderRadius: BorderRadius.circular((t.rBubble - 5).clamp(4, 40)),
      child: SizedBox(
        width: 300,
        child: AspectRatio(
          aspectRatio: ratio,
          child: a.isCovered ? CoveredMedia(message: message, a: a) : GestureDetector(
            // Phones play the video in the app; elsewhere the system viewer opens it.
            onTap: () => !has
                ? downloadAttachment(message, a)
                : isMobilePlatform
                    ? openVideoViewer(context, message, a)
                    : openAttachment(message, a),
            child: Stack(fit: StackFit.expand, children: [
              VideoStill(message: message, a: a, placeholder: const ImgPlaceholder()),
              Container(
                color: Colors.black26,
                child: Column(mainAxisAlignment: MainAxisAlignment.center, children: [
                  if (a.downloadState == 'downloading')
                    DownloadBadge(a: a, onTap: () {})
                  else
                    Container(
                      width: 52,
                      height: 52,
                      decoration: const BoxDecoration(color: Color.fromRGBO(0, 0, 0, .45), shape: BoxShape.circle),
                      child: Center(child: AppIcon(has ? 'play' : 'download', size: has ? 28 : 22, color: Colors.white)),
                    ),
                  const SizedBox(height: 6),
                  Text(
                    '${a.durationMs != null ? '${formatDuration(a.durationMs!)} · ' : ''}${formatBytes(a.size, context.lang)}',
                    style: ts(12, weight: 600, color: Colors.white, shadows: const [Shadow(blurRadius: 4)]),
                  ),
                ]),
              ),
            ]),
          ),
        ),
      ),
    );
  }
}

class FileIcon extends StatelessWidget {
  const FileIcon({super.key, required this.name, this.bg});
  final String name;
  final Color? bg;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final ext = extOf(name);
    return Container(
      width: 42,
      height: 48,
      decoration: BoxDecoration(color: bg ?? t.sunk, borderRadius: BorderRadius.circular(9)),
      alignment: Alignment.center,
      child: ext.isEmpty
          ? AppIcon('file', size: 20, color: t.muted)
          : Text(ext.length > 4 ? ext.substring(0, 4).toUpperCase() : ext.toUpperCase(), style: ts(10, weight: 600, mono: true, color: t.ink)),
    );
  }
}

class FileCard extends StatelessWidget {
  const FileCard({super.key, required this.message, required this.a, required this.metaColor, this.iconBg});
  final Message message;
  final Attachment a;
  final Color metaColor;
  final Color? iconBg;

  @override
  Widget build(BuildContext context) {
    final lang = context.lang;
    final ext = extOf(a.fileName).toUpperCase();
    final downloaded = a.localPath != null;
    final progress = a.downloadState == 'downloading' && a.progress != null ? ' · ${(a.progress! * 100).round()}%' : '';
    return GestureDetector(
      onTap: () => downloaded ? openAttachment(message, a) : downloadAttachment(message, a),
      child: Container(
        width: 250,
        padding: const EdgeInsets.symmetric(horizontal: 2, vertical: 4),
        child: Row(children: [
          FileIcon(name: a.fileName, bg: iconBg),
          const SizedBox(width: 12),
          Expanded(
            child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
              Text(a.fileName, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(14.5, weight: 650)),
              Text('${formatBytes(a.size, lang)}${ext.isNotEmpty ? ' · $ext' : ''}$progress', style: ts(12, color: metaColor)),
            ]),
          ),
          const SizedBox(width: 6),
          if (a.downloadState == 'downloading')
            SizedBox.square(dimension: 20, child: CircularProgressIndicator(strokeWidth: 2, color: metaColor))
          else
            IconBtn(
              downloaded ? 'share' : 'download',
              size: 32,
              iconSize: 17,
              round: true,
              color: metaColor,
              tooltip: context.t(downloaded ? 'mobile.share' : 'message.download'),
              onPressed: () => downloaded ? shareAttachment(message, a) : downloadAttachment(message, a),
            ),
        ]),
      ),
    );
  }
}

/// Media erased by the retention period (engine/retention.rs): a neutral placeholder with no
/// download, save or share action. Documents keep their name.
class ExpiredMediaCard extends StatelessWidget {
  const ExpiredMediaCard({super.key, required this.attachments, required this.voice, required this.metaColor});
  final List<Attachment> attachments;
  final bool voice;
  final Color metaColor;

  @override
  Widget build(BuildContext context) {
    final names = attachments.map((a) => a.fileName).where((n) => n.isNotEmpty).join(', ');
    return Container(
      width: 250,
      padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 6),
      child: Row(children: [
        AppIcon(voice ? 'micoff' : 'image', size: 22, color: metaColor),
        const SizedBox(width: 12),
        Expanded(
          child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
            Text(context.t(voice ? 'retention.voiceExpired' : 'retention.mediaExpired'),
                style: ts(14, color: metaColor, fontStyle: FontStyle.italic)),
            if (names.isNotEmpty) Text(names, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(12, color: metaColor)),
          ]),
        ),
      ]),
    );
  }
}

/// Blur filter helper.
abstract final class ImageFilterBlur {
  static ImageFilter sigma(double s) => ImageFilter.blur(sigmaX: s, sigmaY: s);
}
