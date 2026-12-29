// Settings menu (tab of the phone layout): profile row, sections, switch account, log out.

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../app/globals.dart';
import '../../app/nav.dart';
import '../../core/backend.dart' show parseError;
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../state/notices.dart';
import '../../state/profiles.dart';
import '../../state/actions.dart' show lockNow;
import '../../state/prefs.dart';
import '../../state/store.dart';
import '../../theme/app_theme.dart';
import '../../widgets/app_icon.dart';
import '../../state/actions.dart' show errorText;
import '../../widgets/dialogs.dart';
import '../../widgets/official_badge.dart';
import '../../widgets/toast.dart';
import '../../widgets/ui.dart';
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
            trailing: AppIcon('chevron', size: 18, color: t.faint),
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
          // Notices from the server operator (also on the chat list bell); none on an older core.
          ValueListenableBuilder<NoticesState>(
            valueListenable: noticesState,
            builder: (context, s, _) => !s.supported
                ? const SizedBox.shrink()
                : row(
                    onTap: openNotices,
                    leading: Container(
                      width: 38,
                      height: 38,
                      decoration: BoxDecoration(color: t.sunk, borderRadius: BorderRadius.circular(11)),
                      child: Center(child: AppIcon('server', size: 19, color: t.accentText)),
                    ),
                    body: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                      Text(context.t('mobile.notices.title'), style: ts(15, weight: 600, color: t.ink)),
                      Text(context.t('mobile.notices.menuHint'), maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(12.5, color: t.muted)),
                    ]),
                    trailing: s.unread > 0 ? SoftBadge(context.t('mobile.notices.new')) : null,
                  ),
          ),
          const SizedBox(height: 8),
          const _QuickAccounts(),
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

/// The other accounts on this phone, one tap away: an account opened with its password since
/// the app started switches at once, the others ask for the password first.
class _QuickAccounts extends StatefulWidget {
  const _QuickAccounts();

  @override
  State<_QuickAccounts> createState() => _QuickAccountsState();
}

class _QuickAccountsState extends State<_QuickAccounts> {
  List<ProfileCard> _others = const [];

  @override
  void initState() {
    super.initState();
    backend.listProfiles().then((list) {
      if (mounted) setState(() => _others = list.where((p) => !p.active).toList());
    }, onError: (_) {});
  }

  Future<void> _switch(ProfileCard p) async {
    if (await quickSwitch(p) || !mounted) return;
    if (p.autoUnlock && (await openProfileAuto(p) || !mounted)) return;
    final name = profileName(p, context.t('profiles.account'));
    final pw = TextEditingController();
    await showAppDialog<void>(context, title: context.t('profiles.passwordFor', args: {'name': name}), builder: (ctx) {
      String? error;
      var busy = false;
      return StatefulBuilder(builder: (ctx, setState) {
        Future<void> submit() async {
          if (pw.text.isEmpty || busy) return;
          setState(() {
            busy = true;
            error = null;
          });
          try {
            if (ctx.mounted) Navigator.of(ctx).pop();
            await openProfile(p.id, pw.text);
          } catch (e) {
            showToast(parseError(e).code == 'invalid_password' ? tr('dataLock.wrongPassword') : errorText(e), error: true);
          }
        }

        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          AppField(controller: pw, label: ctx.t('password.label'), password: true, error: error, autofocus: true, onSubmitted: (_) => submit(), onChanged: (_) => setState(() {})),
          const SizedBox(height: 14),
          Btn(label: ctx.t('profiles.open'), busy: busy, onPressed: pw.text.isEmpty ? null : submit),
        ]);
      });
    });
    pw.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return Column(children: [
      for (final p in _others)
        Padding(
          padding: EdgeInsets.symmetric(horizontal: t.rowMx),
          child: Tap(
            onTap: () => _switch(p),
            radius: BorderRadius.circular(t.rowRadius),
            padding: EdgeInsets.symmetric(horizontal: t.rowPx, vertical: 9),
            child: Row(children: [
              Avatar(name: profileName(p, context.t('profiles.account')), seed: p.id, size: 38),
              const SizedBox(width: 14),
              Expanded(
                child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                  Text(profileName(p, context.t('profiles.account')), maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(15, weight: 600, color: t.ink)),
                  Text(context.t(p.unlocked ? 'profiles.unlockedHint' : 'profiles.lockedHint'), maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(12.5, color: t.muted)),
                ]),
              ),
              if (!p.unlocked) AppIcon('lock', size: 15, color: t.faint),
            ]),
          ),
        ),
    ]);
  }
}
