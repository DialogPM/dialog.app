// The profile behind an @mention, from what this phone already knows: the group's member list
// and our contacts. Nothing is asked of the server, so a tap on a mention tells nobody anything
// (the same as app/src/features/conversation/mentionProfile.tsx).

import 'dart:async';

import 'package:flutter/material.dart';

import '../../app/globals.dart';
import '../../app/nav.dart' show openDirect, openInfo;
import '../../l10n/i18n.dart';
import '../../theme/app_theme.dart';
import '../../util/format.dart';
import '../../util/mentions.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/official_badge.dart';
import '../../widgets/toast.dart';
import '../../widgets/ui.dart';

/// Opens the profile of someone mentioned in a chat: the contact page when we have a chat with
/// them, else a card with what the group shows; or says that it is not available.
void openMentionProfile(BuildContext context, String conversationId, String accountId) {
  final s = appData;
  final known = knownPerson(s.groups[conversationId], s.contacts, accountId);
  if (known == null) {
    showToast(context.t('mention.noProfile'));
    return;
  }
  final (:member, :contact, :firstNames) = known;
  final me = member?.isMe ?? false;
  // As in the member list: in first-name groups only the name the group shows, never the number
  // or our nickname for them.
  if (!me && !firstNames) {
    for (final c in s.conversations.values) {
      if (!c.isGroup && !c.noteToSelf && c.peerAccountId == accountId) return openInfo(c.id);
    }
  }
  final shown = member?.displayName ?? '';
  final name = me
      ? (s.profile?.name ?? shown)
      : firstNames
          ? (shown == 'Member' ? context.t('groupRules.unnamed') : shown)
          : (contact?.displayName ?? shown);
  final path = me ? s.profile?.avatarPath : (contact?.avatarPath ?? member?.avatarPath);
  final about = me ? s.profile?.about : (firstNames ? null : contact?.about);
  final number = firstNames && !me ? '' : (contact?.number ?? member?.number ?? '');
  unawaited(showActionSheet(
    context,
    header: Builder(builder: (ctx) {
      final t = ctx.tk;
      return Column(key: const ValueKey('mention-profile'), children: [
        Avatar(name: name, path: path, seed: me ? 'me' : accountId, size: 84),
        const SizedBox(height: 12),
        Row(mainAxisAlignment: MainAxisAlignment.center, children: [
          Flexible(child: Text(name, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(19, weight: 700, color: t.ink))),
          OfficialBadge(me ? s.profile?.official : contact?.official, size: 17),
          if (member?.label != null) ...[const SizedBox(width: 6), MemberLabelChip(member!.label!)],
        ]),
        if (number.isNotEmpty) ...[const SizedBox(height: 4), Text(formatAccountNumber(number), style: ts(13.5, color: t.muted))],
        if (about?.isNotEmpty ?? false) ...[const SizedBox(height: 4), Text(about!, textAlign: TextAlign.center, style: ts(13.5, color: t.muted))],
        if (member?.isAdmin ?? false) ...[const SizedBox(height: 8), SoftBadge(ctx.t('group.admin'))],
      ]);
    }),
    actions: [
      SheetAction(
        label: context.t('group.messageMember', args: {'name': name}),
        icon: 'chat',
        hidden: me || firstNames,
        onTap: () => unawaited(openDirect(accountId)),
      ),
    ],
  ));
}
