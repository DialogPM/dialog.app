// A link as a QR code, with its actions: the sheet behind "Show QR code" (group invite links,
// call and conference links) and the body reused by "Invite friends".

import 'dart:async';
import 'dart:ui' as ui;

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:qr_flutter/qr_flutter.dart';

import '../l10n/i18n.dart';
import '../services/files.dart';
import '../state/actions.dart';
import '../theme/app_theme.dart';
import 'dialogs.dart';
import 'qr.dart';
import 'ui.dart';

/// The QR code of [data] as a PNG of [side] pixels, on white with the quiet margin scanners need.
Future<Uint8List> qrPng(String data, {int side = 1024}) async {
  const ink = Color(0xFF0F2A22);
  final painter = QrPainter(
    data: data,
    version: QrVersions.auto,
    errorCorrectionLevel: QrErrorCorrectLevel.M,
    gapless: true,
    eyeStyle: const QrEyeStyle(eyeShape: QrEyeShape.square, color: ink),
    dataModuleStyle: const QrDataModuleStyle(dataModuleShape: QrDataModuleShape.square, color: ink),
  );
  final recorder = ui.PictureRecorder();
  final canvas = Canvas(recorder);
  final size = side.toDouble(), margin = size * .09;
  canvas.drawRect(Rect.fromLTWH(0, 0, size, size), Paint()..color = Colors.white);
  canvas.translate(margin, margin);
  painter.paint(canvas, Size.square(size - 2 * margin));
  final picture = recorder.endRecording();
  final image = await picture.toImage(side, side);
  try {
    return (await image.toByteData(format: ui.ImageByteFormat.png))!.buffer.asUint8List();
  } finally {
    image.dispose();
    picture.dispose();
  }
}

/// QR code, the link itself, and copy / share / save image / share image.
class LinkQrBody extends StatelessWidget {
  const LinkQrBody({super.key, required this.link, required this.fileName, this.shareAs, this.subject});
  final String link;

  /// Name of the saved picture, without its extension.
  final String fileName;

  /// The text the share sheet gets (default: the link alone).
  final String? shareAs;
  final String? subject;

  Future<void> _save() async {
    final ok = await attempt(() async => saveBytesAs(await qrPng(link), '$fileName.png', 'image/png'));
    if (ok == true) notifyOk(tr('qr.saved'));
  }

  Future<void> _shareImage() => attempt(() async => shareBytes(await qrPng(link), '$fileName.png', 'image/png'));

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Center(child: QrCodeView(data: link, size: 200)),
      const SizedBox(height: 14),
      SelectableText(link, key: const ValueKey('qr-link'), textAlign: TextAlign.center, style: ts(13, color: t.accentText, mono: true)),
      const SizedBox(height: 14),
      Btn(
        label: context.t('mobile.share'),
        icon: 'share',
        height: 46,
        onPressed: () => unawaited(attempt(() => shareText(shareAs ?? link, subject: subject))),
      ),
      const SizedBox(height: 12),
      Wrap(alignment: WrapAlignment.center, spacing: 8, runSpacing: 8, children: [
        ChipBtn(
          label: context.t('qr.copyLink'),
          icon: 'copy',
          onPressed: () async {
            await Clipboard.setData(ClipboardData(text: link));
            notifyOk(tr('qr.linkCopied'));
          },
        ),
        ChipBtn(label: context.t('mobile.qrSave'), icon: 'download', onPressed: () => unawaited(_save())),
        ChipBtn(label: context.t('mobile.qrShare'), icon: 'image', onPressed: () => unawaited(_shareImage())),
      ]),
    ]);
  }
}

/// "Show QR code" of a link; [title] is what it leads to (the group, the call).
Future<void> showLinkQr(BuildContext context, {required String title, required String link}) => showAppDialog<void>(
      context,
      title: title,
      builder: (_) => LinkQrBody(link: link, fileName: 'qr', shareAs: '$title\n$link', subject: title),
    );
