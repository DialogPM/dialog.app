// "Invite friends" (settings menu, new chat): an invitation text with our username link
// (services/user_links.dart) and its QR code. Only text and picture handed to the system's share
// sheet: no address book, no messages sent by the app, nothing uploaded. The link is made from the
// username, so without one the sheet leads to setting it.

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../l10n/i18n.dart';
import '../../services/user_links.dart';
import '../../state/store.dart';
import '../../theme/app_theme.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/link_qr.dart';
import '../../widgets/ui.dart';
import 'settings_pages.dart' show editUsername;

/// The invitation as it is shared.
String invitationText(String lang, String username) =>
    translate(lang, 'mobile.inviteFriends.text', args: {'link': userLink(username)});

Future<void> showInviteFriends(BuildContext context) =>
    showAppDialog<void>(context, title: context.t('mobile.inviteFriends.title'), builder: (_) => const InviteFriendsBody());

class InviteFriendsBody extends ConsumerWidget {
  const InviteFriendsBody({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final t = context.tk;
    final username = ref.watch(storeProvider.select((s) => s.details?.username));
    if (username == null) {
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Text(context.t('mobile.inviteFriends.needName'), style: ts(14, color: t.muted, height: 1.45)),
        const SizedBox(height: 16),
        Btn(label: context.t('mobile.usernameSet'), icon: 'user', height: 46, onPressed: () => unawaited(editUsername(context, null))),
      ]);
    }
    final text = invitationText(context.lang, username);
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Container(
        padding: const EdgeInsets.all(14),
        decoration: BoxDecoration(color: t.sunk, borderRadius: BorderRadius.circular(12)),
        child: Text(text, key: const ValueKey('invite-text'), style: ts(14, color: t.ink, height: 1.45)),
      ),
      const SizedBox(height: 18),
      LinkQrBody(link: userLink(username), fileName: 'qr-$username', shareAs: text, subject: context.t('mobile.inviteFriends.title')),
    ]);
  }
}
