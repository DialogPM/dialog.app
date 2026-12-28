// Settings → Notifications → "Why am I not getting messages?": checks what on this phone and in
// the app can hold back messages and calls (state/delivery_findings.dart), and leads to the
// setting that changes it. Nothing is sent to the server.

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../app/globals.dart';
import '../../l10n/i18n.dart';
import '../../services/battery.dart';
import '../../services/delivery_check.dart';
import '../../services/keep_alive.dart';
import '../../services/notifications.dart';
import '../../services/push.dart';
import '../../state/actions.dart';
import '../../state/delivery_findings.dart';
import '../../state/dnd.dart';
import '../../state/notification_profiles.dart';
import '../../state/prefs.dart';
import '../../state/store.dart';
import '../../theme/app_theme.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/ui.dart';

class DeliveryPage extends ConsumerStatefulWidget {
  const DeliveryPage({super.key, this.read});

  /// Reads the phone's settings (tests).
  final Future<DeliverySystem> Function()? read;

  @override
  ConsumerState<DeliveryPage> createState() => _DeliveryPageState();
}

class _DeliveryPageState extends ConsumerState<DeliveryPage> with WidgetsBindingObserver {
  DeliverySystem? _system;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    unawaited(_check());
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    super.dispose();
  }

  // Back from the system settings: something may have changed there.
  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (state == AppLifecycleState.resumed) unawaited(_check());
  }

  Future<void> _check() async {
    final s = await (widget.read ?? DeliveryCheck.read)();
    if (mounted) setState(() => _system = s);
  }

  DeliveryPush get _push {
    if (StayConnected.needed) return DeliveryPush.noGoogle;
    if (!Push.instance.available) return DeliveryPush.unavailable;
    return Push.instance.registered ? DeliveryPush.ok : DeliveryPush.unregistered;
  }

  Future<void> _act(DeliveryAction a) async {
    switch (a) {
      case DeliveryAction.notifications:
        // Never asked before: the system's own question is enough.
        if (!await Notifications.instance.requestPermission()) await DeliveryCheck.open(DeliveryPageTarget.notifications);
      case DeliveryAction.battery:
        await BatteryOptimization.request();
      case DeliveryAction.showNotifications:
        prefsNotifier.update((p) => p.copyWith(notifications: true));
      case DeliveryAction.appDndOff:
        await attempt(() => setDnd(0));
      case DeliveryAction.profileOff:
        await attempt(() => setProfileActive(null, 0));
      case DeliveryAction.messagesChannel:
        await DeliveryCheck.open(DeliveryPageTarget.messagesChannel);
      case DeliveryAction.callsChannel:
        await DeliveryCheck.open(DeliveryPageTarget.callsChannel);
      case DeliveryAction.appInfo:
        await DeliveryCheck.open(DeliveryPageTarget.appInfo);
      case DeliveryAction.dataSaver:
        await DeliveryCheck.open(DeliveryPageTarget.dataSaver);
      case DeliveryAction.fullScreen:
        await DeliveryCheck.open(DeliveryPageTarget.fullScreen);
      case DeliveryAction.doNotDisturb:
        await DeliveryCheck.open(DeliveryPageTarget.doNotDisturb);
      case DeliveryAction.vendor:
        await DeliveryCheck.open(DeliveryPageTarget.vendor);
    }
    // A question answered over the app (no trip to the settings) also changes the answers.
    await _check();
  }

  static String _actionLabel(DeliveryAction a) => switch (a) {
        DeliveryAction.showNotifications => 'notifProfiles.turnOn',
        DeliveryAction.appDndOff || DeliveryAction.profileOff => 'notifProfiles.turnOff',
        _ => 'mobile.delivery.settings',
      };

  @override
  Widget build(BuildContext context) {
    final system = _system;
    return PaneScaffold(
      header: PaneHeader(title: context.t('mobile.delivery.title')),
      body: system == null
          ? const Center(child: Spinner())
          : ValueListenableBuilder(
              valueListenable: notificationProfiles,
              builder: (context, profiles, _) => _list(context, system, activeProfile(profiles)?.name),
            ),
    );
  }

  Widget _list(BuildContext context, DeliverySystem system, String? profile) {
    final p = ref.watch(prefsProvider);
    final connection = ref.watch(storeProvider.select((s) => s.connection));
    final muted = ref.watch(storeProvider.select((s) => s.conversations.values.where((c) => c.isMuted()).length));
    final findings = deliveryFindings(
      system,
      DeliveryApp(
        connection: connection,
        push: _push,
        showNotifications: p.notifications,
        dnd: p.dndUntil > DateTime.now().millisecondsSinceEpoch,
        profile: profile,
        mutedChats: muted,
      ),
    );
    final problems = findings.any((f) => f.status == DeliveryStatus.problem);
    return ListView(padding: const EdgeInsets.fromLTRB(18, 20, 18, 28), children: [
      Center(
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 620),
          child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            NoticeBox(
              tone: problems ? 'warn' : 'info',
              icon: problems ? 'alert' : 'okcircle',
              text: context.t(problems ? 'mobile.delivery.attention' : 'mobile.delivery.allOk'),
            ),
            for (final status in DeliveryStatus.values)
              if (findings.any((f) => f.status == status)) ...[
                const SizedBox(height: 16),
                ListCard(children: [for (final f in findings) if (f.status == status) _row(context, f)]),
              ],
            const SizedBox(height: 16),
            Align(
              alignment: AlignmentDirectional.centerStart,
              child: Btn(
                label: context.t('retention.checkNow'),
                icon: 'refresh',
                kind: BtnKind.secondary,
                expand: false,
                height: 46,
                onPressed: () => unawaited(_check()),
              ),
            ),
          ]),
        ),
      ),
    ]);
  }

  Widget _row(BuildContext context, DeliveryFinding f) {
    final t = context.tk;
    final (icon, color) = switch (f.status) {
      DeliveryStatus.problem => ('alert', t.danger),
      DeliveryStatus.note => ('info', t.muted),
      DeliveryStatus.ok => ('okcircle', t.accentText),
    };
    final action = f.action;
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 14),
      child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
        Padding(padding: const EdgeInsets.only(top: 1), child: AppIcon(icon, size: 19, color: color)),
        const SizedBox(width: 14),
        Expanded(
          child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
            Text(context.t(f.title, args: f.args), style: ts(14.5, weight: 600, color: t.ink)),
            const SizedBox(height: 2),
            Text(context.t(f.text, args: f.args), style: ts(12.5, color: t.muted, height: 1.4)),
            if (action != null) ...[
              const SizedBox(height: 10),
              ChipBtn(label: context.t(_actionLabel(action)), onPressed: () => unawaited(_act(action))),
            ],
          ]),
        ),
      ]),
    );
  }
}
