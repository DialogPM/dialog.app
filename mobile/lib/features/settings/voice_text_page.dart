// Settings → Chats → Voice transcription: turning it on (which gets the first language and tries
// the phone out), what it is used for, and the languages on the phone.

import 'dart:async';

import 'package:flutter/material.dart';

import '../../app/globals.dart';
import '../../l10n/i18n.dart';
import '../../services/licenses.dart';
import '../../state/voice_text.dart';
import '../../theme/app_theme.dart';
import '../../util/format.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/ui.dart';
import '../conversation/voice_text.dart';

class VoiceTextPage extends StatefulWidget {
  const VoiceTextPage({super.key});

  @override
  State<VoiceTextPage> createState() => _VoiceTextPageState();
}

class _VoiceTextPageState extends State<VoiceTextPage> {
  bool _all = false;

  @override
  void initState() {
    super.initState();
    unawaited(voiceText.load());
  }

  Future<void> _toggle() async {
    if (prefs.voiceText) return voiceText.turnOff();
    if (voiceText.busy) return;
    if (voiceText.installed.isEmpty) {
      final code = voiceText.preferred;
      final size = formatBytes(voiceText.packOf(code)!.size, currentLanguage);
      final ok = await showConfirm(
        context,
        title: context.t('mobile.asr.downloadTitle', args: {'name': voiceText.nameOf(code)}),
        body: context.t('mobile.asr.downloadBody', args: {'size': size}),
        confirmLabel: context.t('message.download'),
        danger: false,
      );
      if (!ok || !mounted) return;
    }
    sayVoiceTextResult(await voiceText.turnOn());
  }

  Future<void> _delete(SpeechPack p) async {
    final names = [for (final l in p.langs) l.name].join(', ');
    final title = context.t('mobile.asr.remove', args: {'name': names});
    if (await showConfirm(context, title: title, confirmLabel: context.t('message.delete'))) await voiceText.delete(p);
  }

  @override
  Widget build(BuildContext context) => ListenableBuilder(
        listenable: voiceText,
        builder: (context, _) => PaneScaffold(
          header: PaneHeader(title: context.t('mobile.asr.title')),
          background: context.tk.canvas,
          body: !voiceText.loaded
              ? const Spinner()
              : ListView(padding: const EdgeInsets.fromLTRB(16, 16, 16, 32), children: voiceText.capable ? _content(context) : _unable(context)),
        ),
      );

  /// The result of the test is not the last word: the phone may have been hot, or saving power.
  Future<void> _tryAgain() async {
    voiceText.forgetSlow();
    await _toggle();
  }

  static const _gap = SizedBox(height: 16);

  Widget _small(BuildContext context, String text) => Padding(
        padding: const EdgeInsets.fromLTRB(16, 8, 16, 0),
        child: Text(text, key: const ValueKey('voice-text-speed'), style: ts(11.5, color: context.tk.muted)),
      );

  /// What the speed test measured; nothing before the first one.
  List<Widget> _speed(BuildContext context) {
    final (full, live) = (prefs.voiceTextFull, prefs.voiceTextLive);
    if (full == null || live == null) return const [];
    String times(double v) => v.toStringAsFixed(v < 10 ? 1 : 0);
    return [_small(context, context.t('mobile.asr.speed', args: {'full': times(full), 'live': times(live)}))];
  }

  /// The phone cannot do it: why, and what is left to do about it.
  List<Widget> _unable(BuildContext context) {
    final lacks = voiceText.lacks;
    return [
      NoticeBox(icon: 'info', text: context.t('mobile.asr.slowPhone')),
      if (lacks != null) _small(context, lacks) else ..._speed(context),
      if (lacks == null) ...[
        _gap,
        Btn(key: const ValueKey('voice-text-retry'), label: context.t('profile.cameraRetry'), kind: BtnKind.soft, onPressed: () => unawaited(_tryAgain())),
      ],
      ..._onPhone(context),
    ];
  }

  /// The languages on the phone, each with a button that deletes it.
  List<Widget> _onPhone(BuildContext context) {
    final t = context.tk;
    final packs = voiceText.installed.toList();
    if (packs.isEmpty) return const [];
    final used = packs.fold(0, (sum, p) => sum + p.onDisk);
    return [
      _gap,
      Eyebrow('${context.t('mobile.asr.onPhone')} · ${formatBytes(used, context.lang)}'),
      const SizedBox(height: 8),
      ListCard(children: [
        for (final p in packs)
          ListRow(
            key: ValueKey('installed-${p.id}'),
            iconWidget: AppIcon('check', size: 18, color: t.accent),
            title: [for (final l in p.langs) l.name].join(', '),
            sub: formatBytes(p.onDisk, context.lang),
            trailing: Row(mainAxisSize: MainAxisSize.min, children: [
              if (p.langs.any((l) => l.code == voiceText.lang)) Shrinking(child: SoftBadge(context.t('mobile.asr.isDefault'))),
              IconBtn(
                'trash',
                iconSize: 18,
                color: t.muted,
                tooltip: context.t('mobile.asr.remove', args: {'name': [for (final l in p.langs) l.name].join(', ')}),
                onPressed: voiceText.busy ? null : () => unawaited(_delete(p)),
              ),
            ]),
          ),
      ]),
    ];
  }

  List<Widget> _content(BuildContext context) {
    final t = context.tk;
    final on = prefs.voiceText;
    final busy = voiceText.busy;
    final others = _all ? voiceText.others : suggestedLanguages();
    return [
      NoticeBox(icon: 'smartphone', text: context.t('mobile.asr.intro')),
      _gap,
      ListCard(children: [
        ToggleRow(
          key: const ValueKey('voice-text-on'),
          icon: 'transcript',
          label: context.t('mobile.asr.on'),
          sub: context.t(voiceText.testing ? 'mobile.asr.checking' : 'mobile.asr.onHint'),
          on: on,
          onToggle: busy ? null : () => unawaited(_toggle()),
        ),
      ]),
      ..._speed(context),
      if (on) ...[
        _gap,
        ListCard(children: [
          ToggleRow(
            label: context.t('mobile.asr.auto'),
            sub: context.t('mobile.asr.autoHint'),
            on: prefs.voiceTextAuto,
            onToggle: () => voiceText.setPrefs((p) => p.copyWith(voiceTextAuto: !p.voiceTextAuto)),
          ),
          if (voiceText.noDictation)
            ListRow(
              key: const ValueKey('no-dictation'),
              title: context.t('mobile.asr.dictation'),
              sub: context.t('mobile.asr.noDictation'),
              trailing: Shrinking(child: Text(context.t('profile.cameraRetry'), style: ts(13.5, weight: 600, color: busy ? t.faint : t.accentText))),
              chevron: false,
              onTap: busy ? null : () => unawaited(voiceText.retryDictation()),
            )
          else
            ToggleRow(
              label: context.t('mobile.asr.dictation'),
              sub: context.t('mobile.asr.dictationHint'),
              on: prefs.voiceTextDictation,
              onToggle: () => voiceText.setPrefs((p) => p.copyWith(voiceTextDictation: !p.voiceTextDictation)),
            ),
          ListRow(
            title: context.t('mobile.asr.lang'),
            sub: context.t('mobile.asr.langHint'),
            trailing: Shrinking(
              child: Row(mainAxisSize: MainAxisSize.min, children: [
                Text(voiceText.nameOf(voiceText.lang), style: ts(13.5, weight: 600, color: t.accentText)),
                AppIcon('chevron', size: 17, color: t.faint),
              ]),
            ),
            onTap: () async {
              final code = await pickSpokenLanguage(context, selected: voiceText.lang);
              if (code != null) voiceText.setLang(code);
            },
          ),
        ]),
      ],
      ..._onPhone(context),
      _gap,
      Eyebrow(context.t('mobile.asr.others')),
      const SizedBox(height: 8),
      ListCard(children: [
        for (final l in others) DownloadRow(lang: l),
        if (!_all && voiceText.others.length > others.length)
          ListRow(title: context.t('mobile.asr.all'), titleColor: t.accentText, onTap: () => setState(() => _all = true)),
      ]),
      _gap,
      ListCard(children: [
        ToggleRow(
          label: context.t('mobile.asr.wifi'),
          sub: context.t('mobile.asr.wifiHint'),
          on: prefs.voiceTextWifiOnly,
          onToggle: () => voiceText.setPrefs((p) => p.copyWith(voiceTextWifiOnly: !p.voiceTextWifiOnly)),
        ),
        ListRow(title: context.t('mobile.asr.licences'), onTap: () => showLicences(context)),
      ]),
    ];
  }
}
