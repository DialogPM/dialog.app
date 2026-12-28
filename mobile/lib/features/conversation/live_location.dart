// Live locations (crates/chat-core/src/engine/live_location.rs): starting one, the banners
// while ours run (in the chat and across the app), and their state in the message.
// The positions themselves are sent by state/live_location.dart, in the foreground only.

import 'dart:async';

import 'package:flutter/material.dart';

import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../state/live_location.dart';
import '../../theme/app_theme.dart';
import '../../util/format.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/toast.dart';
import '../../widgets/ui.dart';

/// "just now", "5 min ago", "2 h ago".
String liveAgo(BuildContext context, int at) {
  final mins = ((DateTime.now().millisecondsSinceEpoch - at) / 60000).floor();
  if (mins < 1) return context.t('mobile.liveAgoNow');
  if (mins < 60) return context.t('mobile.liveAgoMin', args: {'count': mins});
  return context.t('mobile.liveAgoHour', args: {'count': mins ~/ 60});
}

/// Asks how long, then starts sharing this phone's position live with the chat. Returns
/// whether it started.
Future<bool> showLiveLocationSheet(BuildContext context, String conversationId) async {
  final t = context.tk;
  final labels = {15 * 60: 'mobile.liveFor15m', 3600: 'mobile.liveFor1h', 8 * 3600: 'mobile.liveFor8h'};
  var chosen = 0;
  var silent = false;
  await showActionSheet(
    context,
    title: context.t('mobile.liveShare'),
    header: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
      Text(context.t('mobile.liveShareHint'), style: ts(13, color: t.muted, height: 1.45)),
      const SizedBox(height: 8),
      Text(context.t('mobile.liveForegroundOnly'), style: ts(13, color: t.muted, height: 1.45)),
      const SizedBox(height: 6),
      StatefulBuilder(
        builder: (ctx, set) => ToggleRow(
          label: ctx.t('mobile.silent.send'),
          on: silent,
          onToggle: () => set(() => silent = !silent),
          padding: const EdgeInsets.symmetric(vertical: 10),
        ),
      ),
    ]),
    actions: [
      for (final d in liveDurations) SheetAction(label: context.t(labels[d]!), icon: 'clock', onTap: () => chosen = d),
    ],
  );
  if (chosen == 0 || !context.mounted) return false;
  final denied = context.t('mobile.liveDenied');
  final ok = await startLiveLocation(conversationId, chosen, silent: silent);
  if (!ok) showToast(denied, error: true);
  return ok;
}

class _StopRow extends StatelessWidget {
  const _StopRow({required this.messageId, required this.color});
  final String messageId;
  final Color color;

  @override
  Widget build(BuildContext context) => Wrap(spacing: 16, runSpacing: 6, children: [
        Tap(
          onTap: () => unawaited(stopLiveLocation(messageId)),
          child: Text(context.t('location.liveStop'), style: ts(13.5, weight: 700, color: color)),
        ),
        Tap(
          onTap: () => unawaited(stopLiveLocation(messageId, keepLast: true)),
          child: Text(context.t('location.liveStopKeep'), style: ts(13.5, weight: 700, color: color)),
        ),
      ]);
}

class _LiveDot extends StatelessWidget {
  const _LiveDot();

  @override
  Widget build(BuildContext context) => Container(
        width: 8,
        height: 8,
        margin: const EdgeInsetsDirectional.only(end: 8),
        decoration: const BoxDecoration(color: Color(0xFFE24B3B), shape: BoxShape.circle),
      );
}

/// The banners of our live locations: all of them ([conversationId] null, across the app) or
/// those of one chat.
class LiveLocationBanner extends StatelessWidget {
  const LiveLocationBanner({super.key, this.conversationId});
  final String? conversationId;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return ValueListenableBuilder<List<ActiveLiveLocation>>(
      valueListenable: liveLocations,
      builder: (context, list, _) {
        final shown = list.where((a) => conversationId == null || a.conversationId == conversationId).toList();
        if (shown.isEmpty) return const SizedBox.shrink();
        final top = conversationId == null ? MediaQuery.of(context).padding.top : 0.0;
        return Container(
          color: t.accent.withValues(alpha: 0.12),
          padding: EdgeInsets.fromLTRB(16, 9 + top, 16, 9),
          child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
            for (final a in shown) ...[
              Row(children: [
                const _LiveDot(),
                Expanded(
                  child: Text(
                    '${conversationId == null ? context.t('location.liveBanner', args: {'name': a.conversationName}) : context.t('location.liveBannerChat')}'
                    ' · ${context.t('location.liveUntil', args: {'time': formatTime(a.until, context.lang)})}',
                    style: ts(13.5, weight: 600, color: t.ink),
                  ),
                ),
              ]),
              Padding(
                padding: const EdgeInsetsDirectional.only(start: 16, top: 3),
                child: Text(
                  a.thisDevice ? context.t('mobile.liveKeepOpen') : context.t('location.liveOtherDevice'),
                  style: ts(12.5, color: t.muted),
                ),
              ),
              Padding(padding: const EdgeInsetsDirectional.only(start: 16, top: 6, bottom: 4), child: _StopRow(messageId: a.messageId, color: t.accentText)),
            ],
          ]),
        );
      },
    );
  }
}

/// The state of a live location in its message (and the stop for ours).
class LiveLocationStatus extends StatefulWidget {
  const LiveLocationStatus({super.key, required this.m, required this.fg, required this.meta, required this.link});
  final Message m;
  final Color fg;
  final Color meta;
  final Color link;

  @override
  State<LiveLocationStatus> createState() => _LiveLocationStatusState();
}

class _LiveLocationStatusState extends State<LiveLocationStatus> {
  Timer? _tick;

  @override
  void initState() {
    super.initState();
    // "updated N min ago" and the end move on by themselves.
    _tick = Timer.periodic(const Duration(seconds: 20), (_) {
      if (mounted) setState(() {});
    });
  }

  @override
  void dispose() {
    _tick?.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final m = widget.m;
    final live = m.liveLocation!;
    final running = live.running;
    final sub = ts(12.5, color: widget.meta);
    return Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
      Row(children: [
        if (running) const _LiveDot(),
        Flexible(child: Text(context.t('location.live'), style: ts(14.5, weight: 700, color: widget.fg))),
      ]),
      const SizedBox(height: 2),
      if (running)
        Text(
          [
            m.location != null ? context.t('location.liveUpdated', args: {'ago': liveAgo(context, live.updatedAt)}) : context.t('location.liveWaiting'),
            context.t('location.liveUntil', args: {'time': formatTime(live.until, context.lang)}),
            if (live.accuracy != null && live.accuracy! > 0) '±${live.accuracy!.round()} m',
          ].join(' · '),
          style: sub,
        )
      else
        Text(context.t(live.kept ? 'location.liveEndedKept' : 'location.liveEnded'), style: sub),
      if (running && m.outgoing && !live.thisDevice) Text(context.t('location.liveOtherDevice'), style: sub),
      if (running && m.outgoing) ...[
        const SizedBox(height: 8),
        _StopRow(messageId: m.id, color: widget.link),
      ],
    ]);
  }
}

/// A small note in place of the map.
class LiveLocationMapNote extends StatelessWidget {
  const LiveLocationMapNote(this.text, {super.key});
  final String text;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return Container(
      color: t.mapBg,
      alignment: Alignment.center,
      padding: const EdgeInsets.all(12),
      child: Row(mainAxisAlignment: MainAxisAlignment.center, children: [
        AppIcon('mappin', size: 18, color: t.muted),
        const SizedBox(width: 8),
        Flexible(child: Text(text, textAlign: TextAlign.center, style: ts(13, color: t.muted))),
      ]),
    );
  }
}
