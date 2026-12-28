// Settings > Privacy > App icon: the launcher icon in another colour or a neutral one
// (services/app_icon.dart) and, with a neutral one, neutral notifications. What each platform cannot hide is said under the choices.

import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../app/globals.dart';
import '../../l10n/i18n.dart';
import '../../services/app_icon.dart';
import '../../state/actions.dart';
import '../../state/prefs.dart';
import '../../theme/app_theme.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/ui.dart';

class DisguiseCard extends ConsumerStatefulWidget {
  const DisguiseCard({super.key});

  @override
  ConsumerState<DisguiseCard> createState() => _DisguiseCardState();
}

class _DisguiseCardState extends ConsumerState<DisguiseCard> {
  @override
  void initState() {
    super.initState();
    // The system is the truth (the icon may have been changed by an older build or reset).
    currentAppIcon().then((icon) {
      if (mounted && icon != ref.read(prefsProvider).appIcon && kAppIcons.contains(icon)) {
        prefsNotifier.update((p) => p.copyWith(appIcon: icon));
      }
    });
  }

  String _label(BuildContext context, String icon) => context.t(appIconLabelKey(icon));

  Future<void> _choose(BuildContext context, String current) async {
    final v = await showOptions(
      context,
      title: context.t('mobile.disguise.title'),
      description: context.t(Platform.isIOS ? 'mobile.disguise.iosNote' : 'mobile.disguise.androidNote'),
      initial: current,
      options: [for (final i in kAppIcons) (i, _label(context, i))],
      sections: {
        kColorIcons.first: (context.t('mobile.disguise.colors'), null),
        kDisguiseIcons.first: (context.t('mobile.disguise.neutralIcons'), context.t('mobile.disguise.hint')),
      },
      preview: (icon) => DecoratedBox(
        // The outline keeps the white icon visible on a light background.
        position: DecorationPosition.foreground,
        decoration: BoxDecoration(borderRadius: BorderRadius.circular(8), border: Border.all(color: context.tk.line)),
        child: Image.asset('assets/app_icons/$icon.png', width: 36, height: 36, excludeFromSemantics: true),
      ),
    );
    if (v == null || v == current) return;
    await attempt(() async {
      await setAppIcon(v);
      prefsNotifier.update((p) => p.copyWith(appIcon: v));
    });
  }

  @override
  Widget build(BuildContext context) {
    final p = ref.watch(prefsProvider);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Padding(padding: const EdgeInsets.only(left: 4, bottom: 8), child: Eyebrow(context.t('mobile.disguise.title'))),
        ListCard(
          children: [
            ListRow(title: context.t('mobile.disguise.title'), sub: _label(context, p.appIcon), onTap: () => _choose(context, p.appIcon)),
            if (isDisguiseIcon(p.appIcon))
              ToggleRow(
                padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 15),
                label: context.t('mobile.disguise.neutralNotif'),
                sub: context.t('mobile.disguise.neutralNotifHint'),
                on: p.neutralNotifications,
                onToggle: () => prefsNotifier.update((x) => x.copyWith(neutralNotifications: !x.neutralNotifications)),
              ),
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 12),
              child: Text(context.t(Platform.isIOS ? 'mobile.disguise.iosNote' : 'mobile.disguise.androidNote'), style: ts(13, color: context.tk.muted)),
            ),
          ],
        ),
      ],
    );
  }
}
