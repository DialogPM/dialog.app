// "X wants to join" on a group call's screen, for the group's admins (port of
// app/src/features/calls/LobbyRequests.tsx): people who opened its link (a call link's, or any
// group's whose link needs approval) wait until an admin lets them in or turns them away.
// Turned away, they cannot ask again with this link (crates/chat-core/src/engine/call_links.rs).

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../app/globals.dart';
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../state/actions.dart';
import '../../state/store.dart';
import '../../theme/app_theme.dart';
import '../../widgets/ui.dart';

/// Asked again this often while the screen is open (a request also refreshes it at once).
const _poll = Duration(seconds: 15);

class LobbyRequests extends ConsumerStatefulWidget {
  const LobbyRequests({super.key, required this.conversationId});
  final String conversationId;

  @override
  ConsumerState<LobbyRequests> createState() => _LobbyRequestsState();
}

class _LobbyRequestsState extends ConsumerState<LobbyRequests> {
  List<JoinRequest> _requests = const [];
  bool _busy = false;
  bool _open = false;
  Timer? _timer;

  String get _id => widget.conversationId;

  @override
  void initState() {
    super.initState();
    if (appData.groups[_id] == null) unawaited(loadGroup(_id));
    _timer = Timer.periodic(_poll, (_) => unawaited(_load()));
    unawaited(_load());
  }

  @override
  void dispose() {
    _timer?.cancel();
    super.dispose();
  }

  bool get _admin {
    final g = appData.groups[_id];
    return g != null ? g.myRole == 'admin' : (appData.conversations[_id]?.isAdmin ?? false);
  }

  Future<void> _load() async {
    if (!_admin) return;
    try {
      final r = await backend.groupJoinRequests(_id);
      if (mounted) setState(() => _requests = r);
    } catch (_) {}
  }

  Future<void> _answer(List<JoinRequest> list, bool approve) async {
    setState(() => _busy = true);
    for (final r in list) {
      final g = await attempt(() => approve ? backend.approveJoinRequest(_id, r.accountId) : backend.rejectJoinRequest(_id, r.accountId));
      if (g != null) store.upsertGroup(g);
      if (mounted) setState(() => _requests = _requests.where((x) => x.accountId != r.accountId).toList());
    }
    if (mounted) setState(() => _busy = false);
  }

  @override
  Widget build(BuildContext context) {
    // A new request bumps the group's count (`group_updated`): asked again at once.
    ref.listen(storeProvider.select((s) => s.groups[_id]?.joinRequests), (_, _) => unawaited(_load()));
    if (!_admin || _requests.isEmpty) return const SizedBox.shrink();
    final first = _requests.first;
    final many = _requests.length > 1;
    const fg = Colors.white;
    Widget action(String label, VoidCallback? onTap, {bool primary = false}) => TextButton(
          onPressed: _busy ? null : onTap,
          style: TextButton.styleFrom(
            foregroundColor: primary ? const Color(0xFF111418) : fg,
            backgroundColor: primary ? fg : Colors.white.withValues(alpha: 0.14),
            minimumSize: const Size(0, 34),
            padding: const EdgeInsets.symmetric(horizontal: 12),
          ),
          child: Text(label, style: ts(13, weight: 650, color: primary ? const Color(0xFF111418) : fg)),
        );
    return Container(
      key: const ValueKey('lobby-requests'),
      margin: const EdgeInsets.fromLTRB(12, 8, 12, 0),
      padding: const EdgeInsets.fromLTRB(12, 8, 8, 8),
      decoration: BoxDecoration(color: const Color(0xE0141820), borderRadius: BorderRadius.circular(14)),
      child: Column(mainAxisSize: MainAxisSize.min, children: [
        Row(children: [
          if (!many) ...[Avatar(name: first.name, path: first.avatarPath, seed: first.accountId, size: 28), const SizedBox(width: 8)],
          Expanded(
            child: GestureDetector(
              onTap: many ? () => setState(() => _open = !_open) : null,
              child: Text(
                many ? context.t('lobby.many', args: {'count': _requests.length}) : context.t('lobby.wants', args: {'name': first.name}),
                style: ts(14, weight: 600, color: fg),
              ),
            ),
          ),
          action(context.t(many ? 'lobby.denyAll' : 'lobby.deny'), () => unawaited(_answer(many ? _requests : [first], false))),
          const SizedBox(width: 6),
          action(context.t(many ? 'lobby.approveAll' : 'lobby.approve'), () => unawaited(_answer(many ? _requests : [first], true)), primary: true),
        ]),
        if (many) ...[
          Align(
            alignment: Alignment.centerLeft,
            child: TextButton(
              onPressed: () => setState(() => _open = !_open),
              child: Text(context.t(_open ? 'lobby.hide' : 'lobby.show'), style: ts(12.5, weight: 600, color: fg)),
            ),
          ),
          if (_open)
            for (final r in _requests)
              Padding(
                padding: const EdgeInsets.only(top: 4),
                child: Row(children: [
                  Avatar(name: r.name, path: r.avatarPath, seed: r.accountId, size: 26),
                  const SizedBox(width: 8),
                  Expanded(child: Text(r.name, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(13.5, color: fg))),
                  action(context.t('lobby.deny'), () => unawaited(_answer([r], false))),
                  const SizedBox(width: 6),
                  action(context.t('lobby.approve'), () => unawaited(_answer([r], true)), primary: true),
                ]),
              ),
        ],
      ]),
    );
  }
}
