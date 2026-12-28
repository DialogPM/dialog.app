// Settings → Chats → Media: the quality photos (and, on iPhones, videos) are sent in, and which
// received media download by themselves on Wi-Fi and on mobile data (state/media_settings.dart;
// synced to our other devices).

import 'dart:async';

import 'package:flutter/material.dart';

import '../../core/backend.dart';
import '../../l10n/i18n.dart';
import '../../state/actions.dart';
import '../../state/media_settings.dart';
import '../../theme/app_theme.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/ui.dart';

class MediaSettingsCard extends StatelessWidget {
  const MediaSettingsCard({super.key});

  Future<void> _chooseQuality(BuildContext context, bool high) async {
    final v = await showOptions(
      context,
      title: context.t('mediaSettings.quality'),
      description: context.t('mediaSettings.qualityHint'),
      initial: high ? 'high' : 'standard',
      options: [('standard', context.t('mediaSettings.standard')), ('high', context.t('mediaSettings.high'))],
    );
    if (v == null) return;
    await attempt(() => setHighQuality(v == 'high'));
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    Widget label(String text) => Padding(
          padding: const EdgeInsets.fromLTRB(4, 16, 4, 8),
          child: Text(text, style: ts(13, weight: 600, color: t.muted)),
        );
    return ValueListenableBuilder<MediaSettings>(
      valueListenable: mediaSettings,
      builder: (context, s, _) {
        Widget rules({required bool wifi}) => ListCard(children: [
              for (final k in MediaSettings.kinds)
                ToggleRow(
                  padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 13),
                  label: context.t('mediaSettings.$k'),
                  on: wifi ? s.rule(k).wifi : s.rule(k).cellular,
                  onToggle: () => unawaited(attempt(() => wifi
                      ? setAutoRule(k, wifi: !s.rule(k).wifi)
                      : setAutoRule(k, cellular: !s.rule(k).cellular))),
                ),
            ]);
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          label(context.t('mediaSettings.section')),
          ListCard(children: [
            ListRow(
              title: context.t('mediaSettings.quality'),
              sub: context.t(s.highQuality ? 'mediaSettings.high' : 'mediaSettings.standard'),
              onTap: () => _chooseQuality(context, s.highQuality),
            ),
          ]),
          label('${context.t('mediaSettings.autoDownload')} · ${context.t('mediaSettings.wifi')}'),
          rules(wifi: true),
          label('${context.t('mediaSettings.autoDownload')} · ${context.t('mediaSettings.cellular')}'),
          rules(wifi: false),
          Padding(
            padding: const EdgeInsets.fromLTRB(4, 8, 4, 0),
            child: Text(context.t('mediaSettings.autoHint'), style: ts(12.5, color: t.muted, height: 1.5)),
          ),
        ]);
      },
    );
  }
}
