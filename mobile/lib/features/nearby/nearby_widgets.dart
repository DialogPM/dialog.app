// What the screens show of the messages over Bluetooth (state/nearby.dart): the notice and the
// section label of the chat list, the mark on an avatar, the strip in a conversation, and the
// sheet with the options (opened from the list and from Settings > Privacy).

import 'dart:async';

import 'package:flutter/material.dart';

import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../state/actions.dart';
import '../../state/nearby.dart';
import '../../theme/app_theme.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/toast.dart';
import '../../widgets/ui.dart';

String nearbyVisibilityLabel(BuildContext context, NearbyVisibility v) =>
    context.t(v == NearbyVisibility.contacts ? 'mobile.nearby.contacts' : 'mobile.nearby.nobody');

/// Why the phone did not let us use Bluetooth. Before Android 12 what was refused is the location.
String _deniedText(BuildContext context) => context.t(nearbyState.value.scanNeedsLocation ? 'mobile.nearby.locationHint' : 'mobile.nearby.denied');

/// "Turn on Bluetooth": the system's question where there is one, otherwise where to do it.
/// What went wrong goes to [say] (a toast is not visible behind a sheet).
Future<void> turnOnBluetooth(BuildContext context, {void Function(String text)? say}) async {
  final glue = nearby;
  if (glue == null) return;
  final unauthorized = nearbyState.value.power == 'unauthorized';
  if (!unauthorized && !glue.radio.canEnable) {
    await showAppDialog<void>(
      context,
      title: context.t('mobile.nearby.turnOn'),
      builder: (ctx) => Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Text(ctx.t('mobile.nearby.turnOnIos'), style: ts(14, color: ctx.tk.muted, height: 1.45)),
        const SizedBox(height: 18),
        DialogActions(children: [Btn(label: ctx.t('common.ok'), height: 42, expand: false, onPressed: () => Navigator.of(ctx).pop())]),
      ]),
    );
    return;
  }
  final ok = await glue.enableBluetooth();
  if (ok || !unauthorized || !context.mounted) return;
  final text = _deniedText(context);
  say == null ? showToast(text, error: true) : say(text);
}

/// Under the filters of the chat list while there is no internet and the feature is on.
class NearbyNotice extends StatelessWidget {
  const NearbyNotice({super.key});

  @override
  Widget build(BuildContext context) => ValueListenableBuilder<NearbyState>(
        valueListenable: nearbyState,
        builder: (context, s, _) {
          if (!s.shown) return const SizedBox.shrink();
          final t = context.tk;
          final off = s.bluetoothOff;
          final fg = off ? t.sysFg : t.accentText;
          return Padding(
            padding: const EdgeInsets.fromLTRB(16, 0, 16, 8),
            child: Container(
              key: const ValueKey('nearby-notice'),
              padding: const EdgeInsets.fromLTRB(14, 10, 14, 10),
              decoration: BoxDecoration(color: off ? t.sysBg : t.accentSoft, borderRadius: BorderRadius.circular(t.rCard)),
              child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
                Padding(padding: const EdgeInsets.only(top: 1), child: AppIcon(off ? 'wifioff' : 'bluetooth', size: 16, color: fg)),
                const SizedBox(width: 10),
                Expanded(
                  child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                    Text(context.t(off ? 'mobile.nearby.offTitle' : 'mobile.nearby.noticeTitle'), style: ts(13, weight: 650, color: fg)),
                    const SizedBox(height: 2),
                    Text(
                      context.t(off
                          ? 'mobile.nearby.offText'
                          : s.locationOff
                              ? 'mobile.nearby.locationHint'
                              : 'mobile.nearby.noticeText'),
                      style: ts(12.5, color: fg, height: 1.4),
                    ),
                    if (off) LinkBtn(label: context.t('mobile.nearby.turnOn'), color: fg, fontSize: 13, weight: 700, onPressed: () => unawaited(turnOnBluetooth(context))),
                  ]),
                ),
                if (!off) ...[
                  const SizedBox(width: 10),
                  LinkBtn(label: context.t('mobile.nearby.details'), color: fg, fontSize: 13, weight: 700, onPressed: () => unawaited(showNearbySheet(context))),
                ],
              ]),
            ),
          );
        },
      );
}

/// "Nearby · N" over the chats whose contact is near; the pill says who can see us.
class NearbyLabel extends StatelessWidget {
  const NearbyLabel({super.key, required this.count});
  final int count;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return Padding(
      padding: const EdgeInsets.fromLTRB(20, 8, 16, 6),
      child: Row(children: [
        AppIcon('bluetooth', size: 14, color: t.accentText),
        const SizedBox(width: 6),
        Text('${context.t('mobile.nearby.near')} · $count'.toUpperCase(), style: ts(12, weight: 600, color: t.accentText, letterSpacing: .72)),
        const SizedBox(width: 12),
        Expanded(
          child: Align(
            alignment: AlignmentDirectional.centerEnd,
            child: Tap(
              key: const ValueKey('nearby-visibility'),
              onTap: () => unawaited(showNearbySheet(context)),
              color: t.sunk,
              radius: BorderRadius.circular(999),
              padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 4),
              child: Row(mainAxisSize: MainAxisSize.min, children: [
                AppIcon('eye', size: 13, color: t.muted),
                const SizedBox(width: 5),
                Flexible(
                  child: Text(
                    nearbyVisibilityLabel(context, nearbyState.value.settings.visibility),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: ts(12, weight: 600, color: t.muted),
                  ),
                ),
              ]),
            ),
          ),
        ),
      ]),
    );
  }
}

/// On the avatar of a contact who is near.
class NearbyMark extends StatelessWidget {
  const NearbyMark({super.key});

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return Semantics(
      label: context.t('mobile.nearby.status'),
      child: Container(
        width: 20,
        height: 20,
        decoration: BoxDecoration(color: t.accent, shape: BoxShape.circle, border: Border.all(color: t.pane, width: 2)),
        child: Center(child: AppIcon('bluetooth', size: 11, color: t.onAccent)),
      ),
    );
  }
}

/// Under the header of a conversation whose messages go from phone to phone.
class NearbyStrip extends StatelessWidget {
  const NearbyStrip({super.key});

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return Container(
      width: double.infinity,
      color: t.accentSoft,
      padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 6),
      child: Row(mainAxisAlignment: MainAxisAlignment.center, children: [
        AppIcon('bluetooth', size: 13, color: t.accentText),
        const SizedBox(width: 6),
        Flexible(child: Text(context.t('mobile.nearby.strip'), textAlign: TextAlign.center, style: ts(12.5, weight: 600, color: t.accentText))),
      ]),
    );
  }
}

Future<void> showNearbySheet(BuildContext context) => showModalBottomSheet<void>(
      context: context,
      useSafeArea: true,
      isScrollControlled: true,
      builder: (ctx) => SafeArea(
        top: false,
        child: ConstrainedBox(
          constraints: BoxConstraints(maxHeight: MediaQuery.of(ctx).size.height * .85),
          child: const SingleChildScrollView(child: NearbySheet()),
        ),
      ),
    );

class NearbySheet extends StatefulWidget {
  const NearbySheet({super.key});

  @override
  State<NearbySheet> createState() => _NearbySheetState();
}

class _NearbySheetState extends State<NearbySheet> {
  /// What the switch shows while the change is being made.
  bool? _switching;

  /// Why the switch went back, or Bluetooth stayed off.
  String? _problem;

  Future<void> _toggle(bool on) async {
    final glue = nearby;
    if (glue == null || _switching != null) return;
    setState(() {
      _switching = on;
      _problem = null;
    });
    final res = await attempt(() async {
      if (on) return glue.turnOn();
      await glue.turnOff();
      return NearbyTurnedOn.yes;
    });
    if (!mounted) return;
    setState(() {
      _switching = null;
      _problem = switch (res) {
        NearbyTurnedOn.refused => _deniedText(context),
        NearbyTurnedOn.unsupported => context.t('mobile.nearby.unsupported'),
        _ => null,
      };
    });
  }

  Future<void> _turnOnBluetooth() async {
    setState(() => _problem = null);
    await turnOnBluetooth(context, say: (text) {
      if (mounted) setState(() => _problem = text);
    });
  }

  Widget _choice(NearbyVisibility v, String hint, NearbySettings s) {
    final t = context.tk;
    final on = s.visibility == v;
    return Semantics(
      inMutuallyExclusiveGroup: true,
      checked: on,
      enabled: s.enabled,
      child: Tap(
        key: ValueKey('nearby-${v.name}'),
        onTap: !s.enabled || on ? null : () => unawaited(attempt(() async => nearby?.setVisibility(v))),
        padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 12),
        child: Opacity(
          opacity: s.enabled ? 1 : .5,
          child: Row(children: [
            RadioDot(on: on),
            const SizedBox(width: 12),
            Expanded(
              child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                Text(nearbyVisibilityLabel(context, v), style: ts(14.5, weight: 600, color: t.ink)),
                const SizedBox(height: 2),
                Text(context.t(hint), style: ts(12.5, color: t.muted, height: 1.4)),
              ]),
            ),
          ]),
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) => ValueListenableBuilder<NearbyState>(
        valueListenable: nearbyState,
        builder: (context, s, _) {
          final t = context.tk;
          final settings = s.settings;
          final on = _switching ?? settings.enabled;
          return Padding(
            padding: const EdgeInsets.fromLTRB(16, 10, 16, 16),
            child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, mainAxisSize: MainAxisSize.min, children: [
              Center(
                child: Container(
                  width: 40,
                  height: 4,
                  margin: const EdgeInsets.only(bottom: 14),
                  decoration: BoxDecoration(color: t.line, borderRadius: BorderRadius.circular(2)),
                ),
              ),
              Row(children: [
                AppIcon('bluetooth', size: 20, color: t.accentText),
                const SizedBox(width: 10),
                Expanded(child: Text(context.t('mobile.nearby.title'), style: ts(18, weight: 700, color: t.ink))),
              ]),
              const SizedBox(height: 14),
              ListCard(children: [
                ToggleRow(
                  key: const ValueKey('nearby-switch'),
                  padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 15),
                  label: context.t('mobile.nearby.switch'),
                  sub: context.t('mobile.nearby.switchHint'),
                  on: on,
                  onToggle: () => unawaited(_toggle(!on)),
                ),
              ]),
              if (_problem != null) ...[
                const SizedBox(height: 10),
                NoticeBox(key: const ValueKey('nearby-problem'), text: _problem!, icon: 'alert', tone: 'warn'),
              ] else if (settings.enabled && s.bluetoothOff) ...[
                const SizedBox(height: 10),
                Btn(label: context.t('mobile.nearby.turnOn'), icon: 'bluetooth', kind: BtnKind.soft, height: 44, onPressed: () => unawaited(_turnOnBluetooth())),
              ] else if (settings.enabled && s.locationOff) ...[
                const SizedBox(height: 10),
                NoticeBox(text: context.t('mobile.nearby.locationHint'), icon: 'mappin', tone: 'warn'),
              ],
              const SizedBox(height: 18),
              Padding(padding: const EdgeInsets.only(left: 4, bottom: 8), child: Eyebrow(context.t('mobile.nearby.who'))),
              ListCard(children: [
                _choice(NearbyVisibility.contacts, 'mobile.nearby.contactsHint', settings),
                _choice(NearbyVisibility.nobody, 'mobile.nearby.nobodyHint', settings),
              ]),
              const SizedBox(height: 14),
              NoticeBox(text: context.t('mobile.nearby.note'), icon: 'info'),
            ]),
          );
        },
      );
}

/// Settings > Privacy. Absent where the phone or the core does not know the feature.
class NearbyCard extends StatelessWidget {
  const NearbyCard({super.key});

  @override
  Widget build(BuildContext context) => ValueListenableBuilder<NearbyState>(
        valueListenable: nearbyState,
        builder: (context, s, _) {
          if (!s.available) return const SizedBox.shrink();
          return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            Padding(padding: const EdgeInsets.only(left: 4, bottom: 8), child: Eyebrow(context.t('mobile.nearby.title'))),
            ListCard(children: [
              ListRow(
                icon: 'bluetooth',
                title: context.t('mobile.nearby.switch'),
                sub: s.settings.enabled ? '${context.t('mobile.nearby.who')}: ${nearbyVisibilityLabel(context, s.settings.visibility)}' : context.t('mobile.nearby.switchHint'),
                onTap: () => unawaited(showNearbySheet(context)),
              ),
            ]),
          ]);
        },
      );
}
