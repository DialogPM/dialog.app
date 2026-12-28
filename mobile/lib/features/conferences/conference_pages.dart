// Scheduled conferences: the list, creating one, its link, and the banner at the top of a
// conference's conversation. A conference is an ordinary group made for it; people join with
// the group's invite link and its call is the group call (mesh, at most 8 people).
//
// Phones do not record in this version: the recording rule is chosen and shown here, recording
// itself needs the computer app.

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:share_plus/share_plus.dart';

import '../../app/globals.dart';
import '../../app/nav.dart';
import '../../core/backend.dart' show GroupCallInfo;
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../state/actions.dart';
import '../../state/group_calls.dart';
import '../../state/store.dart';
import '../../theme/app_theme.dart';
import '../../util/conference.dart';
import '../../util/format.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/link_qr.dart';
import '../../widgets/ui.dart';
import '../calls/pre_join.dart' show openPreJoin;

int _now() => DateTime.now().millisecondsSinceEpoch;

Future<void> _copyLink(String link) async {
  await Clipboard.setData(ClipboardData(text: link));
  notifyOk(tr('common.copied'));
}

void _shareLink(String link, String title) => unawaited(SharePlus.instance.share(ShareParams(text: link, subject: title)));

/// Tone of the state badge.
String _stateTone(String state) => switch (state) {
      'open' => 'accent',
      'cancelled' => 'danger',
      _ => 'muted',
    };

// ---------------------------------------------------------------------------
// the list
// ---------------------------------------------------------------------------

class ConferencesPage extends ConsumerStatefulWidget {
  const ConferencesPage({super.key});

  @override
  ConsumerState<ConferencesPage> createState() => _ConferencesPageState();
}

class _ConferencesPageState extends ConsumerState<ConferencesPage> {
  List<Conference>? _list;
  Timer? _ticker;
  bool _loading = false;
  bool _again = false;

  @override
  void initState() {
    super.initState();
    unawaited(_load());
    // The countdowns and states move on while the page stays open.
    _ticker = Timer.periodic(const Duration(seconds: 20), (_) {
      if (mounted) setState(() {});
    });
  }

  @override
  void dispose() {
    _ticker?.cancel();
    super.dispose();
  }

  Future<void> _load() async {
    if (_loading) {
      _again = true;
      return;
    }
    _loading = true;
    try {
      final l = await backend.listConferences();
      if (mounted) setState(() => _list = l);
    } catch (e) {
      if (_list == null) notifyError(e);
      if (mounted) setState(() => _list ??= const []);
    }
    _loading = false;
    if (_again && mounted) {
      _again = false;
      unawaited(_load());
    }
  }

  Future<void> _open(Conference c) async {
    if (!appData.conversations.containsKey(c.conversationId)) await reloadConversations();
    if (appData.conversations.containsKey(c.conversationId)) openChat(c.conversationId);
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    // A group changed (cancelled, someone joined, a conference created on another device).
    ref.listen(storeProvider.select((s) => s.groups), (_, _) => unawaited(_load()));
    final now = _now();
    final list = _list == null ? null : sortConferences(_list!, now);
    return PaneScaffold(
      header: PaneHeader(
        title: context.t('mobile.conf.listTitle'),
        actions: [IconBtn('plus', color: t.muted, tooltip: context.t('mobile.conf.newTitle'), onPressed: openNewConference)],
      ),
      body: list == null
          ? const Center(child: Spinner())
          : ListView(padding: const EdgeInsets.only(bottom: 16), children: [
              if (list.isEmpty)
                Padding(
                  padding: const EdgeInsets.fromLTRB(32, 40, 32, 20),
                  child: Text(context.t('mobile.conf.empty'), textAlign: TextAlign.center, style: ts(14, color: t.muted, height: 1.45)),
                ),
              for (final c in list) _ConferenceRow(conference: c, now: now, onTap: () => unawaited(_open(c))),
              Padding(
                padding: const EdgeInsets.fromLTRB(16, 16, 16, 0),
                child: Btn(
                  key: const ValueKey('conference-new'),
                  label: context.t('mobile.conf.newTitle'),
                  icon: 'plus',
                  kind: list.isEmpty ? BtnKind.primary : BtnKind.secondary,
                  onPressed: openNewConference,
                ),
              ),
            ]),
    );
  }
}

class _ConferenceRow extends StatelessWidget {
  const _ConferenceRow({required this.conference, required this.now, required this.onTap});

  final Conference conference;
  final int now;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final c = conference;
    final state = conferenceStateAt(c, now);
    final over = state == 'ended' || state == 'cancelled';
    return Opacity(
      opacity: over ? 0.55 : 1,
      child: Tap(
        onTap: onTap,
        padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 12),
        child: Row(children: [
          Avatar(name: c.title, seed: c.groupId.isEmpty ? c.conversationId : c.groupId, size: 44, group: true),
          const SizedBox(width: 12),
          Expanded(
            child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
              Text(c.title, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(15, weight: 650, color: t.ink)),
              const SizedBox(height: 2),
              Text(
                '${conferenceWhen(c.startsAt, context.lang)} · ${conferenceDurationLabel(c.durationMin, context.lang)}',
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: ts(13, color: t.muted),
              ),
              const SizedBox(height: 5),
              Row(children: [
                SoftBadge(conferenceStateLabel(c, now, context.lang), tone: _stateTone(state)),
                const SizedBox(width: 10),
                AppIcon('users', size: 14, color: t.muted),
                const SizedBox(width: 4),
                Text('${c.memberCount}/${c.maxPeople}', style: ts(12.5, weight: 600, color: t.muted)),
              ]),
            ]),
          ),
          AppIcon('chevron', size: 17, color: t.faint),
        ]),
      ),
    );
  }
}

// ---------------------------------------------------------------------------
// creating one
// ---------------------------------------------------------------------------

class NewConferencePage extends StatefulWidget {
  const NewConferencePage({super.key});

  @override
  State<NewConferencePage> createState() => _NewConferencePageState();
}

class _NewConferencePageState extends State<NewConferencePage> {
  final _title = TextEditingController();
  late DateTime _start = defaultConferenceStart(DateTime.now());
  int _duration = 60;
  String _recording = 'none';
  bool _busy = false;

  @override
  void dispose() {
    _title.dispose();
    super.dispose();
  }

  Future<void> _pickDate() async {
    final now = DateTime.now();
    final today = DateTime(now.year, now.month, now.day);
    final d = await showDatePicker(
      context: context,
      initialDate: _start.isBefore(today) ? today : _start,
      firstDate: today,
      lastDate: today.add(const Duration(days: 366)),
    );
    if (d != null && mounted) setState(() => _start = DateTime(d.year, d.month, d.day, _start.hour, _start.minute));
  }

  Future<void> _pickTime() async {
    final tm = await showTimePicker(context: context, initialTime: TimeOfDay(hour: _start.hour, minute: _start.minute));
    if (tm != null && mounted) setState(() => _start = DateTime(_start.year, _start.month, _start.day, tm.hour, tm.minute));
  }

  Future<void> _create() async {
    setState(() => _busy = true);
    final c = await attempt(() => backend.createConference(
          title: _title.text.trim(),
          // The pickers work in the device's time zone; the core takes UTC milliseconds.
          startsAt: localToUtcMs(_start.year, _start.month, _start.day, _start.hour, _start.minute),
          durationMin: _duration,
          recording: _recording,
        ));
    if (!mounted) return;
    setState(() => _busy = false);
    if (c == null) return;
    await reloadConversations();
    store.set((d) => d.copyWith(chatFilter: 'all'));
    final nav = navigatorKey.currentState;
    // The conversation underneath, the link on top: closing the link lands in the conference.
    if (appData.conversations.containsKey(c.conversationId)) {
      openChat(c.conversationId);
      nav?.push(pageRoute<void>(ConferenceCreatedPage(conference: c), name: 'conference_created'));
    } else {
      nav?.pushReplacement(pageRoute<void>(ConferenceCreatedPage(conference: c), name: 'conference_created'));
    }
  }

  Widget _pickRow(BuildContext context, {required String icon, required String label, required String value, required VoidCallback onTap, Key? key}) {
    final t = context.tk;
    return Tap(
      key: key,
      onTap: onTap,
      padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 14),
      child: Row(children: [
        AppIcon(icon, size: 19, color: t.muted),
        const SizedBox(width: 14),
        Text(label, style: ts(14.5, weight: 600, color: t.ink)),
        const SizedBox(width: 12),
        Expanded(child: Text(value, textAlign: TextAlign.end, style: ts(14.5, weight: 600, color: t.accentText))),
      ]),
    );
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final startMs = _start.millisecondsSinceEpoch;
    final inPast = startMs <= _now();
    final valid = _title.text.trim().isNotEmpty && !inPast;
    return PaneScaffold(
      header: PaneHeader(title: context.t('mobile.conf.newTitle')),
      body: ListView(padding: const EdgeInsets.fromLTRB(16, 20, 16, 24), children: [
        AppField(
          key: const ValueKey('conference-title'),
          controller: _title,
          label: context.t('mobile.conf.titleLabel'),
          maxLength: 80,
          autofocus: true,
          onChanged: (_) => setState(() {}),
        ),
        const SizedBox(height: 16),
        ListCard(children: [
          _pickRow(context,
              key: const ValueKey('conference-date'),
              icon: 'clock',
              label: context.t('mobile.conf.date'),
              value: formatDate(startMs, context.lang),
              onTap: () => unawaited(_pickDate())),
          _pickRow(context,
              key: const ValueKey('conference-time'),
              icon: 'timer',
              label: context.t('mobile.conf.time'),
              value: formatTime(startMs, context.lang),
              onTap: () => unawaited(_pickTime())),
        ]),
        const SizedBox(height: 8),
        // The time is the phone's own; people elsewhere see it in theirs.
        Text(
          context.t('mobile.conf.timeZone', args: {'zone': timeZoneLabel(_start)}),
          key: const ValueKey('conference-zone'),
          style: ts(12.5, color: t.muted, height: 1.4),
        ),
        if (inPast) ...[
          const SizedBox(height: 6),
          Text(context.t('mobile.conf.inPast'), style: ts(13, weight: 600, color: t.danger)),
        ],
        const SizedBox(height: 18),
        Text(context.t('mobile.conf.duration'), style: ts(12.5, weight: 600, color: t.muted)),
        const SizedBox(height: 8),
        Wrap(spacing: 8, runSpacing: 8, children: [
          for (final m in kConferenceDurations)
            ChoiceChip(
              label: Text(conferenceDurationLabel(m, context.lang)),
              selected: _duration == m,
              onSelected: (_) => setState(() => _duration = m),
            ),
        ]),
        const SizedBox(height: 18),
        Text(context.t('mobile.conf.recording'), style: ts(12.5, weight: 600, color: t.muted)),
        const SizedBox(height: 8),
        Wrap(spacing: 8, runSpacing: 8, children: [
          for (final r in kRecordingRules)
            ChoiceChip(
              label: Text(context.t(switch (r) {
                'creator' => 'mobile.conf.recMe',
                'all' => 'mobile.conf.recAll',
                _ => 'mobile.conf.recNobody',
              })),
              selected: _recording == r,
              onSelected: (_) => setState(() => _recording = r),
            ),
        ]),
        const SizedBox(height: 8),
        Text(context.t('mobile.conf.recHint'), style: ts(12.5, color: t.muted, height: 1.4)),
        const SizedBox(height: 22),
        Btn(
          key: const ValueKey('conference-create'),
          label: context.t('mobile.conf.create'),
          icon: 'check',
          busy: _busy,
          onPressed: valid ? () => unawaited(_create()) : null,
        ),
        const SizedBox(height: 10),
        Text(context.t('mobile.conf.createHint', args: {'max': 8}), textAlign: TextAlign.center, style: ts(12.5, color: t.muted, height: 1.4)),
      ]),
    );
  }
}

/// After creating: the link, to copy or share.
class ConferenceCreatedPage extends StatelessWidget {
  const ConferenceCreatedPage({super.key, required this.conference});

  final Conference conference;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final c = conference;
    final link = c.link;
    return PaneScaffold(
      header: PaneHeader(title: context.t('mobile.conf.createdTitle')),
      body: ListView(padding: const EdgeInsets.all(16), children: [
        Text(c.title, style: ts(19, weight: 700, color: t.ink)),
        const SizedBox(height: 4),
        Text(
          '${conferenceWhen(c.startsAt, context.lang)} · ${conferenceDurationLabel(c.durationMin, context.lang)}',
          style: ts(14, color: t.muted),
        ),
        Text(context.t('mobile.conf.timeZone', args: {'zone': timeZoneLabel(DateTime.fromMillisecondsSinceEpoch(c.startsAt))}),
            style: ts(12.5, color: t.muted)),
        const SizedBox(height: 4),
        Text(recordingRuleLabel(c.recording, context.lang), style: ts(13, color: t.muted)),
        const SizedBox(height: 16),
        if (link != null) ...[
          Container(
            padding: const EdgeInsets.all(14),
            decoration: BoxDecoration(color: t.sunk, borderRadius: BorderRadius.circular(12)),
            child: SelectableText(link, key: const ValueKey('conference-link'), style: ts(13, color: t.ink, mono: true)),
          ),
          const SizedBox(height: 10),
          Row(children: [
            Expanded(
              child: Btn(label: context.t('common.copy'), icon: 'copy', kind: BtnKind.secondary, onPressed: () => unawaited(_copyLink(link))),
            ),
            const SizedBox(width: 10),
            Expanded(
              child: Btn(label: context.t('mobile.share'), icon: 'share', kind: BtnKind.secondary, onPressed: () => _shareLink(link, c.title)),
            ),
          ]),
          const SizedBox(height: 10),
          Btn(label: context.t('mobile.qrShow'), icon: 'qr', kind: BtnKind.secondary, onPressed: () => unawaited(showLinkQr(context, title: c.title, link: link))),
          const SizedBox(height: 10),
          Text(context.t('mobile.conf.linkHint', args: {'max': c.maxPeople}), style: ts(13, color: t.muted, height: 1.4)),
          const SizedBox(height: 18),
        ],
        Btn(
          key: const ValueKey('conference-open'),
          label: context.t('mobile.conf.openChat'),
          onPressed: () => Navigator.of(context).maybePop(),
        ),
      ]),
    );
  }
}

// ---------------------------------------------------------------------------
// the banner of a conference's conversation
// ---------------------------------------------------------------------------

/// At the top of a conference's conversation: when it is, its state, "Join" / "Start", who may
/// record, and for admins a menu (copy / share / replace the link, cancel). Draws nothing for an
/// ordinary group.
class ConferenceBanner extends ConsumerStatefulWidget {
  const ConferenceBanner({super.key, required this.conversationId});
  final String conversationId;

  @override
  ConsumerState<ConferenceBanner> createState() => _ConferenceBannerState();
}

class _ConferenceBannerState extends ConsumerState<ConferenceBanner> {
  Timer? _ticker;
  bool _busy = false;

  String get id => widget.conversationId;

  @override
  void initState() {
    super.initState();
    // "Starts in…" counts down and the button unlocks when the conference opens.
    _ticker = Timer.periodic(const Duration(seconds: 15), (_) {
      if (mounted) setState(() {});
    });
  }

  @override
  void dispose() {
    _ticker?.cancel();
    super.dispose();
  }

  Future<void> _replaceLink() async {
    final ok = await showConfirm(
      context,
      title: context.t('mobile.conf.replaceTitle'),
      body: context.t('mobile.conf.replaceBody'),
      confirmLabel: context.t('mobile.conf.replaceLink'),
    );
    if (!ok || !mounted) return;
    setState(() => _busy = true);
    final g = await attempt(() => backend.setGroupInvite(id, enabled: true, reset: true));
    if (g != null) {
      store.upsertGroup(g);
      notifyOk(tr('mobile.conf.linkReplaced'));
    }
    if (mounted) setState(() => _busy = false);
  }

  Future<void> _cancel() async {
    final ok = await showConfirm(
      context,
      title: context.t('mobile.conf.cancelTitle'),
      body: context.t('mobile.conf.cancelBody'),
      confirmLabel: context.t('mobile.conf.cancelAction'),
    );
    if (!ok || !mounted) return;
    setState(() => _busy = true);
    final c = await attempt(() => backend.cancelConference(id));
    if (c != null) {
      // The group's own copy follows (also sent by the core as `group_updated`).
      await loadGroup(id);
      notifyOk(tr('mobile.conf.cancelledToast'));
    }
    if (mounted) setState(() => _busy = false);
  }

  void _menu(Conference c, String? link, bool over) {
    showActionSheet(context, title: c.title, actions: [
      SheetAction(label: context.t('mobile.conf.copyLink'), icon: 'copy', hidden: link == null, onTap: () => unawaited(_copyLink(link!))),
      SheetAction(label: context.t('mobile.conf.shareLink'), icon: 'share', hidden: link == null, onTap: () => _shareLink(link!, c.title)),
      SheetAction(label: context.t('mobile.qrShow'), icon: 'qr', hidden: link == null, onTap: () => unawaited(showLinkQr(context, title: c.title, link: link!))),
      SheetAction(label: context.t('mobile.conf.replaceLink'), icon: 'refresh', hidden: over, onTap: () => unawaited(_replaceLink())),
      SheetAction(label: context.t('mobile.conf.cancelAction'), icon: 'x', danger: true, hidden: over, onTap: () => unawaited(_cancel())),
    ]);
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final group = ref.watch(storeProvider.select((s) => s.groups[id]));
    final c = group?.conference;
    if (c == null) return const SizedBox.shrink();
    final now = _now();
    final state = conferenceStateAt(c, now);
    final over = state == 'ended' || state == 'cancelled';
    final admin = group!.myRole == 'admin';
    final link = c.link ?? group.inviteLink;
    return ValueListenableBuilder<Map<String, GroupCallInfo>>(
      valueListenable: groupCallsOngoing,
      builder: (context, ongoing, _) => ValueListenableBuilder<GroupCallUi?>(
        valueListenable: groupCallState,
        builder: (context, mine, _) {
          final call = ongoing[id];
          final running = call != null && !call.ended;
          final inIt = mine?.conversationId == id || (call?.joined ?? false);
          final canStart = conferenceCanStart(c, now);
          // A call already in progress has its own "Join" banner right below.
          final showButton = !over && !inIt && !running;
          // Not open yet for people other than the organiser: when it opens.
          final opensHint = showButton && !canStart
              ? context.t('mobile.conf.opensAt', args: {
                  'time': dayKey(c.opensAt) == dayKey(now) ? formatTime(c.opensAt, context.lang) : formatDateTime(c.opensAt, context.lang),
                })
              : null;
          return Container(
            key: const ValueKey('conference-banner'),
            decoration: BoxDecoration(color: t.sunk, border: Border(bottom: BorderSide(color: t.line))),
            padding: const EdgeInsets.fromLTRB(16, 10, 6, 10),
            child: Row(crossAxisAlignment: CrossAxisAlignment.center, children: [
              AppIcon('clock', size: 18, color: over ? t.muted : t.accentText),
              const SizedBox(width: 10),
              Expanded(
                child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                  Text(
                    '${conferenceWhen(c.startsAt, context.lang)} · ${conferenceDurationLabel(c.durationMin, context.lang)}',
                    style: ts(14, weight: 650, color: t.ink),
                  ),
                  const SizedBox(height: 1),
                  Text(
                    conferenceStateLabel(c, now, context.lang),
                    key: const ValueKey('conference-state'),
                    style: ts(13, weight: 600, color: state == 'cancelled' ? t.danger : (state == 'open' ? t.accentText : t.muted)),
                  ),
                  Text(recordingRuleLabel(c.recording, context.lang), style: ts(12.5, color: t.muted)),
                  if (opensHint != null) Text(opensHint, key: const ValueKey('conference-opens'), style: ts(12.5, color: t.muted)),
                ]),
              ),
              if (showButton) ...[
                const SizedBox(width: 8),
                Btn(
                  key: const ValueKey('conference-join'),
                  label: context.t(c.mine ? 'mobile.conf.start' : 'groupCall.join'),
                  icon: 'phone',
                  height: 38,
                  expand: false,
                  onPressed: canStart ? () => openPreJoin(id) : null,
                ),
              ],
              if (admin && (link != null || !over))
                IconBtn(
                  'more',
                  color: t.muted,
                  tooltip: context.t('common.more'),
                  onPressed: _busy ? null : () => _menu(c, link, over),
                )
              else
                const SizedBox(width: 10),
            ]),
          );
        },
      ),
    );
  }
}
