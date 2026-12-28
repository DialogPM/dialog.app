// The Calls tab (port of app/src/features/calls/CallsPane.tsx): group calls in progress to join,
// then every call newest first, read by the core from the chats' own call entries
// (crates/chat-core/src/engine/call_log.rs). Tapping a row calls back with the same kind of
// call, and so does the button on the right, whose icon says which kind; a long press offers the
// other actions (voice, video,
// chat, delete). Opening the tab marks missed calls seen (home_shell.dart), on our other
// devices too.

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../app/nav.dart';
import '../../core/backend.dart' show GroupCallInfo;
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../state/actions.dart' show attempt, openDirectConversation;
import '../../state/call_log.dart';
import '../../state/calls.dart' show startCall;
import '../../state/call_links.dart' show callLinks, callLinksSupported;
import '../../state/group_calls.dart' show groupCallsOngoing;
import '../../state/store.dart';
import '../../theme/app_theme.dart';
import '../../util/format.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/ui.dart';
import '../chats/contact_picker.dart';
import 'call_links.dart';
import 'dial_pad.dart';
import 'pre_join.dart' show openPreJoin;

/// Calls back: the same kind of call, with the person or in the group.
void _callBack(CallLogEntry e, {bool? video}) {
  final v = video ?? e.video;
  if (e.group) {
    openPreJoin(e.conversationId, video: v);
  } else {
    unawaited(startCall(e.conversationId, video: v));
  }
}

void openStartCall(BuildContext context) =>
    Navigator.of(context).push(MaterialPageRoute<void>(builder: (_) => const StartCallPage(), settings: const RouteSettings(name: 'start_call')));

class CallsPane extends ConsumerWidget {
  const CallsPane({super.key});

  Future<void> _clear(BuildContext context) async {
    final ok = await showConfirm(context, title: context.t('calls.clear'), body: context.t('calls.clearBody'), confirmLabel: context.t('calls.clear'));
    if (ok) await attempt(clearCallLog);
  }

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final t = context.tk;
    final conversations = ref.watch(storeProvider.select((s) => s.conversations));
    Widget chip(CallLogState s, String key) {
      final active = s.filter == key;
      return Padding(
        padding: const EdgeInsets.only(right: 6),
        child: Tap(
          onTap: () => setCallLogFilter(key),
          color: active ? t.accentSoft : t.sunk,
          radius: t.chipRadius(32),
          child: Container(
            height: 32,
            padding: const EdgeInsets.symmetric(horizontal: 13),
            alignment: Alignment.center,
            child: Text(context.t(key == 'all' ? 'calls.all' : 'calls.missed'), style: ts(13.5, weight: 600, color: active ? t.accentText : t.muted)),
          ),
        ),
      );
    }

    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Padding(
        padding: const EdgeInsets.fromLTRB(20, 18, 12, 12),
        child: Row(children: [
          Expanded(child: Text(context.t('calls.title'), style: ts(25, weight: 750, color: t.ink, letterSpacing: -0.6))),
          ValueListenableBuilder<bool>(
            valueListenable: callLinksSupported,
            builder: (context, ok, _) =>
                ok ? IconBtn('link', key: const ValueKey('call-link-new'), tooltip: context.t('callLink.create'), onPressed: openNewCallLink) : const SizedBox.shrink(),
          ),
          IconBtn('phone', tooltip: context.t('calls.start'), onPressed: () => openStartCall(context)),
          IconBtn(
            'more',
            tooltip: context.t('common.more'),
            onPressed: () => showActionSheet(context, actions: [
              SheetAction(label: context.t('calls.start'), icon: 'phone', onTap: () => openStartCall(context)),
              SheetAction(label: context.t('callLink.create'), icon: 'link', hidden: !callLinksSupported.value, onTap: openNewCallLink),
              SheetAction(label: context.t('calls.clear'), icon: 'trash', danger: true, onTap: () => unawaited(_clear(context))),
            ]),
          ),
        ]),
      ),
      Expanded(
        child: ValueListenableBuilder<CallLogState>(
          valueListenable: callLogState,
          builder: (context, s, _) => ValueListenableBuilder<Map<String, GroupCallInfo>>(
            valueListenable: groupCallsOngoing,
            builder: (context, ongoing, _) {
              final active = ongoing.values.where((c) => !c.ended && conversations.containsKey(c.conversationId)).toList();
              return ListView(padding: const EdgeInsets.only(bottom: 16), children: [
                Padding(padding: const EdgeInsets.fromLTRB(16, 0, 16, 10), child: Row(children: [chip(s, 'all'), chip(s, 'missed')])),
                CallLinksSection(label: _Label.new),
                if (active.isNotEmpty) ...[
                  _Label(context.t('calls.inProgress')),
                  for (final c in active) _ActiveCallRow(info: c, conv: conversations[c.conversationId]!),
                ],
                ValueListenableBuilder(
                  valueListenable: callLinks,
                  builder: (context, links, _) =>
                      active.isNotEmpty || (links?.isNotEmpty ?? false) ? _Label(context.t('calls.title')) : const SizedBox.shrink(),
                ),
                if (s.entries.isEmpty && !s.loading)
                  Padding(
                    padding: const EdgeInsets.fromLTRB(28, 40, 28, 24),
                    child: Column(children: [
                      AppIcon('phone', size: 30, color: t.faint),
                      const SizedBox(height: 12),
                      Text(context.t(s.filter == 'missed' ? 'calls.emptyMissed' : 'calls.empty'), textAlign: TextAlign.center, style: ts(14, color: t.muted)),
                      const SizedBox(height: 16),
                      Btn(label: context.t('calls.start'), kind: BtnKind.primary, height: 42, expand: false, onPressed: () => openStartCall(context)),
                    ]),
                  ),
                for (final e in s.entries) _CallRow(e: e, conv: conversations[e.conversationId]),
              ]);
            },
          ),
        ),
      ),
    ]);
  }
}

class _Label extends StatelessWidget {
  const _Label(this.text);
  final String text;

  @override
  Widget build(BuildContext context) => Padding(
        padding: const EdgeInsets.fromLTRB(20, 12, 20, 6),
        child: Text(text.toUpperCase(), style: ts(12, weight: 600, color: context.tk.muted, letterSpacing: .7)),
      );
}

class _ActiveCallRow extends StatelessWidget {
  const _ActiveCallRow({required this.info, required this.conv});
  final GroupCallInfo info;
  final Conversation conv;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final people = {for (final p in info.participants) p.accountId}.length;
    return PickRow(
      leading: Avatar(name: conv.title, path: conv.avatarPath, seed: conv.id, group: true),
      title: conv.title,
      // Taken out by an admin: the core refuses to let us back in, so no "Join".
      sub: info.removed ? context.t('groupCall.removedBanner') : '${context.t(info.video ? 'call.startVideo' : 'call.start')} · $people',
      trailing: info.joined
          ? AppIcon(info.video ? 'video' : 'phone', size: 18, color: t.accentText)
          : info.removed
              ? null
              : Btn(label: context.t('groupCall.join'), kind: BtnKind.primary, height: 36, expand: false, onPressed: () => openPreJoin(conv.id, video: info.video)),
    );
  }
}

class _CallRow extends StatelessWidget {
  const _CallRow({required this.e, required this.conv});
  final CallLogEntry e;
  final Conversation? conv;

  /// The chat is gone from this device (a deleted call link, a deleted chat): nothing to call
  /// back or open, the row can only be removed.
  bool get _gone => conv == null;

  /// A call link's group has no chat to open (it is listed above, with the links).
  bool get _hasChat => conv != null && !conv!.callLink;

  void _menu(BuildContext context, String name) => showActionSheet(context, title: name, actions: [
        SheetAction(label: context.t('call.start'), icon: 'phone', hidden: _gone, onTap: () => _callBack(e, video: false)),
        SheetAction(label: context.t('call.startVideo'), icon: 'video', hidden: _gone, onTap: () => _callBack(e, video: true)),
        SheetAction(label: context.t('calls.openChat'), icon: 'chat', hidden: !_hasChat, onTap: () => openChat(e.conversationId)),
        SheetAction(label: context.t('calls.delete'), icon: 'trash', danger: true, onTap: () => unawaited(attempt(() => deleteCallEntry(e)))),
      ]);

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final name = conv?.title ?? context.t('folders.unknownChat');
    final missed = e.direction == 'missed';
    final dirColor = missed || e.direction == 'declined' ? t.danger : t.accentText;
    final dirIcon = switch (e.direction) { 'outgoing' => 'callout', 'declined' => 'x', _ => 'callin' };
    return Padding(
      padding: EdgeInsets.symmetric(horizontal: t.rowMx),
      child: Tap(
        // A row whose chat is gone opens its menu (remove from the call log) instead of calling.
        onTap: _gone ? () => _menu(context, name) : () => _callBack(e),
        onLongPress: () => _menu(context, name),
        radius: BorderRadius.circular(t.rowRadius),
        semanticLabel: _gone ? name : '${context.t('calls.callBack')}: $name',
        child: Container(
          constraints: const BoxConstraints(minHeight: 60),
          padding: EdgeInsets.only(left: t.rowPx, top: 8, bottom: 8, right: _hasChat ? 0 : t.rowPx),
          child: Row(children: [
            Avatar(name: name, path: conv?.avatarPath, seed: e.conversationId, group: e.group),
            const SizedBox(width: 13),
            Expanded(
              child: Column(crossAxisAlignment: CrossAxisAlignment.start, mainAxisSize: MainAxisSize.min, children: [
                Text(callLogTitle(name, e),
                    maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(15, weight: e.unseen ? 750 : 600, color: missed ? t.danger : t.ink)),
                const SizedBox(height: 2),
                Row(children: [
                  AppIcon(dirIcon, size: 14, color: dirColor),
                  const SizedBox(width: 4),
                  const SizedBox(width: 1),
                  Flexible(
                    child: Text('${callLogSubtitle(e, (k) => context.t(k))} · ${formatListTime(e.at, context.lang)}',
                        maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(12.5, color: t.muted)),
                  ),
                ]),
              ]),
            ),
            if (!_gone) IconBtn(e.video ? 'video' : 'phone', tooltip: context.t(e.video ? 'call.startVideo' : 'call.start'), onPressed: () => _callBack(e)),
          ]),
        ),
      ),
    );
  }
}

/// "Start a call": a contact, then a voice or a video call; or a number dialed on the keypad
/// (the button in the header, dial_pad.dart).
class StartCallPage extends ConsumerStatefulWidget {
  const StartCallPage({super.key});

  @override
  ConsumerState<StartCallPage> createState() => _StartCallPageState();
}

class _StartCallPageState extends ConsumerState<StartCallPage> {
  final _query = TextEditingController();
  bool _pad = false;

  @override
  void dispose() {
    _query.dispose();
    super.dispose();
  }

  /// The same path for a contact and for a number dialed: the direct chat is opened (made, for
  /// someone new), then the call starts in it.
  Future<void> _callAccount(String accountId, bool video) async {
    final conv = await openDirectConversation(accountId);
    if (conv == null || !mounted) return;
    Navigator.of(context).maybePop();
    unawaited(startCall(conv.id, video: video));
  }

  Future<void> _call(Contact c, bool video) => _callAccount(c.accountId, video);

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final s = ref.watch(storeProvider);
    final contacts = sortedContacts(withChatPeers(s.contacts, s.conversations.values), _query.text).where((c) => !c.blocked).toList();
    final padLabel = context.t(_pad ? 'dialPad.close' : 'dialPad.open');
    return PaneScaffold(
      header: PaneHeader(title: context.t('calls.start'), actions: [
        IconBtn(
          'dialpad',
          key: const ValueKey('dial-toggle'),
          tooltip: padLabel,
          iconSize: 20,
          bg: _pad ? t.accentSoft : null,
          color: _pad ? t.accentText : null,
          onPressed: () {
            FocusScope.of(context).unfocus();
            setState(() => _pad = !_pad);
          },
        ),
      ]),
      body: _pad
          ? DialPad(onCall: _callAccount)
          : ListView(padding: const EdgeInsets.only(top: 12, bottom: 20), children: [
              Padding(
                padding: const EdgeInsets.fromLTRB(16, 0, 16, 8),
                child: AppField(controller: _query, hint: context.t('calls.search'), onChanged: (_) => setState(() {})),
              ),
              if (contacts.isEmpty)
                Padding(
                  padding: const EdgeInsets.all(28),
                  child: Text(context.t(_query.text.isEmpty ? 'newChat.noContacts' : 'chats.noResults'), textAlign: TextAlign.center, style: ts(14, color: t.muted)),
                ),
              for (final c in contacts)
                ContactRow(
                  c: c,
                  onTap: () => unawaited(_call(c, false)),
                  trailing: Row(mainAxisSize: MainAxisSize.min, children: [
                    IconBtn('phone', tooltip: context.t('call.start'), onPressed: () => unawaited(_call(c, false))),
                    IconBtn('video', tooltip: context.t('call.startVideo'), onPressed: () => unawaited(_call(c, true))),
                  ]),
                ),
            ]),
    );
  }
}
