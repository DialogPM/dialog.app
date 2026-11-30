// Where an alias shows up outside the settings: "Found you through NAME (@alias)" for the side
// that was found (Conversation.viaAlias) and "@alias" for the side that looked someone up
// through an alias of theirs (Conversation.foundAlias).

import 'package:flutter/widgets.dart';

import '../core/models.dart';
import '../l10n/i18n.dart';
import '../theme/app_theme.dart';
import 'ui.dart';

/// "Found you through @alias", or "Found you through NAME (@alias)" when we gave the alias a
/// display name.
String viaAliasText(BuildContext context, String alias, [String? name]) => name == null || name.isEmpty
    ? context.t('mobile.alias.via', args: {'alias': alias})
    : context.t('mobile.alias.viaNamed', args: {'name': name, 'alias': alias});

/// The alias of the peer's we found them through, as "@alias"; null when there is none or when
/// the title already is exactly that (an alias without a name and a peer without a profile name).
String? foundAliasText(Conversation conv, {String? alias, String? title}) {
  final a = alias ?? conv.foundAlias;
  if (a == null || (title ?? conv.title).trim() == '@$a') return null;
  return '@$a';
}

/// The short tag of a chat list row: "via @alias" (they found us; the more important one) or
/// "@alias" (we found them); null for any other chat.
String? aliasTagText(BuildContext context, Conversation conv) {
  if (conv.isGroup) return null;
  final via = conv.viaAlias;
  if (via != null) return context.t('mobile.alias.viaShort', args: {'alias': via});
  return foundAliasText(conv);
}

/// The alias part of the conversation header's status line. [full]: the whole sentence (when it
/// has the line to itself), otherwise the short tag that goes next to "online" / "last seen".
String? aliasHeaderText(BuildContext context, Conversation conv, {required bool full}) {
  if (conv.isGroup) return null;
  final via = conv.viaAlias;
  if (via != null && full) return viaAliasText(context, via, conv.viaAliasName);
  return aliasTagText(context, conv);
}

/// The muted line "Found you through …" (request bar, contact info).
class ViaAliasLabel extends StatelessWidget {
  const ViaAliasLabel({super.key = const ValueKey('via-alias'), required this.alias, this.name});
  final String alias;
  final String? name;

  @override
  Widget build(BuildContext context) =>
      Text(viaAliasText(context, alias, name), textAlign: TextAlign.center, style: ts(12.5, color: context.tk.muted));
}
