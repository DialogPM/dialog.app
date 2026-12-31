// Sessions in direct conversations: with sessions on, a chat shows one session at a time. The
// header carries the contact's name with the current session's title under it (tapping it opens
// the sessions sheet) and a pencil button for a new session; the sheet lists the sessions with
// search, grouped by day. The core: crates/chat-core (sessions_* commands, `sessions_changed`).
// Only for direct chats with an ordinary account (people and AI agents), never groups or Bot
// API bots; with sessions off nothing here is shown.

import 'dart:async';
import 'dart:math' as math;

import 'package:flutter/material.dart';

import '../../app/globals.dart';
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../state/actions.dart';
import '../../theme/app_theme.dart';
import '../../util/format.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/ui.dart';
import '../chats/chat_list.dart' show SearchBox;
import '../nearby/nearby_widgets.dart' show NearbyMark;

/// What a session is called: its title, or our words while it has none.
String sessionTitle(Session s, String lang) =>
    s.title.isNotEmpty ? s.title : translate(lang, s.legacy ? 'sessions.legacy' : 'sessions.untitled');

/// One group of the sessions list: its label key (`sessions.g*`) and its sessions.
typedef SessionGroup = ({String label, List<Session> items});

const _groupOrder = ['sessions.gPinned', 'sessions.gToday', 'sessions.gYesterday', 'sessions.gWeek', 'sessions.gMonth', 'sessions.gOlder'];

/// Whole calendar days between [ts] and [now] (0 = today).
int _daysBefore(int ts, DateTime now) {
  final d = DateTime.fromMillisecondsSinceEpoch(ts);
  final a = DateTime(now.year, now.month, now.day);
  final b = DateTime(d.year, d.month, d.day);
  return (a.difference(b).inHours / 24).round();
}

/// Groups sessions as the design does: Pinned (only without a search), Today, Yesterday,
/// This week (< 7 days), This month (< 31 days), Older, by the time of the latest message.
/// The order inside a group is the core's (pinned first, then the most recent); empty groups
/// are left out.
List<SessionGroup> groupSessions(List<Session> sessions, {required bool searching, DateTime? now}) {
  final at = now ?? DateTime.now();
  final groups = <String, List<Session>>{};
  for (final s in sessions) {
    final String label;
    if (s.pinned && !searching) {
      label = 'sessions.gPinned';
    } else {
      // An empty session has no message yet: it counts from its creation.
      final days = _daysBefore(math.max(s.updatedAt, s.createdAt), at);
      label = days <= 0
          ? 'sessions.gToday'
          : days == 1
              ? 'sessions.gYesterday'
              : days < 7
                  ? 'sessions.gWeek'
                  : days < 31
                      ? 'sessions.gMonth'
                      : 'sessions.gOlder';
    }
    groups.putIfAbsent(label, () => []).add(s);
  }
  return [
    for (final label in _groupOrder)
      if (groups[label] != null) (label: label, items: groups[label]!),
  ];
}

/// The chat header with sessions on (the design's mobile screen): back, avatar (opens the
/// contact's info), the name with the current session's title and a chevron (opens the
/// sessions sheet), the pencil (new session) and the chat menu.
class SessionChatHeader extends StatelessWidget {
  const SessionChatHeader({super.key, required this.conv, this.linked = false, required this.onInfo, required this.onMore});
  final Conversation conv;

  /// The contact's phone is linked over Bluetooth.
  final bool linked;
  final VoidCallback onInfo;
  final VoidCallback onMore;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final s = conv.session;
    final title = s == null ? context.t('sessions.untitled') : sessionTitle(s, context.lang);
    return Container(
      height: 66,
      padding: const EdgeInsets.only(left: 6, right: 10),
      decoration: BoxDecoration(color: t.pane, border: Border(bottom: BorderSide(color: t.line))),
      child: Row(children: [
        IconBtn('back', size: 36, iconSize: 21, tooltip: context.t('common.back'), onPressed: () => Navigator.of(context).maybePop()),
        const SizedBox(width: 8),
        Semantics(
          button: true,
          label: context.t('contact.info'),
          child: GestureDetector(
            behavior: HitTestBehavior.opaque,
            onTap: onInfo,
            child: Stack(clipBehavior: Clip.none, children: [
              Avatar(name: conv.title, path: conv.avatarPath, seed: conv.id, size: 38),
              if (linked) const Positioned(right: -3, bottom: -3, child: NearbyMark()),
            ]),
          ),
        ),
        const SizedBox(width: 8),
        Expanded(
          child: Semantics(
            button: true,
            label: context.t('sessions.title'),
            child: GestureDetector(
              key: const ValueKey('session-title'),
              behavior: HitTestBehavior.opaque,
              onTap: () => showSessionsSheet(context, conv.id),
              child: Column(crossAxisAlignment: CrossAxisAlignment.start, mainAxisAlignment: MainAxisAlignment.center, children: [
                Text(conv.title, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(12, color: t.muted)),
                Row(children: [
                  Flexible(child: Text(title, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(15.5, weight: 700, color: t.ink))),
                  const SizedBox(width: 4),
                  RotatedBox(quarterTurns: 1, child: AppIcon('chevron', size: 15, color: t.muted)),
                ]),
              ]),
            ),
          ),
        ),
        const SizedBox(width: 8),
        IconBtn('edit', key: const ValueKey('session-new'), iconSize: 18, bg: t.sunk, tooltip: context.t('sessions.new'), onPressed: () => unawaited(newSession(conv.id))),
        IconBtn('more', color: t.muted, tooltip: context.t('common.more'), onPressed: onMore),
      ]),
    );
  }
}

/// With sessions on, an empty session shows this instead of messages.
class SessionEmptyState extends StatelessWidget {
  const SessionEmptyState({super.key});

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return Center(
      child: Padding(
        padding: const EdgeInsets.all(20),
        child: Text(context.t('sessions.mobileEmpty'), key: const ValueKey('session-empty'), textAlign: TextAlign.center, style: ts(13.5, color: t.muted, height: 1.5)),
      ),
    );
  }
}

/// The sessions of a conversation in a bottom sheet (78% of the screen, as in the design).
Future<void> showSessionsSheet(BuildContext context, String conversationId) {
  final t = context.tk;
  return showModalBottomSheet<void>(
    context: context,
    isScrollControlled: true,
    useSafeArea: true,
    backgroundColor: t.pane,
    barrierColor: const Color.fromRGBO(20, 16, 8, .4),
    shape: const RoundedRectangleBorder(borderRadius: BorderRadius.vertical(top: Radius.circular(24))),
    clipBehavior: Clip.antiAlias,
    builder: (ctx) {
      final mq = MediaQuery.of(ctx);
      final inset = mq.viewInsets.bottom;
      // The search field stays above the keyboard.
      final height = math.min(mq.size.height * .78, mq.size.height - inset);
      return Padding(
        padding: EdgeInsets.only(bottom: inset),
        child: SizedBox(height: height, child: SessionsSheet(conversationId: conversationId)),
      );
    },
  );
}

class SessionsSheet extends StatefulWidget {
  const SessionsSheet({super.key, required this.conversationId});
  final String conversationId;

  @override
  State<SessionsSheet> createState() => _SessionsSheetState();
}

class _SessionsSheetState extends State<SessionsSheet> {
  final _q = TextEditingController();
  StreamSubscription<String>? _sub;
  Timer? _debounce;
  List<Session>? _items;

  /// Sessions with messages (the count in the title), from the last load without a search.
  int _count = 0;
  int _seq = 0;

  String get id => widget.conversationId;

  @override
  void initState() {
    super.initState();
    unawaited(_load());
    _sub = backend.onSessionsChanged.where((c) => c == id).listen((_) => unawaited(_load()));
  }

  @override
  void dispose() {
    unawaited(_sub?.cancel());
    _debounce?.cancel();
    _q.dispose();
    super.dispose();
  }

  Future<void> _load() async {
    final q = _q.text.trim();
    final seq = ++_seq;
    try {
      final list = await backend.sessionsList(id, query: q);
      // A newer search was started meanwhile.
      if (!mounted || seq != _seq) return;
      setState(() {
        _items = list;
        if (q.isEmpty) _count = list.where((s) => s.messageCount > 0).length;
      });
    } catch (e) {
      if (!mounted || seq != _seq) return;
      setState(() => _items = const []);
      notifyError(e);
    }
  }

  void _onQuery(String _) {
    setState(() {});
    _debounce?.cancel();
    _debounce = Timer(const Duration(milliseconds: 200), () => unawaited(_load()));
  }

  void _close() {
    if (mounted) Navigator.of(context).maybePop();
  }

  Future<void> _new() async {
    _close();
    await newSession(id);
  }

  Future<void> _open(Session s) async {
    _close();
    if (!s.current) await openSession(id, s.id);
  }

  /// The design's mobile screen has no control for rename, pin and delete: a long press on a row.
  void _menu(Session s) {
    showActionSheet(context, title: sessionTitle(s, context.lang), actions: [
      SheetAction(label: context.t('sessions.rename'), icon: 'edit', onTap: () => unawaited(_rename(s))),
      SheetAction(
        label: context.t(s.pinned ? 'sessions.unpin' : 'sessions.pin'),
        icon: s.pinned ? 'pinoff' : 'pin',
        onTap: () async {
          if (await pinSession(id, s.id, !s.pinned) != null) unawaited(_load());
        },
      ),
      SheetAction(label: context.t('sessions.delete'), icon: 'trash', danger: true, onTap: () => unawaited(_delete(s))),
    ]);
  }

  /// Deletes a session after asking: its messages go from our devices, the other side keeps them.
  Future<void> _delete(Session s) async {
    final ok = await showConfirm(
      context,
      title: context.t('sessions.deleteTitle'),
      body: context.t('sessions.deleteBody'),
      // "Delete" (there is no common.delete key).
      confirmLabel: context.t('message.delete'),
    );
    if (!ok || !mounted) return;
    if (await deleteSession(s.id) != null) unawaited(_load());
  }

  Future<void> _rename(Session s) async {
    final title = await showTextEdit(
      context,
      title: context.t('sessions.rename'),
      initial: s.title,
      label: context.t('sessions.renamePlaceholder'),
      maxLength: 80,
    );
    if (title == null || title.isEmpty || title == s.title) return;
    if (await renameSession(id, s.id, title) != null) unawaited(_load());
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final items = _items;
    final groups = items == null ? const <SessionGroup>[] : groupSessions(items, searching: _q.text.trim().isNotEmpty);
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Padding(
        padding: const EdgeInsets.only(top: 8, bottom: 4),
        child: Center(child: Container(width: 40, height: 5, decoration: BoxDecoration(color: t.line, borderRadius: BorderRadius.circular(3)))),
      ),
      Padding(
        padding: const EdgeInsets.fromLTRB(18, 6, 14, 10),
        child: Row(children: [
          Expanded(child: Text(context.t('sessions.count', args: {'count': _count}), style: ts(17, weight: 700, color: t.ink))),
          const SizedBox(width: 8),
          Tap(
            key: const ValueKey('sessions-new'),
            onTap: () => unawaited(_new()),
            color: t.accent,
            radius: BorderRadius.circular(10),
            child: SizedBox(
              height: 36,
              child: Padding(
                padding: const EdgeInsets.symmetric(horizontal: 12),
                child: Row(mainAxisSize: MainAxisSize.min, children: [
                  AppIcon('plus', size: 15, color: t.onAccent),
                  const SizedBox(width: 6),
                  Text(context.t('sessions.newShort'), style: ts(13.5, weight: 650, color: t.onAccent)),
                ]),
              ),
            ),
          ),
        ]),
      ),
      Padding(
        padding: const EdgeInsets.fromLTRB(14, 0, 14, 8),
        child: SearchBox(key: const ValueKey('sessions-search'), controller: _q, hint: context.t('sessions.search'), onChanged: _onQuery),
      ),
      Expanded(
        child: items == null
            ? const Center(child: Spinner())
            : groups.isEmpty
                ? Padding(
                    padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 30),
                    child: Text(context.t('sessions.none'), textAlign: TextAlign.center, style: ts(13, color: t.muted)),
                  )
                : ListView(
                    padding: const EdgeInsets.fromLTRB(8, 0, 8, 24),
                    children: [
                      for (final g in groups) ...[
                        Padding(
                          padding: const EdgeInsets.fromLTRB(10, 12, 10, 6),
                          child: Text(context.t(g.label).toUpperCase(), style: ts(11.5, weight: 700, letterSpacing: .575, color: t.faint)),
                        ),
                        for (final s in g.items) _SessionRow(session: s, onTap: () => unawaited(_open(s)), onLongPress: () => _menu(s)),
                      ],
                    ],
                  ),
      ),
    ]);
  }
}

class _SessionRow extends StatelessWidget {
  const _SessionRow({required this.session, required this.onTap, required this.onLongPress});
  final Session session;
  final VoidCallback onTap;
  final VoidCallback onLongPress;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final s = session;
    final lang = context.lang;
    final time = math.max(s.updatedAt, s.createdAt);
    return Tap(
      key: ValueKey('session-${s.id}'),
      onTap: onTap,
      onLongPress: onLongPress,
      // The current session is highlighted.
      color: s.current ? t.sunk : null,
      radius: BorderRadius.circular(12),
      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 11),
      child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Row(children: [
          if (s.pinned) ...[AppIcon('pin', size: 13, color: t.faint, semanticLabel: context.t('chat.pinned')), const SizedBox(width: 6)],
          Expanded(
            child: Text(sessionTitle(s, lang), maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(15, weight: s.current ? 700 : 600, color: t.ink)),
          ),
          const SizedBox(width: 6),
          if (time > 0) Text(formatListTime(time, lang), style: ts(12, color: s.unreadCount > 0 ? t.accentText : t.faint)),
          if (s.unreadCount > 0) ...[
            const SizedBox(width: 6),
            Container(
              constraints: const BoxConstraints(minWidth: 20),
              height: 20,
              padding: const EdgeInsets.symmetric(horizontal: 6),
              decoration: BoxDecoration(color: t.accent, borderRadius: BorderRadius.circular(999)),
              alignment: Alignment.center,
              child: Text('${s.unreadCount}', style: ts(11.5, weight: 700, color: t.onAccent, height: 1)),
            ),
          ],
        ]),
        if (s.snippet != null) ...[
          const SizedBox(height: 3),
          Text(s.snippet!, maxLines: 2, overflow: TextOverflow.ellipsis, style: ts(13, color: t.muted, height: 1.4)),
        ],
      ]),
    );
  }
}
