// Android: apps with accessibility access that can read what Dialog shows (rules in
// state/accessibility_access.dart). Two places say so, and neither ever blocks the app:
// - a card on the Privacy page, while there is any such app, with a button to the system's
//   accessibility settings (AccessibilityAppsCard);
// - a notice once per app, the first time it is seen while the app is open and unlocked
//   (AccessibilityNotices, around the home screen); the app is then remembered in the prefs.
// Plainly worded: such an app may well be a screen reader the user relies on.

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../app/globals.dart';
import '../../l10n/i18n.dart';
import '../../services/accessibility_access.dart';
import '../../state/accessibility_access.dart';
import '../../state/prefs.dart';
import '../../state/store.dart';
import '../../theme/app_theme.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/ui.dart';

String _body(BuildContext context, List<AccessibilityApp> apps) => context.t('mobile.accessibilityApps.body', args: {'apps': apps.map((a) => a.label).join(', ')});

/// The card on the Privacy page: shown only while some app can read the screen. Read again when
/// the app comes back (the user may have turned an app's access off in the system settings)
/// and when screen security is switched.
class AccessibilityAppsCard extends ConsumerStatefulWidget {
  const AccessibilityAppsCard({super.key});

  @override
  ConsumerState<AccessibilityAppsCard> createState() => _AccessibilityAppsCardState();
}

class _AccessibilityAppsCardState extends ConsumerState<AccessibilityAppsCard> with WidgetsBindingObserver {
  List<AccessibilityApp> _apps = const [];

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    unawaited(_read());
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    super.dispose();
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (state == AppLifecycleState.resumed) unawaited(_read());
  }

  Future<void> _read() async {
    if (!AccessibilityAccess.supported) return;
    final apps = await AccessibilityAccess.readers(protectionOn: prefs.screenSecurity);
    if (mounted) setState(() => _apps = apps);
  }

  @override
  Widget build(BuildContext context) {
    ref.listen(prefsProvider.select((p) => p.screenSecurity), (_, _) => unawaited(_read()));
    if (_apps.isEmpty) return const SizedBox.shrink();
    final t = context.tk;
    // Spaced from what follows by itself: when there is nothing to say it takes no room at all.
    return Padding(
      padding: const EdgeInsets.only(bottom: 16),
      child: Container(
        padding: const EdgeInsets.all(14),
        decoration: BoxDecoration(
          color: t.pane,
          borderRadius: BorderRadius.circular(14),
          border: Border.all(color: t.line),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                AppIcon('eye', size: 20, color: t.accent),
                const SizedBox(width: 10),
                Expanded(
                  child: Text(context.t('mobile.accessibilityApps.title'), style: ts(14.5, weight: 700, color: t.ink, height: 1.35)),
                ),
              ],
            ),
            const SizedBox(height: 6),
            Text(_body(context, _apps), style: ts(13, color: t.muted, height: 1.45)),
            const SizedBox(height: 10),
            Align(
              alignment: AlignmentDirectional.centerStart,
              child: Btn(label: context.t('mobile.accessibilityApps.open'), kind: BtnKind.secondary, height: 40, expand: false, onPressed: () => unawaited(AccessibilityAccess.openSettings())),
            ),
          ],
        ),
      ),
    );
  }
}

/// Around the home screen: tells once about each app that can read the screen, when it is first
/// seen while the app is in the foreground and unlocked (at start, on unlock, on coming back,
/// when screen security is switched off).
class AccessibilityNotices extends ConsumerStatefulWidget {
  const AccessibilityNotices({super.key, required this.child});
  final Widget child;

  @override
  ConsumerState<AccessibilityNotices> createState() => _AccessibilityNoticesState();
}

class _AccessibilityNoticesState extends ConsumerState<AccessibilityNotices> with WidgetsBindingObserver {
  bool _checking = false;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    WidgetsBinding.instance.addPostFrameCallback((_) => unawaited(_check()));
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    super.dispose();
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (state == AppLifecycleState.resumed) unawaited(_check());
  }

  Future<void> _check() async {
    if (!AccessibilityAccess.supported || _checking) return;
    _checking = true;
    try {
      final reading = await AccessibilityAccess.readers(protectionOn: prefs.screenSecurity);
      final fresh = accessibilityAppsToAnnounce(reading, prefs.accessibilityAnnounced);
      if (fresh.isEmpty || !mounted) return;
      if (ref.read(storeProvider).locked) return;
      if (WidgetsBinding.instance.lifecycleState != AppLifecycleState.resumed) return;
      // Remembered before showing: a notice that is dismissed or interrupted is not repeated.
      prefsNotifier.update((x) => x.copyWith(accessibilityAnnounced: {...x.accessibilityAnnounced, for (final a in fresh) a.package}));
      final open = await showAppDialog<bool>(
        context,
        title: context.t('mobile.accessibilityApps.title'),
        builder: (ctx) => Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Text(_body(ctx, fresh), style: ts(14, color: ctx.tk.muted, height: 1.45)),
            const SizedBox(height: 18),
            DialogActions(
              children: [
                Btn(label: ctx.t('common.ok'), kind: BtnKind.secondary, height: 42, expand: false, onPressed: () => Navigator.of(ctx).pop(false)),
                Btn(label: ctx.t('mobile.accessibilityApps.open'), kind: BtnKind.primary, height: 42, expand: false, onPressed: () => Navigator.of(ctx).pop(true)),
              ],
            ),
          ],
        ),
      );
      if (open == true) await AccessibilityAccess.openSettings();
    } finally {
      _checking = false;
    }
  }

  @override
  Widget build(BuildContext context) {
    ref.listen(storeProvider.select((s) => s.locked), (_, locked) {
      if (!locked) unawaited(_check());
    });
    ref.listen(prefsProvider.select((p) => p.screenSecurity), (_, _) => unawaited(_check()));
    return widget.child;
  }
}
