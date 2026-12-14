// Group types: presets of the existing group rules (who writes, who changes the name and
// picture). Nothing new is stored: the type is read from the rules, so every app version and
// every member sees the same thing. Adding members is for admins in every type.

import 'package:flutter/material.dart';

import '../../l10n/i18n.dart';
import '../../theme/app_theme.dart';
import '../../widgets/ui.dart';

/// "standard" | "controlled" | "announcements" | "custom"
typedef GroupType = String;

const kGroupPresets = ['standard', 'controlled', 'announcements'];

/// (only admins send, only admins edit) of a preset.
(bool, bool) presetRules(GroupType type) => switch (type) {
      'controlled' => (false, true),
      'announcements' => (true, true),
      _ => (false, false),
    };

/// The type the rules make ("custom": a combination none of the presets has).
GroupType groupTypeOf({required bool onlyAdminsSend, required bool onlyAdminsEdit}) {
  for (final p in kGroupPresets) {
    if (presetRules(p) == (onlyAdminsSend, onlyAdminsEdit)) return p;
  }
  return 'custom';
}

/// Radio rows for the presets; "Custom" is shown (selected) when the switches make no preset.
class GroupTypePicker extends StatelessWidget {
  const GroupTypePicker({super.key, required this.value, required this.onPick});
  final GroupType value;
  final ValueChanged<GroupType> onPick;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final rows = value == 'custom' ? [...kGroupPresets, 'custom'] : kGroupPresets;
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Padding(
        padding: const EdgeInsets.fromLTRB(16, 8, 16, 2),
        child: Text(context.t('groupType.title'), style: ts(14.5, weight: 600, color: t.ink)),
      ),
      for (final type in rows)
        Tap(
          key: ValueKey('group-type-$type'),
          onTap: type == 'custom' || type == value ? null : () => onPick(type),
          padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 9),
          child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
            RadioDot(on: value == type),
            const SizedBox(width: 12),
            Expanded(
              child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                Text(context.t('groupType.$type'), style: ts(14.5, weight: 550, color: t.ink)),
                const SizedBox(height: 2),
                Text(context.t('groupType.${type}Hint'), style: ts(12.5, color: t.muted, height: 1.4)),
              ]),
            ),
          ]),
        ),
      Padding(
        padding: const EdgeInsets.fromLTRB(48, 2, 16, 8),
        child: Text(context.t('groupType.addHint'), style: ts(12.5, color: t.muted, height: 1.4)),
      ),
    ]);
  }
}
