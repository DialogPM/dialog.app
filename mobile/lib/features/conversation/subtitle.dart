import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../state/store.dart';
import '../../util/format.dart';
import '../../widgets/alias_label.dart';

/// Status line under a conversation title: typing, online / last seen, or the group members.
///
/// [alias] (the conversation header): a direct chat that started through an alias also says so
/// here, "Found you through NAME (@alias)" or the peer's "@alias" we looked up. Typing and
/// "blocked" keep the line to themselves; next to "online" / "last seen" goes the short tag.
({String text, bool accent}) conversationSubtitle(BuildContext context, WidgetRef ref, Conversation conv, {bool alias = false}) {
  final typing = ref.watch(storeProvider.select((s) => s.typing[conv.id]));
  final presence = ref.watch(storeProvider.select((s) => conv.peerAccountId == null ? null : s.presence[conv.peerAccountId]));
  final group = ref.watch(storeProvider.select((s) => s.groups[conv.id]));
  final names = typing?.values.map((x) => x.name).toList() ?? const <String>[];
  // Note to Self: no presence or typing of our own, what it is instead.
  if (conv.noteToSelf) return (text: context.t('noteToSelf.hint'), accent: false);
  final lang = context.lang;
  if (names.isNotEmpty) {
    if (!conv.isGroup) return (text: context.t(conv.peerAssistant ? 'mobile.assistant.typing' : 'presence.typing'), accent: true);
    if (names.length == 1) return (text: context.t('presence.typingName', args: {'name': names.first}), accent: true);
    return (text: context.t('presence.typingMany', count: names.length), accent: true);
  }
  if (conv.isGroup) {
    if (conv.left) return (text: context.t('group.notMember'), accent: false);
    if (group != null && group.membersHidden) return (text: context.t('group.members', count: group.memberCount), accent: false);
    if (group != null) {
      // Others first, "You" last (like the design: "Luca, Elena, Maria, Tu").
      final list = [...group.members]..sort((a, b) => (a.isMe ? 1 : 0) - (b.isMe ? 1 : 0));
      return (text: list.map((m) => m.isMe ? context.t('common.you') : m.displayName == 'Member' ? context.t('groupRules.unnamed') : m.displayName.split(' ').first).join(', '), accent: false);
    }
    return (text: context.t('group.members', count: conv.memberCount ?? 0), accent: false);
  }
  if (conv.blocked) return (text: context.t('chat.block.blocked'), accent: false);
  // The peer's virtual assistant answers this chat.
  if (conv.peerAssistant) return (text: context.t('mobile.assistant.status'), accent: false);
  final tag = alias ? aliasHeaderText(context, conv, full: false) : null;
  if (presence?.online == true) return (text: [context.t('presence.online'), ?tag].join(' · '), accent: true);
  final seen = presence?.lastSeen;
  // The tag first: a long "last seen" may be cut, the alias should not be.
  if (seen != null) return (text: [?tag, formatLastSeen(seen, lang)].join(' · '), accent: false);
  return (text: (alias ? aliasHeaderText(context, conv, full: true) : null) ?? context.t('chat.tapForInfo'), accent: false);
}
