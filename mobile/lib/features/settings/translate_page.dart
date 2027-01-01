// Settings → Chats → Translation, and the rows it shares with the quick settings of a message
// (conversation/translate.dart).

import 'dart:async';

import 'package:flutter/material.dart';

import '../../app/globals.dart';
import '../../l10n/i18n.dart';
import '../../services/languages.dart';
import '../../services/licenses.dart';
import '../../state/translate.dart';
import '../../state/voice_text.dart';
import '../../theme/app_theme.dart';
import '../../util/format.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/ui.dart';
import '../conversation/translate.dart' show ValueRow;
import '../conversation/voice_text.dart' show Shrinking;

/// The switch "translate received messages by themselves".
class AutoTranslateRow extends StatelessWidget {
  const AutoTranslateRow({super.key, this.onChanged});
  final void Function(bool on)? onChanged;

  @override
  Widget build(BuildContext context) {
    final only = translation.onlyFrom;
    final hint = context.t('mobile.mt.autoHint');
    return ToggleRow(
      key: const ValueKey('translate-auto-switch'),
      label: context.t('mobile.mt.auto'),
      sub: only.isEmpty ? hint : '$hint\n${context.t('mobile.mt.onlyFrom', args: {'langs': only.map(languageName).join(', ')})}',
      on: translation.auto,
      onToggle: () {
        final on = !translation.auto;
        translation.setAuto(on);
        onChanged?.call(on);
      },
    );
  }
}

/// The language to translate into.
class TargetRow extends StatelessWidget {
  const TargetRow({super.key, this.hint = false});
  final bool hint;

  @override
  Widget build(BuildContext context) => ValueRow(
        key: const ValueKey('translate-to'),
        title: context.t('mobile.mt.to'),
        sub: hint ? context.t('mobile.mt.toHint') : null,
        value: translation.target == null ? '–' : languageTitle(translation.target!),
        onTap: () async {
          final code = await showPicker<String>(
            context,
            title: context.t('mobile.mt.to'),
            rows: (ctx) => [
              for (final l in _byName(translation.languages))
                PickRow(key: ValueKey('translate-to-$l'), on: l == translation.target, title: languageTitle(l), onTap: () => Navigator.of(ctx).pop(l)),
            ],
          );
          if (code != null) translation.setTarget(code);
        },
      );
}

/// The languages the user reads, which are never translated.
class OwnLanguagesRow extends StatelessWidget {
  const OwnLanguagesRow({super.key});

  @override
  Widget build(BuildContext context) => ValueRow(
        key: const ValueKey('translate-own'),
        title: context.t('mobile.mt.skip'),
        value: translation.own.isEmpty ? '–' : translation.own.map(languageTitle).join(', '),
        onTap: () => unawaited(pickOwnLanguages(context)),
      );
}

List<String> _byName(Iterable<String> codes) => codes.toList()..sort((a, b) => languageTitle(a).compareTo(languageTitle(b)));

/// One language, for a single message: the default one and those picked last come first.
Future<String?> pickLanguage(BuildContext context, {String? on}) => showPicker<String>(
      context,
      title: context.t('mobile.mt.to'),
      rows: (ctx) {
        final first = translation.firstPicks;
        return [
          for (final l in [...first, ..._byName(translation.languages.where((l) => !first.contains(l)))])
            PickRow(
              key: ValueKey('translate-into-$l'),
              on: l == on,
              title: languageTitle(l),
              sub: l == translation.target ? ctx.t('mobile.mt.yours') : null,
              onTap: () => Navigator.of(ctx).pop(l),
            ),
        ];
      },
    );

/// Any number of languages the user reads; the one translated into is always among them.
Future<void> pickOwnLanguages(BuildContext context) => showPicker<void>(
      context,
      title: context.t('mobile.mt.skip'),
      rows: (ctx) => [
        for (final l in _byName(translation.languages))
          ListRow(
            key: ValueKey('own-$l'),
            iconWidget: CheckBox(on: translation.own.contains(l)),
            title: languageTitle(l),
            sub: l == translation.target ? ctx.t('mobile.mt.yours') : null,
            chevron: false,
            onTap: l == translation.target ? null : () => prefs.translateSkip.contains(l) ? translation.removeOwn(l) : translation.addOwn(l),
          ),
      ],
    );

/// One of several choices.
class PickRow extends StatelessWidget {
  const PickRow({super.key, required this.on, required this.title, this.sub, required this.onTap});
  final bool on;
  final String title;
  final String? sub;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) => Semantics(
        selected: on,
        child: ListRow(iconWidget: RadioDot(on: on), title: title, sub: sub, chevron: false, onTap: onTap),
      );
}

/// A sheet with a title and a list of [rows], which follow the settings.
Future<T?> showPicker<T>(BuildContext context, {required String title, required List<Widget> Function(BuildContext context) rows}) => showModalBottomSheet<T>(
      context: context,
      useSafeArea: true,
      isScrollControlled: true,
      builder: (ctx) {
        final t = ctx.tk;
        return SafeArea(
          top: false,
          child: ConstrainedBox(
            constraints: BoxConstraints(maxHeight: MediaQuery.sizeOf(ctx).height * .85),
            child: ListenableBuilder(
              listenable: translation,
              builder: (ctx, _) => ListView(shrinkWrap: true, padding: const EdgeInsets.fromLTRB(16, 10, 16, 16), children: [
                Center(
                  child: Container(width: 38, height: 4, margin: const EdgeInsets.only(bottom: 14), decoration: BoxDecoration(color: t.line, borderRadius: BorderRadius.circular(2))),
                ),
                Text(title, style: ts(18, weight: 700, color: t.ink)),
                const SizedBox(height: 14),
                ListCard(children: rows(ctx)),
              ]),
            ),
          ),
        );
      },
    );

class TranslatePage extends StatefulWidget {
  const TranslatePage({super.key});

  @override
  State<TranslatePage> createState() => _TranslatePageState();
}

class _TranslatePageState extends State<TranslatePage> {
  @override
  void initState() {
    super.initState();
    unawaited(translation.load());
  }

  @override
  Widget build(BuildContext context) => ListenableBuilder(
        listenable: translation,
        builder: (context, _) => PaneScaffold(
          header: PaneHeader(title: context.t('mobile.mt.title')),
          background: context.tk.canvas,
          body: !translation.loaded
              ? const Spinner()
              : ListView(padding: const EdgeInsets.fromLTRB(16, 16, 16, 32), children: [
                  if (translation.capable) ..._settings(context) else ..._unable(context),
                  ..._onPhone(context),
                  if (translation.capable) ...[
                    _gap,
                    ListCard(children: [
                      ToggleRow(
                        label: context.t('mobile.asr.wifi'),
                        on: prefs.voiceTextWifiOnly,
                        onToggle: () => setState(() => voiceText.setPrefs((p) => p.copyWith(voiceTextWifiOnly: !p.voiceTextWifiOnly))),
                      ),
                      ListRow(title: context.t('mobile.asr.licences'), onTap: () => showLicences(context)),
                    ]),
                    _gap,
                    NoticeBox(icon: 'smartphone', text: context.t('mobile.mt.note')),
                  ],
                ]),
        ),
      );

  static const _gap = SizedBox(height: 16);

  /// Why not; the result of the speed test is not the last word.
  List<Widget> _unable(BuildContext context) => [
        NoticeBox(icon: 'info', text: context.t('mobile.mt.slowPhone')),
        if (translation.tooSlow) ...[
          _gap,
          Btn(key: const ValueKey('translate-retry'), label: context.t('profile.cameraRetry'), kind: BtnKind.soft, onPressed: translation.retry),
        ],
      ];

  List<Widget> _settings(BuildContext context) {
    final t = context.tk;
    return [
      const ListCard(children: [AutoTranslateRow(), TargetRow(hint: true)]),
      _gap,
      Eyebrow(context.t('mobile.mt.skip')),
      const SizedBox(height: 8),
      ListCard(children: [
        for (final l in translation.own)
          ListRow(
            key: ValueKey('skip-$l'),
            title: languageTitle(l),
            trailing: l == translation.target
                ? Shrinking(child: Text(context.t('mobile.mt.yours'), style: ts(13, color: t.muted)))
                : IconBtn('x', size: 44, iconSize: 17, color: t.muted, tooltip: '${context.t('message.delete')}: ${languageTitle(l)}', onPressed: () => translation.removeOwn(l)),
          ),
        ListRow(key: const ValueKey('skip-add'), title: context.t('mobile.mt.add'), titleColor: t.accentText, onTap: () => unawaited(pickOwnLanguages(context))),
      ]),
      _gap,
      ListCard(children: [
        ToggleRow(
          key: const ValueKey('translate-button-switch'),
          label: context.t('mobile.mt.button'),
          sub: context.t('mobile.mt.buttonHint'),
          on: prefs.translateButton,
          onToggle: () => translation.setButton(!prefs.translateButton),
        ),
      ]),
    ];
  }

  Future<void> _delete(String lang) async {
    if (await showConfirm(context, title: context.t('mobile.asr.remove', args: {'name': languageName(lang)}), confirmLabel: context.t('message.delete'))) {
      await translation.delete(lang);
    }
  }

  List<Widget> _onPhone(BuildContext context) {
    final here = translation.onPhone;
    if (here.isEmpty) return const [];
    return [
      _gap,
      Eyebrow(context.t('mobile.mt.downloaded')),
      const SizedBox(height: 8),
      ListCard(children: [
        for (final l in _byName(here.keys))
          ListRow(
            key: ValueKey('downloaded-$l'),
            iconWidget: AppIcon('check', size: 18, color: context.tk.accent),
            title: languageTitle(l),
            sub: formatBytes(here[l]!, context.lang),
            trailing: IconBtn(
              'trash',
              size: 44,
              iconSize: 18,
              color: context.tk.muted,
              tooltip: context.t('mobile.asr.remove', args: {'name': languageName(l)}),
              onPressed: translation.downloading != null ? null : () => unawaited(_delete(l)),
            ),
          ),
      ]),
    ];
  }
}
