// Scheduled messages ("send later", crates/chat-core/src/engine/scheduled.rs): kept encrypted on
// this phone and sent by the core at their time while the app runs. The phone does not wake the
// app for them: the core needs the local data unlocked (its key comes from the password, never
// from the system keystore), so a message due while the app is paused or closed goes when it is
// next opened. The UI says so. The list is not synced to the other devices.

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../app/globals.dart';
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../state/actions.dart';
import '../../state/store.dart';
import '../../theme/app_theme.dart';
import '../../util/format.dart';
import '../../util/schedule_times.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/toast.dart';
import '../../widgets/ui.dart';

/// What a long press on Send offers: without sound, later ([later] allows it), or both. Null when
/// closed.
Future<({bool silent, bool later})?> askSendHow(BuildContext context, {bool later = true}) async {
  ({bool silent, bool later})? how;
  await showActionSheet(context, actions: [
    SheetAction(label: context.t('mobile.silent.send'), icon: 'mute', onTap: () => how = (silent: true, later: false)),
    SheetAction(label: context.t('scheduled.sendLater'), icon: 'clock', hidden: !later, onTap: () => how = (silent: false, later: true)),
    SheetAction(label: context.t('mobile.silent.sendLater'), icon: 'clock', hidden: !later, onTap: () => how = (silent: true, later: true)),
  ]);
  return how;
}

/// Asks when a message goes: presets, or a date and a time. Returns the time (ms), or null.
Future<int?> pickSendLater(BuildContext context, {int? initial}) async {
  final now = DateTime.now().millisecondsSinceEpoch;
  final p = sendLaterPresets(now);
  final lang = context.lang;
  String? choice;
  if (initial == null) {
    await showActionSheet(
      context,
      title: context.t('scheduled.sendLater'),
      header: _Hint(),
      actions: [
        SheetAction(label: '${context.t('scheduled.inOneHour')} · ${formatTime(p.inOneHour, lang)}', icon: 'clock', onTap: () => choice = 'hour'),
        if (p.tonight != null)
          SheetAction(label: context.t('scheduled.tonight', args: {'time': formatTime(p.tonight!, lang)}), icon: 'clock', onTap: () => choice = 'tonight'),
        SheetAction(label: context.t('scheduled.tomorrow', args: {'time': formatTime(p.tomorrowMorning, lang)}), icon: 'clock', onTap: () => choice = 'morning'),
        SheetAction(label: context.t('scheduled.custom'), icon: 'clock', onTap: () => choice = 'custom'),
      ],
    );
    switch (choice) {
      case 'hour':
        return p.inOneHour;
      case 'tonight':
        return p.tonight;
      case 'morning':
        return p.tomorrowMorning;
      case 'custom':
        break;
      default:
        return null;
    }
  }
  if (!context.mounted) return null;
  final start = DateTime.fromMillisecondsSinceEpoch(initial ?? p.inOneHour);
  final day = await showDatePicker(
    context: context,
    initialDate: start,
    firstDate: DateTime.fromMillisecondsSinceEpoch(now),
    lastDate: DateTime.fromMillisecondsSinceEpoch(now + 364 * 24 * 3600000),
  );
  if (day == null || !context.mounted) return null;
  final time = await showTimePicker(context: context, initialTime: TimeOfDay.fromDateTime(start));
  if (time == null) return null;
  final at = DateTime(day.year, day.month, day.day, time.hour, time.minute).millisecondsSinceEpoch;
  if (!validSendAt(at, DateTime.now().millisecondsSinceEpoch)) {
    showToast(tr('scheduled.pastTime'), error: true);
    return null;
  }
  return at;
}

/// Where scheduled messages live, and when they go on a phone.
class _Hint extends StatelessWidget {
  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return Padding(
      padding: const EdgeInsets.fromLTRB(20, 0, 20, 8),
      child: Text('${context.t('scheduled.deviceOnly')} ${context.t('mobile.scheduledHint')}', style: ts(12.5, color: t.muted, height: 1.4)),
    );
  }
}

/// "Scheduled messages (N)" under the header; opens the list.
class ScheduledBar extends StatelessWidget {
  const ScheduledBar({super.key, required this.conv});
  final Conversation conv;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return Container(
      key: const ValueKey('scheduled-bar'),
      decoration: BoxDecoration(color: t.pane, border: Border(bottom: BorderSide(color: t.line))),
      child: Tap(
        onTap: () => Navigator.of(context).push(MaterialPageRoute<void>(builder: (_) => ScheduledPage(conversationId: conv.id))),
        padding: const EdgeInsets.fromLTRB(14, 10, 14, 10),
        child: Row(children: [
          AppIcon('clock', size: 17, color: t.accentText),
          const SizedBox(width: 10),
          Expanded(child: Text(context.t('scheduled.bar', args: {'count': conv.scheduledCount}), style: ts(13.5, weight: 650, color: t.ink))),
          AppIcon('chevron', size: 16, color: t.muted),
        ]),
      ),
    );
  }
}

/// The scheduled messages of a conversation: change the time or the text, send now, delete.
class ScheduledPage extends ConsumerStatefulWidget {
  const ScheduledPage({super.key, required this.conversationId});
  final String conversationId;

  @override
  ConsumerState<ScheduledPage> createState() => _ScheduledPageState();
}

class _ScheduledPageState extends ConsumerState<ScheduledPage> {
  List<ScheduledMessage>? _list;
  int? _loadedCount;
  StreamSubscription<String>? _changed;

  @override
  void initState() {
    super.initState();
    // A message the core could not send at its time stays in the list, with its error: the
    // count does not move, only this event says so.
    _changed = backend.onScheduledChanged.listen((id) {
      if (id == widget.conversationId) unawaited(_load());
    });
  }

  @override
  void dispose() {
    unawaited(_changed?.cancel());
    super.dispose();
  }

  Future<void> _load() async {
    try {
      final l = await backend.listScheduledMessages(widget.conversationId);
      if (mounted) setState(() => _list = l);
    } catch (_) {
      if (mounted) setState(() => _list = const []);
    }
  }

  String _summary(ScheduledMessage s) {
    final parts = <String>[
      if (s.text != null && s.text!.isNotEmpty) s.text!,
      if (s.attachments.isNotEmpty) tr('scheduled.attachments', args: {'count': s.attachments.length}),
    ];
    if (parts.isEmpty) parts.add(kindLabel(s.hasLocation ? 'location' : 'contact', currentLanguage));
    return parts.join(' · ');
  }

  Future<void> _actions(ScheduledMessage s) async {
    await showActionSheet(context, actions: [
      SheetAction(
        label: context.t('scheduled.sendNow'),
        icon: 'send',
        onTap: () => unawaited(() async {
          final m = await attempt(() => backend.sendScheduledNow(s.id));
          if (m != null) store.upsertMessage(m);
          await _load();
        }()),
      ),
      SheetAction(
        label: context.t('scheduled.custom'),
        icon: 'clock',
        onTap: () => unawaited(() async {
          final at = await pickSendLater(context, initial: s.sendAt);
          if (at == null) return;
          await attempt(() => backend.updateScheduledMessage(s.id, sendAt: at));
          await _load();
        }()),
      ),
      if (s.text != null)
        SheetAction(
          label: context.t('message.edit'),
          icon: 'edit',
          onTap: () => unawaited(() async {
            final text = await showTextEdit(context, title: tr('scheduled.editTitle'), initial: s.text ?? '', multiline: true, maxLength: 65536, allowEmpty: s.attachments.isNotEmpty);
            if (text == null) return;
            await attempt(() => backend.updateScheduledMessage(s.id, text: text));
            await _load();
          }()),
        ),
      SheetAction(
        label: context.t('message.delete'),
        icon: 'trash',
        danger: true,
        onTap: () => unawaited(() async {
          await attempt(() => backend.deleteScheduledMessage(s.id));
          await _load();
        }()),
      ),
    ]);
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    // Sent or changed meanwhile (also by the core at its time): the count moves, the list reloads.
    final count = ref.watch(storeProvider.select((d) => d.conversations[widget.conversationId]?.scheduledCount ?? 0));
    if (count != _loadedCount) {
      _loadedCount = count;
      _load();
    }
    final lang = context.lang;
    final list = _list;
    return Scaffold(
      backgroundColor: t.pane,
      appBar: AppBar(title: Text(context.t('scheduled.title'))),
      body: ListView(padding: const EdgeInsets.symmetric(vertical: 8), children: [
        _Hint(),
        if (list != null && list.isEmpty)
          Padding(padding: const EdgeInsets.all(24), child: Center(child: Text(context.t('chats.noResults'), style: ts(14, color: t.muted)))),
        for (final s in list ?? const <ScheduledMessage>[])
          Tap(
            key: ValueKey('scheduled-${s.id}'),
            onTap: () => _actions(s),
            padding: const EdgeInsets.symmetric(horizontal: 20, vertical: 12),
            child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
              Row(children: [
                AppIcon('clock', size: 14, color: t.muted),
                const SizedBox(width: 6),
                Text(context.t('scheduled.sendsAt', args: {'when': formatDateTime(s.sendAt, lang)}), style: ts(12.5, weight: 650, color: t.muted)),
                if (s.silent) ...[const SizedBox(width: 6), AppIcon('mute', size: 14, color: t.muted, semanticLabel: context.t('mobile.silent.send'))],
              ]),
              const SizedBox(height: 4),
              Text(_summary(s), maxLines: 4, overflow: TextOverflow.ellipsis, style: ts(14.5, color: t.ink, height: 1.35)),
              if (s.error != null) ...[
                const SizedBox(height: 4),
                Text(context.t('scheduled.failed', args: {'error': s.error!}), style: ts(12.5, color: t.danger)),
              ],
            ]),
          ),
      ]),
    );
  }
}
