// Notification profiles (state/notification_profiles.dart; port of the desktop's
// features/settings/profiles.tsx): the list in Settings → Notifications, the editor (name, emoji,
// allowed chats, calls, @mentions, schedule) and "Turn on" with how long.

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../state/actions.dart';
import '../../state/chat_folders.dart' show chatRef, newFolderId;
import '../../state/notification_profiles.dart';
import '../../state/store.dart';
import '../../theme/app_theme.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/emoji_picker.dart';
import '../../widgets/ui.dart';
import '../chats/folders.dart' show ChatPickerPage;

Future<bool> _save(List<NotificationProfile> profiles) async {
  final ok = await attempt(() async {
    await saveProfiles(profiles);
    return true;
  });
  return ok == true;
}

/// Asks how long a profile stays on, then turns it on.
Future<void> openProfileOnDialog(BuildContext context, NotificationProfile p) async {
  final end = notificationProfiles.value.scheduleEnds[p.id];
  final v = await showOptions(
    context,
    title: context.t('notifProfiles.turnOnTitle', args: {'name': profileLabel(p)}),
    initial: 'forever',
    options: [
      ('forever', context.t('notifProfiles.choice.forever')),
      ('1h', context.t('notifProfiles.choice.hour')),
      if (end != null) ('schedule', '${context.t('notifProfiles.choice.schedule')} (${profileUntilText(end)})'),
    ],
  );
  if (v == null) return;
  final until = switch (v) {
    '1h' => DateTime.now().millisecondsSinceEpoch + 3600000,
    'schedule' => kUntilScheduleEnd,
    _ => kProfileForever,
  };
  await attempt(() => setProfileActive(p.id, until));
}

/// On: off; off: asks how long.
Future<void> toggleProfile(BuildContext context, NotificationProfile p) async {
  if (notificationProfiles.value.active?.id == p.id) {
    await attempt(() => setProfileActive(null, 0));
  } else {
    await openProfileOnDialog(context, p);
  }
}

Future<void> openProfileEditor(BuildContext context, {NotificationProfile? profile}) async {
  final cur = notificationProfiles.value;
  if (profile == null && cur.profiles.length >= cur.max) {
    await showConfirm(context, title: context.t('notifProfiles.title'), body: context.t('notifProfiles.limit', args: {'count': cur.max}), confirmLabel: context.t('common.ok'), danger: false);
    return;
  }
  await Navigator.of(context).push(MaterialPageRoute<void>(
    builder: (_) => ProfileEditorPage(initial: profile ?? NotificationProfile(id: newFolderId()), isNew: profile == null),
  ));
}

class ProfileEditorPage extends ConsumerStatefulWidget {
  const ProfileEditorPage({super.key, required this.initial, required this.isNew});
  final NotificationProfile initial;
  final bool isNew;

  @override
  ConsumerState<ProfileEditorPage> createState() => _ProfileEditorPageState();
}

class _ProfileEditorPageState extends ConsumerState<ProfileEditorPage> {
  late NotificationProfile _p = widget.initial;
  late final _name = TextEditingController(text: widget.initial.name);
  bool _busy = false;

  @override
  void dispose() {
    _name.dispose();
    super.dispose();
  }

  bool get _valid => _name.text.trim().isNotEmpty;
  ProfileSchedule get _sched => _p.schedule ?? const ProfileSchedule(enabled: false);

  Future<void> _submit() async {
    if (!_valid || _busy) return;
    setState(() => _busy = true);
    final p = _p.copyWith(name: _name.text.trim());
    final cur = notificationProfiles.value.profiles;
    final ok = await _save(widget.isNew ? [...cur, p] : [for (final x in cur) x.id == p.id ? p : x]);
    if (!mounted) return;
    setState(() => _busy = false);
    if (ok) Navigator.of(context).pop();
  }

  Future<void> _delete() async {
    final ok = await _save(notificationProfiles.value.profiles.where((x) => x.id != _p.id).toList());
    if (ok && mounted) Navigator.of(context).pop();
  }

  Future<void> _emoji() async {
    final e = await pickEmoji(context);
    if (e != null && mounted) setState(() => _p = _p.copyWith(emoji: e));
  }

  Future<void> _pick() async {
    final refs = await Navigator.of(context).push<List<String>>(MaterialPageRoute(
      builder: (_) => ChatPickerPage(title: context.t('notifProfiles.allowed'), selected: _p.allowed),
    ));
    if (refs != null && mounted) setState(() => _p = _p.copyWith(allowed: refs));
  }

  Future<void> _time(bool start) async {
    final m = start ? _sched.start : _sched.end;
    final picked = await showTimePicker(context: context, initialTime: TimeOfDay(hour: m ~/ 60, minute: m % 60));
    if (picked == null || !mounted) return;
    final v = picked.hour * 60 + picked.minute;
    setState(() => _p = _p.copyWith(schedule: start ? _sched.copyWith(start: v) : _sched.copyWith(end: v)));
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final conversations = ref.watch(storeProvider.select((s) => s.conversations));
    final byRef = <String, Conversation>{
      for (final c in conversations.values)
        if (chatRef(c) != null) chatRef(c)!: c,
    };
    final s = _sched;
    return PaneScaffold(
      header: PaneHeader(title: context.t(widget.isNew ? 'profiles.new' : 'profiles.edit')),
      body: ListView(padding: const EdgeInsets.fromLTRB(18, 20, 18, 28), children: [
        Row(crossAxisAlignment: CrossAxisAlignment.end, children: [
          Tap(
            onTap: _emoji,
            onLongPress: _p.emoji == null ? null : () => setState(() => _p = _p.copyWith(clearEmoji: true)),
            color: t.sunk,
            radius: BorderRadius.circular(12),
            semanticLabel: context.t('notifProfiles.emoji'),
            child: SizedBox(
              width: 50,
              height: 50,
              child: Center(child: _p.emoji != null ? Text(_p.emoji!, style: const TextStyle(fontSize: 24)) : AppIcon('bell', size: 22, color: t.muted)),
            ),
          ),
          const SizedBox(width: 10),
          Expanded(
            child: AppField(
              controller: _name,
              label: context.t('notifProfiles.name'),
              hint: context.t('notifProfiles.namePlaceholder'),
              maxLength: kMaxProfileName,
              autofocus: widget.isNew,
              onChanged: (_) => setState(() {}),
            ),
          ),
        ]),
        Padding(padding: const EdgeInsets.only(left: 4, bottom: 4, top: 16), child: Eyebrow(context.t('notifProfiles.allowed'))),
        Padding(
          padding: const EdgeInsets.only(left: 4, bottom: 8),
          child: Text(context.t('notifProfiles.allowedHint'), style: ts(12.5, color: t.muted, height: 1.4)),
        ),
        ListCard(children: [
          for (final r in _p.allowed)
            ListRow(
              iconWidget: Avatar(name: byRef[r]?.title ?? '?', path: byRef[r]?.avatarPath, seed: byRef[r]?.id ?? r, size: 30, group: r.startsWith('group:')),
              title: byRef[r]?.title ?? context.t('folders.unknownChat'),
              trailing: IconBtn(
                'x',
                size: 34,
                iconSize: 15,
                tooltip: context.t('folders.removeChat'),
                onPressed: () => setState(() => _p = _p.copyWith(allowed: _p.allowed.where((x) => x != r).toList())),
              ),
            ),
          ListRow(icon: 'plus', title: context.t('notifProfiles.addAllowed'), onTap: _pick),
        ]),
        const SizedBox(height: 16),
        ListCard(children: [
          ToggleRow(
            icon: 'phone',
            label: context.t('notifProfiles.callsEveryone'),
            sub: context.t('notifProfiles.callsEveryoneHint'),
            on: _p.callsFromEveryone,
            onToggle: () => setState(() => _p = _p.copyWith(callsFromEveryone: !_p.callsFromEveryone)),
          ),
          ToggleRow(icon: 'user', label: context.t('notifProfiles.mentions'), on: _p.mentions, onToggle: () => setState(() => _p = _p.copyWith(mentions: !_p.mentions))),
          ToggleRow(
            icon: 'clock',
            label: context.t('notifProfiles.schedule'),
            sub: s.enabled ? scheduleText(s) : context.t('notifProfiles.scheduleHint'),
            on: s.enabled,
            onToggle: () => setState(() => _p = _p.copyWith(schedule: (_p.schedule ?? const ProfileSchedule()).copyWith(enabled: !s.enabled))),
          ),
        ]),
        if (s.enabled) ...[
          const SizedBox(height: 12),
          ListCard(children: [
            Padding(
              padding: const EdgeInsets.fromLTRB(12, 12, 12, 12),
              child: Wrap(spacing: 6, runSpacing: 6, children: [
                for (var d = 0; d < 7; d++)
                  ChipBtn(
                    label: weekdayShort(d),
                    icon: s.days.contains(d) ? 'check' : null,
                    tone: s.days.contains(d) ? 'accent' : 'sunk',
                    onPressed: () => setState(() {
                      final days = s.days.contains(d) ? s.days.where((x) => x != d).toList() : ([...s.days, d]..sort());
                      _p = _p.copyWith(schedule: s.copyWith(days: days));
                    }),
                  ),
              ]),
            ),
            ListRow(icon: 'clock', title: context.t('notifProfiles.start'), sub: minutesText(s.start), onTap: () => _time(true)),
            ListRow(icon: 'clock', title: context.t('notifProfiles.end'), sub: minutesText(s.end), onTap: () => _time(false)),
          ]),
          if (s.end < s.start) Padding(padding: const EdgeInsets.fromLTRB(4, 8, 4, 0), child: Text(context.t('notifProfiles.overnight'), style: ts(12.5, color: t.muted))),
          if (s.days.isEmpty) Padding(padding: const EdgeInsets.fromLTRB(4, 8, 4, 0), child: Text(context.t('notifProfiles.noDays'), style: ts(12.5, color: t.muted))),
        ],
        if (!_valid) ...[
          const SizedBox(height: 12),
          Text(context.t('notifProfiles.needName'), style: ts(13, color: t.muted)),
        ],
        const SizedBox(height: 18),
        Btn(label: context.t('common.save'), busy: _busy, height: 46, onPressed: _valid ? _submit : null),
        if (!widget.isNew) ...[
          const SizedBox(height: 10),
          Btn(label: context.t('notifProfiles.delete'), icon: 'trash', kind: BtnKind.danger, height: 46, onPressed: _busy ? null : _delete),
        ],
      ]),
    );
  }
}

/// Settings → Notifications → Notification profiles.
class ProfilesCard extends StatelessWidget {
  const ProfilesCard({super.key});

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return ValueListenableBuilder<NotificationProfiles>(
      valueListenable: notificationProfiles,
      builder: (context, state, _) {
        final full = state.profiles.length >= state.max;
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Padding(padding: const EdgeInsets.only(left: 4, bottom: 8), child: Eyebrow(context.t('notifProfiles.title'))),
          ListCard(children: [
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 12, 16, 12),
              child: Text(context.t('notifProfiles.hint'), style: ts(13, color: t.muted, height: 1.45)),
            ),
            for (final p in state.profiles)
              Builder(builder: (context) {
                final on = state.active?.id == p.id;
                final sub = on
                    ? '${context.t('notifProfiles.on')} · ${profileUntilText(state.active!.until)}'
                    : (p.schedule?.enabled ?? false)
                        ? scheduleText(p.schedule!)
                        : context.t('notifProfiles.off');
                return ListRow(
                  iconWidget: SizedBox(
                    width: 22,
                    child: Center(child: p.emoji != null ? Text(p.emoji!, style: const TextStyle(fontSize: 18)) : AppIcon('bell', size: 19, color: t.muted)),
                  ),
                  title: p.name,
                  sub: sub,
                  onTap: () => unawaited(openProfileEditor(context, profile: p)),
                  trailing: Semantics(
                    toggled: on,
                    label: context.t(on ? 'profiles.turnOff' : 'profiles.turnOn'),
                    child: Tap(onTap: () => unawaited(toggleProfile(context, p)), padding: const EdgeInsets.all(6), child: ToggleSwitch(on: on)),
                  ),
                );
              }),
            ListRow(
              icon: 'plus',
              title: context.t('notifProfiles.new'),
              sub: full ? context.t('notifProfiles.limit', args: {'count': state.max}) : null,
              onTap: full ? null : () => unawaited(openProfileEditor(context)),
            ),
          ]),
        ]);
      },
    );
  }
}
