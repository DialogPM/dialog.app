// Call links (port of app/src/lib/callLinks.ts and app/src/store/callLinks.ts): what the
// screens decide, kept apart from them so that it can be tested, and the list of the call links
// we are in, shown in the Calls tab (crates/chat-core/src/engine/call_links.rs has the rules
// the core enforces).

import 'package:flutter/foundation.dart';

import '../app/globals.dart';
import '../core/backend.dart' show GroupCallInfo;
import '../core/models.dart';

/// How long a new call link works.
const kCallLinkExpiries = ['never', '1h', '1d', '7d', '30d'];

const _hour = 3600000;
const _spans = {'1h': _hour, '1d': 24 * _hour, '7d': 7 * 24 * _hour, '30d': 30 * 24 * _hour};

/// The expiry (UTC milliseconds) of a choice made at [now]; null: it does not expire.
int? callLinkExpiresAt(String choice, int now) {
  final span = _spans[choice];
  return span == null ? null : now + span;
}

/// A call in progress, as the pre-join screen tells it: the accounts in it (someone on two
/// devices counts once, us excluded) and whether no more devices fit.
({List<String> people, bool full}) callPresence(GroupCallInfo? info) {
  if (info == null || info.ended) return (people: const <String>[], full: false);
  final others = info.participants.where((p) => !p.me).toList();
  final people = <String>[];
  for (final p in others) {
    if (!people.contains(p.accountId)) people.add(p.accountId);
  }
  return (people: people, full: !info.joined && others.length >= info.maxParticipants);
}

/// Where someone who opened a call link's link stands: "ended" (expired or deleted),
/// "denied" (an admin turned them away), "ask" (approval needed, not asked yet), "waiting" (in
/// the lobby until an admin answers) or "join" (a member, or no approval needed).
String callLinkStanding(InvitePreview p) {
  if (p.isMember) return 'join';
  if (p.callLink?.ended ?? false) return 'ended';
  if (p.banned) return 'denied';
  if (!p.approval) return 'join';
  return p.requested ? 'waiting' : 'ask';
}

/// The call links we are in, newest first (null until loaded).
final callLinks = ValueNotifier<List<CallLink>?>(null);

/// False once the core said it does not know call links (an older one): no section, no button.
final callLinksSupported = ValueNotifier<bool>(true);

int _loads = 0;

Future<void> loadCallLinks() async {
  final n = ++_loads;
  try {
    final l = await backend.listCallLinks();
    if (n == _loads) {
      callLinks.value = l;
      callLinksSupported.value = true;
    }
  } catch (e) {
    debugPrint('call links: $e');
    if (n == _loads) {
      callLinks.value = const [];
      callLinksSupported.value = false;
    }
  }
}

/// Signed out, or another profile: the previous account's call links are not shown under the
/// next one (and a list still loading for it is dropped).
void resetCallLinks() {
  _loads++;
  callLinks.value = null;
  callLinksSupported.value = true;
}

/// Puts a call link just made or changed in the list (before the next reload).
void putCallLink(CallLink c) {
  callLinks.value = [c, ...?callLinks.value?.where((l) => l.conversationId != c.conversationId)];
}

void dropCallLink(String conversationId) {
  callLinks.value = callLinks.value?.where((l) => l.conversationId != conversationId).toList();
}
