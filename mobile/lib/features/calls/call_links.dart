// Call links in the Calls tab (port of app/src/features/calls/CallLinks.tsx): making one, the
// list (each with Join), and a call link's settings (its link: copy, share, reset, turn off;
// name, approval, expiry; the people in it, whom an admin can make admins; deleting it). A call
// link is a group made for its call (crates/chat-core/src/engine/call_links.rs); its call is
// the group call, entered through the pre-join screen (pre_join.dart).

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:share_plus/share_plus.dart';

import '../../app/globals.dart';
import '../../app/nav.dart';
import '../../core/backend.dart' show GroupCallInfo;
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../state/actions.dart';
import '../../state/call_links.dart';
import '../../state/group_calls.dart';
import '../../state/store.dart';
import '../../theme/app_theme.dart';
import '../../util/format.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/link_qr.dart';
import '../../widgets/ui.dart';
import 'pre_join.dart';

int _now() => DateTime.now().millisecondsSinceEpoch;

Future<void> _copyLink(String link) async {
  await Clipboard.setData(ClipboardData(text: link));
  notifyOk(tr('common.copied'));
}

void _shareLink(CallLink c) {
  final link = c.link;
  if (link != null) unawaited(SharePlus.instance.share(ShareParams(text: '${c.name}\n$link', subject: c.name)));
}

String? _expiryLine(BuildContext context, CallLink c) {
  if (c.expired) return context.t('callLink.expired');
  final at = c.expiresAt;
  return at == null ? null : context.t('callLink.expiresAt', args: {'time': formatDateTime(at, context.lang)});
}

Future<void> _confirmDelete(BuildContext context, CallLink c) async {
  final ok = await showConfirm(
    context,
    title: context.t('callLink.delete'),
    body: context.t(c.admin ? 'callLink.deleteBody' : 'callLink.leaveBody'),
    confirmLabel: context.t('callLink.delete'),
  );
  if (!ok) return;
  final done = await attempt(() async {
    await backend.deleteCallLink(c.conversationId);
    return true;
  });
  if (done != true) return;
  dropCallLink(c.conversationId);
  await reloadConversations();
}

void openCallLinkSettings(CallLink c) =>
    navigatorKey.currentState?.push(pageRoute<void>(CallLinkSettingsPage(initial: c), name: 'call_link'));

void openNewCallLink() => navigatorKey.currentState?.push(pageRoute<void>(const NewCallLinkPage(), name: 'call_link_new'));

// ---------------------------------------------------------------------------
// the section in the Calls tab
// ---------------------------------------------------------------------------

/// "Call links" in the Calls tab, newest first, each with Join. Reloaded whenever a group
/// changes.
class CallLinksSection extends ConsumerStatefulWidget {
  const CallLinksSection({super.key, required this.label});

  /// Draws the section's title.
  final Widget Function(String text) label;

  @override
  ConsumerState<CallLinksSection> createState() => _CallLinksSectionState();
}

class _CallLinksSectionState extends ConsumerState<CallLinksSection> {
  Timer? _later;

  @override
  void initState() {
    super.initState();
    unawaited(loadCallLinks());
  }

  @override
  void dispose() {
    _later?.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    ref.listen(storeProvider.select((s) => s.groups), (_, _) {
      _later?.cancel();
      _later = Timer(const Duration(milliseconds: 300), () => unawaited(loadCallLinks()));
    });
    return ValueListenableBuilder<List<CallLink>?>(
      valueListenable: callLinks,
      builder: (context, links, _) {
        if (links == null || links.isEmpty) return const SizedBox.shrink();
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          widget.label(context.t('callLink.section')),
          for (final c in links) _CallLinkRow(c: c),
        ]);
      },
    );
  }
}

class _CallLinkRow extends StatelessWidget {
  const _CallLinkRow({required this.c});
  final CallLink c;

  void _menu(BuildContext context) {
    final link = c.link;
    showActionSheet(context, title: c.name, actions: [
      SheetAction(label: context.t('common.copy'), icon: 'copy', hidden: link == null, onTap: () => unawaited(_copyLink(link!))),
      SheetAction(label: context.t('callLink.share'), icon: 'share', hidden: link == null, onTap: () => _shareLink(c)),
      SheetAction(label: context.t('mobile.qrShow'), icon: 'qr', hidden: link == null, onTap: () => unawaited(showLinkQr(context, title: c.name, link: link!))),
      SheetAction(label: context.t('callLink.settings'), icon: 'gear', onTap: () => openCallLinkSettings(c)),
      SheetAction(label: context.t('callLink.delete'), icon: 'trash', danger: true, onTap: () => unawaited(_confirmDelete(context, c))),
    ]);
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return ValueListenableBuilder<Map<String, GroupCallInfo>>(
      valueListenable: groupCallsOngoing,
      builder: (context, ongoing, _) => ValueListenableBuilder<GroupCallUi?>(
        valueListenable: groupCallState,
        builder: (context, mine, _) {
          final info = ongoing[c.conversationId];
          final live = info == null || info.ended ? 0 : {for (final p in info.participants) p.accountId}.length;
          final here = mine?.conversationId == c.conversationId && mine?.phase != GroupCallPhase.incoming;
          final sub = [
            if (live > 0) context.t('callLink.inCall', args: {'count': live}),
            if (c.joinRequests > 0) context.t('callLink.waitingCount', args: {'count': c.joinRequests}),
            ?_expiryLine(context, c),
            if (c.admin && !c.linkOn) context.t('callLink.linkOff'),
          ];
          return Tap(
            key: const ValueKey('call-link-row'),
            onTap: () => openCallLinkSettings(c),
            onLongPress: () => _menu(context),
            padding: const EdgeInsets.fromLTRB(16, 10, 6, 10),
            child: Row(children: [
              Container(
                width: 44,
                height: 44,
                decoration: BoxDecoration(color: t.accentSoft, shape: BoxShape.circle),
                alignment: Alignment.center,
                child: AppIcon('link', size: 20, color: t.accentText),
              ),
              const SizedBox(width: 12),
              Expanded(
                child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                  Text(c.name, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(15, weight: 650, color: t.ink)),
                  const SizedBox(height: 2),
                  Text(
                    sub.isEmpty ? context.t('group.members', count: c.memberCount) : sub.join(' · '),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: ts(13, color: t.muted),
                  ),
                ]),
              ),
              if (!here)
                Btn(
                  key: const ValueKey('call-link-join'),
                  label: context.t('groupCall.join'),
                  height: 36,
                  expand: false,
                  onPressed: c.expired ? null : () => openPreJoin(c.conversationId, video: true),
                ),
              IconBtn('more', color: t.muted, tooltip: context.t('common.more'), onPressed: () => _menu(context)),
            ]),
          );
        },
      ),
    );
  }
}

// ---------------------------------------------------------------------------
// making one
// ---------------------------------------------------------------------------

class _ExpiryChoices extends StatelessWidget {
  /// [value] null: none of the choices (an expiry set before, shown above).
  const _ExpiryChoices({required this.value, required this.onChanged});
  final String? value;
  final ValueChanged<String> onChanged;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
      Text(context.t('callLink.expiry'), style: ts(12.5, weight: 600, color: t.muted)),
      const SizedBox(height: 8),
      Wrap(spacing: 8, runSpacing: 8, children: [
        for (final e in kCallLinkExpiries)
          ChoiceChip(label: Text(context.t('callLink.expiryChoice.$e')), selected: value == e, onSelected: (_) => onChanged(e)),
      ]),
    ]);
  }
}

class NewCallLinkPage extends StatefulWidget {
  const NewCallLinkPage({super.key});

  @override
  State<NewCallLinkPage> createState() => _NewCallLinkPageState();
}

class _NewCallLinkPageState extends State<NewCallLinkPage> {
  final _name = TextEditingController();
  bool _approval = true;
  String _expiry = 'never';
  bool _busy = false;

  @override
  void dispose() {
    _name.dispose();
    super.dispose();
  }

  Future<void> _create() async {
    setState(() => _busy = true);
    final c = await attempt(() => backend.createCallLink(name: _name.text.trim(), approval: _approval, expiresAt: callLinkExpiresAt(_expiry, _now())));
    if (!mounted) return;
    setState(() => _busy = false);
    if (c == null) return;
    putCallLink(c);
    await reloadConversations();
    navigatorKey.currentState?.pushReplacement(pageRoute<void>(CallLinkSettingsPage(initial: c), name: 'call_link'));
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return PaneScaffold(
      header: PaneHeader(title: context.t('callLink.newTitle')),
      body: ListView(padding: const EdgeInsets.fromLTRB(16, 20, 16, 24), children: [
        AppField(
          key: const ValueKey('call-link-name'),
          controller: _name,
          label: context.t('callLink.name'),
          hint: context.t('callLink.namePlaceholder'),
          maxLength: 100,
          autofocus: true,
          onChanged: (_) => setState(() {}),
        ),
        const SizedBox(height: 12),
        ListCard(children: [
          ToggleRow(
            label: context.t('callLink.approval'),
            sub: context.t('callLink.approvalHint'),
            on: _approval,
            onToggle: () => setState(() => _approval = !_approval),
          ),
        ]),
        const SizedBox(height: 18),
        _ExpiryChoices(value: _expiry, onChanged: (e) => setState(() => _expiry = e)),
        const SizedBox(height: 14),
        Text(context.t('callLink.hint', args: {'max': 8}), style: ts(12.5, color: t.muted, height: 1.4)),
        const SizedBox(height: 22),
        Btn(
          key: const ValueKey('call-link-create'),
          label: context.t('callLink.create'),
          icon: 'link',
          busy: _busy,
          onPressed: _name.text.trim().isEmpty ? null : () => unawaited(_create()),
        ),
      ]),
    );
  }
}

// ---------------------------------------------------------------------------
// a call link's settings
// ---------------------------------------------------------------------------

class CallLinkSettingsPage extends StatefulWidget {
  const CallLinkSettingsPage({super.key, required this.initial});
  final CallLink initial;

  @override
  State<CallLinkSettingsPage> createState() => _CallLinkSettingsPageState();
}

class _CallLinkSettingsPageState extends State<CallLinkSettingsPage> {
  late CallLink _c = widget.initial;
  late final _name = TextEditingController(text: widget.initial.name);
  GroupInfo? _group;
  bool _busy = false;

  @override
  void initState() {
    super.initState();
    unawaited(backend.getGroupInfo(_c.conversationId).then((g) {
      if (mounted) setState(() => _group = g);
    }).catchError((_) {}));
  }

  @override
  void dispose() {
    _name.dispose();
    super.dispose();
  }

  Future<void> _run(Future<CallLink> Function() fn) async {
    setState(() => _busy = true);
    final next = await attempt(fn);
    if (!mounted) return;
    setState(() {
      _busy = false;
      if (next != null) _c = next;
    });
    if (next != null) putCallLink(next);
  }

  Future<void> _reset() async {
    final ok = await showConfirm(
      context,
      title: context.t('invite.reset'),
      body: context.t('callLink.resetBody'),
      confirmLabel: context.t('invite.reset'),
      danger: false,
    );
    if (ok) await _run(() => backend.resetCallLink(_c.conversationId));
  }

  Future<void> _promote(String accountId) async {
    final g = await attempt(() => backend.setGroupAdmin(_c.conversationId, accountId, true));
    if (g != null && mounted) setState(() => _group = g);
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final c = _c;
    final link = c.link;
    final expiry = _expiryLine(context, c);
    return PaneScaffold(
      header: PaneHeader(title: c.name),
      body: ListView(padding: const EdgeInsets.all(16), children: [
        if (link != null) ...[
          Container(
            padding: const EdgeInsets.all(14),
            decoration: BoxDecoration(color: t.sunk, borderRadius: BorderRadius.circular(12)),
            child: SelectableText(link, key: const ValueKey('call-link-link'), style: ts(13, color: t.ink, mono: true)),
          ),
          const SizedBox(height: 10),
          Row(children: [
            Expanded(child: Btn(label: context.t('common.copy'), icon: 'copy', kind: BtnKind.secondary, onPressed: () => unawaited(_copyLink(link)))),
            const SizedBox(width: 10),
            Expanded(child: Btn(label: context.t('callLink.share'), icon: 'share', kind: BtnKind.secondary, onPressed: () => _shareLink(c))),
          ]),
          const SizedBox(height: 10),
          Btn(label: context.t('mobile.qrShow'), icon: 'qr', kind: BtnKind.secondary, onPressed: () => unawaited(showLinkQr(context, title: c.name, link: link))),
        ] else
          Text(context.t(c.admin ? 'callLink.linkOff' : 'callLink.notAdmin'), style: ts(14, color: t.muted)),
        if (expiry != null) ...[
          const SizedBox(height: 8),
          Text(expiry, style: ts(13, color: c.expired ? t.danger : t.muted)),
        ],
        if (c.admin) ...[
          const SizedBox(height: 12),
          Wrap(spacing: 8, runSpacing: 8, children: [
            if (c.linkOn) ...[
              Btn(label: context.t('invite.reset'), icon: 'refresh', kind: BtnKind.secondary, height: 40, expand: false, onPressed: _busy ? null : () => unawaited(_reset())),
              Btn(
                label: context.t('invite.turnOff'),
                icon: 'x',
                kind: BtnKind.secondary,
                height: 40,
                expand: false,
                onPressed: _busy ? null : () => unawaited(_run(() => backend.setCallLinkOn(c.conversationId, false))),
              ),
            ] else
              Btn(
                label: context.t('callLink.turnOn'),
                icon: 'link',
                kind: BtnKind.secondary,
                height: 40,
                expand: false,
                onPressed: _busy ? null : () => unawaited(_run(() => backend.setCallLinkOn(c.conversationId, true))),
              ),
          ]),
          const SizedBox(height: 18),
          Row(crossAxisAlignment: CrossAxisAlignment.end, children: [
            Expanded(child: AppField(controller: _name, label: context.t('callLink.name'), maxLength: 100, onChanged: (_) => setState(() {}))),
            const SizedBox(width: 8),
            Btn(
              label: context.t('common.save'),
              kind: BtnKind.secondary,
              height: 44,
              expand: false,
              onPressed: _busy || _name.text.trim().isEmpty || _name.text.trim() == c.name
                  ? null
                  : () => unawaited(_run(() => backend.updateCallLink(c.conversationId, name: _name.text.trim()))),
            ),
          ]),
          const SizedBox(height: 12),
          ListCard(children: [
            ToggleRow(
              label: context.t('callLink.approval'),
              sub: context.t('callLink.approvalHint'),
              on: c.approval,
              onToggle: _busy || !c.linkOn ? null : () => unawaited(_run(() => backend.updateCallLink(c.conversationId, approval: !c.approval))),
            ),
          ]),
          const SizedBox(height: 18),
          _ExpiryChoices(
            value: c.expiresAt == null ? 'never' : null,
            onChanged: (e) => unawaited(_run(() => e == 'never'
                ? backend.updateCallLink(c.conversationId, clearExpiry: true)
                : backend.updateCallLink(c.conversationId, expiresAt: callLinkExpiresAt(e, _now())))),
          ),
        ],
        if (_group != null && _group!.members.isNotEmpty) ...[
          const SizedBox(height: 20),
          Text(context.t('group.members', count: _group!.memberCount), style: ts(12.5, weight: 600, color: t.muted)),
          const SizedBox(height: 6),
          for (final m in _group!.members)
            Padding(
              padding: const EdgeInsets.symmetric(vertical: 5),
              child: Row(children: [
                Avatar(name: m.displayName, path: m.avatarPath, seed: m.accountId, size: 34),
                const SizedBox(width: 10),
                Expanded(child: Text(m.displayName, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(14.5, color: t.ink))),
                if (m.role == 'admin')
                  Text(context.t('group.admin'), style: ts(12.5, color: t.muted))
                else if (c.admin)
                  TextButton(onPressed: () => unawaited(_promote(m.accountId)), child: Text(context.t('group.makeAdmin'))),
              ]),
            ),
        ],
        const SizedBox(height: 22),
        Btn(
          label: context.t('groupCall.join'),
          icon: 'phone',
          onPressed: c.expired
              ? null
              : () {
                  Navigator.of(context).maybePop();
                  openPreJoin(c.conversationId, video: true);
                },
        ),
        const SizedBox(height: 10),
        Btn(
          label: context.t('callLink.delete'),
          icon: 'trash',
          kind: BtnKind.danger,
          onPressed: () async {
            await _confirmDelete(context, c);
            if (mounted && !(callLinks.value?.any((l) => l.conversationId == c.conversationId) ?? false)) Navigator.of(this.context).maybePop();
          },
        ),
      ]),
    );
  }
}
