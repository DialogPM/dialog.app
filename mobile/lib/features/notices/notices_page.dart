// Notices from the operator of the server the account is on (state/notices.dart): newest first,
// read as soon as the page opens, deleted one by one (swipe or the menu). They are signed by the
// operator and checked by the core, and they are not chat messages: there is nobody to reply
// to, so the page has no composer and says so at the top. The text is plain: shown exactly as
// written with its line breaks, never through the message rich-text parser (no markdown), so a
// notice cannot dress itself up. Web addresses in it can be tapped, but only as their own literal
// text (util/format.dart linkify): a notice cannot hide where a link leads. It may carry one
// video, which is downloaded only when the user presses play.

import 'dart:async';

import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:url_launcher/url_launcher.dart';

import '../../app/globals.dart';
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../services/files.dart' show shareFile;
import '../../services/media.dart' show exportMedia;
import '../../services/network_type.dart';
import '../../services/notifications.dart';
import '../../state/actions.dart' show attempt, notifyError, notifyOk;
import '../../state/notices.dart';
import '../../theme/app_theme.dart';
import '../../util/format.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/ui.dart';
import '../conversation/message_bubble.dart' show openTextLink;
import '../conversation/video_viewer.dart';

class NoticesPage extends StatefulWidget {
  const NoticesPage({super.key});

  @override
  State<NoticesPage> createState() => _NoticesPageState();
}

class _NoticesPageState extends State<NoticesPage> {
  /// Notices that were unread when the page opened: they keep a "new" mark while it is open,
  /// although they are marked read right away.
  late final Set<int> _fresh = {for (final n in noticesState.value.notices) if (!n.read) n.id};

  @override
  void initState() {
    super.initState();
    noticesPageOpen = true;
    unawaited(Notifications.instance.cancelNotices());
    unawaited(_refresh());
  }

  Future<void> _refresh() async {
    await loadNotices();
    if (!mounted) return;
    setState(() => _fresh.addAll([for (final n in noticesState.value.notices) if (!n.read) n.id]));
    await markNoticesRead();
  }

  @override
  void dispose() {
    noticesPageOpen = false;
    super.dispose();
  }

  Future<void> _delete(Notice n) async {
    try {
      await deleteNotice(n.id);
      notifyOk(tr('mobile.notices.deleted'));
    } catch (e) {
      notifyError(e);
    }
  }

  void _menu(Notice n) => showActionSheet(context, title: n.title.isEmpty ? null : n.title, actions: [
        SheetAction(label: context.t('mobile.notices.delete'), icon: 'trash', danger: true, onTap: () => unawaited(_delete(n))),
      ]);

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return PaneScaffold(
      header: PaneHeader(title: context.t('mobile.notices.title')),
      body: ValueListenableBuilder<NoticesState>(
        valueListenable: noticesState,
        builder: (context, s, _) => ListView(padding: const EdgeInsets.only(top: 14, bottom: 20), children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 0, 16, 14),
            child: NoticeBox(icon: 'server', text: context.t('mobile.notices.header', args: {'server': noticeServerName()})),
          ),
          if (s.notices.isEmpty)
            Padding(
              padding: const EdgeInsets.fromLTRB(28, 36, 28, 24),
              child: Column(children: [
                AppIcon('bell', size: 30, color: t.faint),
                const SizedBox(height: 12),
                Text(context.t('mobile.notices.empty'), textAlign: TextAlign.center, style: ts(14, color: t.muted, height: 1.45)),
              ]),
            ),
          for (final n in s.notices)
            Dismissible(
              key: ValueKey('notice-${n.id}'),
              direction: DismissDirection.endToStart,
              background: Container(
                alignment: AlignmentDirectional.centerEnd,
                padding: const EdgeInsetsDirectional.only(end: 28),
                color: t.danger,
                child: AppIcon('trash', size: 20, color: t.onAccent, semanticLabel: context.t('mobile.notices.delete')),
              ),
              onDismissed: (_) => unawaited(_delete(n)),
              child: _NoticeCard(notice: n, fresh: _fresh.contains(n.id), onMenu: () => _menu(n)),
            ),
        ]),
      ),
    );
  }
}

class _NoticeCard extends StatelessWidget {
  const _NoticeCard({required this.notice, required this.fresh, required this.onMenu});

  final Notice notice;
  final bool fresh;
  final VoidCallback onMenu;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final n = notice;
    return Sect(
      padding: const EdgeInsetsDirectional.fromSTEB(16, 12, 6, 14),
      child: InkWell(
        onLongPress: onMenu,
        child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
          Expanded(
            child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
              Row(children: [
                if (fresh) ...[
                  Container(
                    width: 8,
                    height: 8,
                    decoration: BoxDecoration(color: t.accent, shape: BoxShape.circle),
                  ),
                  const SizedBox(width: 7),
                ],
                Expanded(
                  child: Text(formatDateTime(n.createdAt, context.lang), style: ts(12, weight: 600, color: fresh ? t.accentText : t.faint)),
                ),
              ]),
              if (n.title.isNotEmpty) ...[
                const SizedBox(height: 4),
                Text(n.title, style: ts(15.5, weight: 700, color: t.ink, height: 1.3)),
              ],
              if (n.body.isNotEmpty) ...[
                const SizedBox(height: 6),
                _NoticeText(n.body),
              ],
              if (n.media != null) ...[
                const SizedBox(height: 10),
                _NoticeVideo(notice: n, media: n.media!),
              ],
            ]),
          ),
          IconBtn('more', size: 36, iconSize: 18, color: t.muted, tooltip: context.t('common.more'), onPressed: onMenu),
        ]),
      ),
    );
  }
}

/// The body: plain text on purpose (see the top of this file), with its web addresses tappable.
class _NoticeText extends StatefulWidget {
  const _NoticeText(this.text);
  final String text;

  @override
  State<_NoticeText> createState() => _NoticeTextState();
}

class _NoticeTextState extends State<_NoticeText> {
  late List<(TextPart, TapGestureRecognizer?)> _parts = _split();

  List<(TextPart, TapGestureRecognizer?)> _split() => [
        for (final p in linkify(widget.text)) (p, p.href == null ? null : (TapGestureRecognizer()..onTap = () => openTextLink(context, p.href!))),
      ];

  void _release() {
    for (final (_, r) in _parts) {
      r?.dispose();
    }
  }

  @override
  void didUpdateWidget(_NoticeText old) {
    super.didUpdateWidget(old);
    if (old.text == widget.text) return;
    _release();
    _parts = _split();
  }

  @override
  void dispose() {
    _release();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final style = ts(14, color: t.ink, height: 1.5);
    if (_parts.every((p) => p.$2 == null)) return SelectableText(widget.text, style: style);
    return SelectableText.rich(
      TextSpan(children: [
        for (final (p, tap) in _parts)
          TextSpan(
            text: p.text,
            recognizer: tap,
            style: tap == null ? null : TextStyle(color: t.accentText, decoration: TextDecoration.underline, decorationColor: t.accentText),
          ),
      ]),
      style: style,
    );
  }
}

/// Above this size the user is asked first when the phone is on mobile data.
const _askAboveBytes = 20 * 1024 * 1024;

class _NoticeVideo extends StatelessWidget {
  const _NoticeVideo({required this.notice, required this.media});
  final Notice notice;
  final NoticeMedia media;

  Future<void> _play(BuildContext context) async {
    var path = media.localPath;
    if (path == null) {
      if (media.size > _askAboveBytes && await NetworkType.isCellular()) {
        if (!context.mounted) return;
        final ok = await showConfirm(
          context,
          title: context.t('notices.playVideo'),
          body: context.t('notices.mobileData', args: {'size': formatBytes(media.size, context.lang)}),
          confirmLabel: context.t('message.download'),
          danger: false,
        );
        if (!ok) return;
      }
      path = await downloadNoticeVideo(notice);
    }
    if (path == null || !context.mounted) return;
    final file = path;
    final name = 'video-${notice.id}.mp4';
    if (isMobilePlatform) {
      openVideoFile(
        context,
        path: file,
        fileName: name,
        title: noticeServerName(),
        at: notice.createdAt,
        onShare: () => unawaited(attempt(() => shareFile(file, name, media.mime))),
      );
    } else {
      // The system viewer needs a real file: a temporary decrypted copy (removed at next start).
      await attempt(() async => launchUrl(Uri.file((await exportMedia(file, name, inUse: false)).path)));
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final size = formatBytes(media.size, context.lang);
    return ValueListenableBuilder<Map<int, double?>>(
      valueListenable: noticeDownloads,
      builder: (context, downloads, _) {
        final part = downloads[notice.id];
        final failed = part == null && downloads.containsKey(notice.id);
        void play() => unawaited(_play(context));
        return Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
          Semantics(
            button: true,
            label: '${context.t('notices.playVideo')}, $size',
            excludeSemantics: true,
            onTap: part == null ? play : null,
            child: GestureDetector(
              key: ValueKey('notice-video-${notice.id}'),
              onTap: part == null ? play : null,
              child: ClipRRect(
                borderRadius: BorderRadius.circular(12),
                child: AspectRatio(
                  aspectRatio: 16 / 9,
                  child: Container(
                    color: const Color(0xFF15181D),
                    child: Column(mainAxisAlignment: MainAxisAlignment.center, children: [
                      if (part != null)
                        SizedBox.square(
                          dimension: 52,
                          child: Stack(alignment: Alignment.center, children: [
                            CircularProgressIndicator(value: part > 0 ? part : null, strokeWidth: 3.5, color: Colors.white, backgroundColor: Colors.white24),
                            if (part > 0) Text('${(part * 100).floor()}%', style: ts(11, color: Colors.white)),
                          ]),
                        )
                      else
                        const AppIcon('play', size: 40, color: Colors.white),
                      const SizedBox(height: 8),
                      Text(
                        part != null
                            ? '${formatBytes((media.size * part).round(), context.lang)} / $size'
                            : context.t('notices.video', args: {'size': size}),
                        style: ts(12.5, weight: 600, color: Colors.white),
                      ),
                    ]),
                  ),
                ),
              ),
            ),
          ),
          if (failed) ...[
            const SizedBox(height: 6),
            Wrap(crossAxisAlignment: WrapCrossAlignment.center, spacing: 10, children: [
              Text(context.t('notices.videoFailed'), style: ts(13, color: t.danger)),
              TextButton(onPressed: play, child: Text(context.t('message.retry'), style: ts(13, weight: 600, color: t.accentText))),
            ]),
          ],
        ]);
      },
    );
  }
}
