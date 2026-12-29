// Settings menu (tab of the phone layout): profile row, sections, switch account, log out.

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../app/globals.dart';
import '../../app/nav.dart';
import '../../l10n/i18n.dart';
import '../../state/profiles.dart';
import '../../state/actions.dart' show lockNow;
import '../../state/prefs.dart';
import '../../state/store.dart';
import '../../theme/app_theme.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/official_badge.dart';
import '../../widgets/ui.dart';
import '../chats/qr_sheet.dart';
import '../../services/user_links.dart';
import 'invite_friends.dart';
import 'logout.dart';

const kSettingsSections = <(String key, String icon)>[
  ('account', 'key'),
  ('privacy', 'lock'),
  ('notifications', 'bell'),
  ('devices', 'devices'),
  ('general', 'gear'),
  ('bots', 'bot'),
];

/// What the "general" row of the menu opens (SettingsGeneralPage): the sections about how the
/// app looks and behaves rather than about the account.
const kGeneralSections = <(String key, String icon)>[
  ('chats', 'chat'),
  ('appearance', 'palette'),
  ('language', 'lang'),
  ('proxy', 'server'),
  ('about', 'info'),
];

/// Title of a row of the menu; the "general" row carries the name of the settings themselves.
String settingsSectionTitle(BuildContext context, String key) => context.t(key == 'general' ? 'settings.title' : 'settings.$key.title');

/// One section of the menu: icon tile, title and a one-line hint.
class _SectionRow extends StatelessWidget {
  const _SectionRow({required this.section, required this.icon, required this.hint});
  final String section;
  final String icon;
  final String hint;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return Padding(
      padding: EdgeInsets.symmetric(horizontal: t.rowMx),
      child: Tap(
        onTap: () => openSettingsSection(section),
        radius: BorderRadius.circular(t.rowRadius),
        padding: EdgeInsets.symmetric(horizontal: t.rowPx, vertical: 11),
        child: Row(children: [
          Container(
            width: 38,
            height: 38,
            decoration: BoxDecoration(color: t.sunk, borderRadius: BorderRadius.circular(11)),
            child: Center(child: AppIcon(icon, size: 19, color: t.accentText)),
          ),
          const SizedBox(width: 14),
          Expanded(
            child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
              Text(settingsSectionTitle(context, section), style: ts(15, weight: 600, color: t.ink)),
              Text(hint, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(12.5, color: t.muted)),
            ]),
          ),
        ]),
      ),
    );
  }
}

/// The "general" page: conversations, appearance, language, the proxy and "about", each opening
/// its own section.
class SettingsGeneralPage extends StatelessWidget {
  const SettingsGeneralPage({super.key});

  @override
  Widget build(BuildContext context) {
    final language = kLanguages.firstWhere((l) => l.code == context.lang, orElse: () => kLanguages.first).label;
    return PaneScaffold(
      header: PaneHeader(title: context.t('settings.title')),
      body: ListView(padding: const EdgeInsets.symmetric(vertical: 12), children: [
        for (final (key, icon) in kGeneralSections)
          _SectionRow(
            section: key,
            icon: icon,
            hint: switch (key) {
              'language' => language,
              'about' => context.t('settings.about.version', args: {'version': kAppVersion}),
              _ => context.t('settings.$key.hint'),
            },
          ),
      ]),
    );
  }
}

/// Number of linked devices (for the "N active sessions" hint).
final deviceCountProvider = FutureProvider<int?>((ref) async {
  ref.watch(storeProvider.select((s) => s.devicesVersion));
  ref.watch(storeProvider.select((s) => s.appState?.account?.accountId));
  try {
    return (await backend.listDevices()).length;
  } catch (_) {
    return null;
  }
});

class SettingsMenu extends ConsumerWidget {
  const SettingsMenu({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final t = context.tk;
    final profile = ref.watch(storeProvider.select((s) => s.profile));
    final devices = ref.watch(deviceCountProvider).value;
    String hint(String key) {
      if (key == 'devices' && devices != null) return context.t('settings.devices.sessions', count: devices);
      // The first three names say enough; all five do not fit on the line.
      if (key == 'general') return [for (final (k, _) in kGeneralSections.take(3)) context.t('settings.$k.title')].join(', ');
      return context.t('settings.$key.hint');
    }

    Widget row({required Widget leading, required Widget body, VoidCallback? onTap, Widget? trailing, double vertical = 11}) => Padding(
          padding: EdgeInsets.symmetric(horizontal: t.rowMx),
          child: Tap(
            onTap: onTap,
            radius: BorderRadius.circular(t.rowRadius),
            padding: EdgeInsets.symmetric(horizontal: t.rowPx, vertical: vertical),
            child: Row(children: [leading, const SizedBox(width: 14), Expanded(child: body), ?trailing]),
          ),
        );

    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Padding(
        padding: const EdgeInsets.fromLTRB(20, 18, 20, 12),
        child: Text(context.t('settings.title'), style: ts(25, weight: 750, color: t.ink, letterSpacing: -.6)),
      ),
      Expanded(
        child: ListView(padding: const EdgeInsets.only(bottom: 12), children: [
          row(
            vertical: 14,
            onTap: () => openSettingsSection('profile'),
            leading: Avatar(name: (profile?.name.isNotEmpty ?? false) ? profile!.name : '?', path: profile?.avatarPath, seed: 'me', size: 58),
            body: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
              Row(children: [
                Flexible(
                  child: Text(
                    (profile?.name.isNotEmpty ?? false) ? profile!.name : context.t('settings.profile.noName'),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: ts(17, weight: 700, color: t.ink),
                  ),
                ),
                OfficialBadge(profile?.official, size: 17),
              ]),
              Text(
                (profile?.about.isNotEmpty ?? false) ? profile!.about : context.t('settings.profile.aboutPlaceholder'),
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: ts(13.5, color: t.muted),
              ),
            ]),
            trailing: Padding(
              padding: const EdgeInsetsDirectional.only(start: 12),
              child: IconBtn('qr', size: 44, iconSize: 21, color: t.accentText, bg: t.sunk, tooltip: context.t('qr.myCode'), onPressed: () => unawaited(showQrSheet(context))),
            ),
          ),
          const SizedBox(height: 8),
          for (final (key, icon) in kSettingsSections) _SectionRow(section: key, icon: icon, hint: hint(key)),
          // Our link names an account of the official server only (services/user_links.dart).
          if (userLinksAvailable)
            row(
              onTap: () => showInviteFriends(context),
              leading: Container(
                width: 38,
                height: 38,
                decoration: BoxDecoration(color: t.sunk, borderRadius: BorderRadius.circular(11)),
                child: Center(child: AppIcon('share', size: 19, color: t.accentText)),
              ),
              body: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                Text(context.t('mobile.inviteFriends.title'), style: ts(15, weight: 600, color: t.ink)),
                Text(context.t('mobile.inviteFriends.rowHint'), maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(12.5, color: t.muted)),
              ]),
            ),
          const SizedBox(height: 8),
          // Only with the app lock on for this account.
          if (ref.watch(prefsProvider.select((p) => p.lockedAccounts)).contains(ref.watch(storeProvider.select((s) => s.appState?.account?.accountId))))
            row(
              onTap: lockNow,
              leading: Container(
                width: 38,
                height: 38,
                decoration: BoxDecoration(color: t.sunk, borderRadius: BorderRadius.circular(11)),
                child: Center(child: AppIcon('lock', size: 19, color: t.accentText)),
              ),
              body: Text(context.t('mobile.lockNow'), style: ts(15, weight: 600, color: t.ink)),
            ),
          // Keeps this account on the phone (locked, still logged in) and opens the start screen.
          row(
            onTap: () => switchAccount(),
            leading: Container(
              width: 38,
              height: 38,
              decoration: BoxDecoration(color: t.sunk, borderRadius: BorderRadius.circular(11)),
              child: Center(child: AppIcon('users', size: 19, color: t.accentText)),
            ),
            body: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
              Text(context.t('profiles.switch'), style: ts(15, weight: 600, color: t.ink)),
              Text(context.t('profiles.switchHint'), maxLines: 2, overflow: TextOverflow.ellipsis, style: ts(12.5, color: t.muted)),
            ]),
          ),
          row(
            onTap: () => confirmLogout(context),
            leading: SizedBox(width: 38, height: 38, child: Center(child: AppIcon('logout', size: 19, color: t.danger))),
            body: Text(context.t('mobile.profiles.remove'), style: ts(15, weight: 600, color: t.danger)),
          ),
        ]),
      ),
    ]);
  }
}
