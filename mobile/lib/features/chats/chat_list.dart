// Chat list: header, search (chats + messages), filter chips, rows (long press = menu, swipe = quick actions).

import '../bots/bot_widgets.dart';
import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../app/globals.dart';
import '../../app/nav.dart';
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../state/chat_folders.dart';
import '../../state/dnd.dart';
import '../../state/nearby.dart';
import '../../state/notification_profiles.dart';
import '../settings/profiles.dart' show toggleProfile;
import '../../state/notices.dart';
import '../../state/prefs.dart';
import '../../state/store.dart';
import '../../state/unread.dart';
import '../../theme/app_theme.dart';
import '../../util/format.dart';
import '../../widgets/alias_label.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/official_badge.dart';
import '../../state/actions.dart';
import '../../widgets/ui.dart';
import 'chat_actions.dart';
import 'folders.dart';
import 'starred_page.dart';
import 'swipe_row.dart';
import '../conversation/assistant.dart' show AssistantModePill;
import '../conversation/transfer_bar.dart';
import '../conversation/view_once_bubble.dart' show viewOnceLabel;
import '../groups/invite_pages.dart';
import '../nearby/nearby_widgets.dart';
import '../prompts/prompt_card.dart' show promptPreview;
import '../stories/story_rings.dart';
import '../polls/poll_card.dart' show pollPreview;

List<Conversation> sortConversations(Iterable<Conversation> list) => list.toList()
  ..sort((a, b) {
    if (a.pinned != b.pinned) return a.pinned ? -1 : 1;
    return b.sortTime.compareTo(a.sortTime);
  });

class ChatsPane extends ConsumerStatefulWidget {
  const ChatsPane({super.key});

  @override
  ConsumerState<ChatsPane> createState() => _ChatsPaneState();
}

class _ChatsPaneState extends ConsumerState<ChatsPane> {
  final _search = TextEditingController();
  String get _q => _search.text.trim().toLowerCase();

  // The tabs follow the chat folders (changed here, in Settings or on another device).
  void _foldersChanged() {
    if (mounted) setState(() {});
  }

  /// The chats shown under "Nearby": only while there is no internet (state/nearby.dart).
  bool _near(Conversation c) => nearbyState.value.offline && nearbyState.value.isNear(c);

  @override
  void initState() {
    super.initState();
    chatFolders.addListener(_foldersChanged);
    nearbyState.addListener(_foldersChanged);
  }

  @override
  void dispose() {
    chatFolders.removeListener(_foldersChanged);
    nearbyState.removeListener(_foldersChanged);
    _search.dispose();
    super.dispose();
  }

  void _more() {
    showActionSheet(context, actions: [
      SheetAction(
        label: context.t(dndActive() ? 'dnd.turnOff' : 'dnd.menu'),
        icon: 'moon',
        onTap: () => unawaited(toggleDnd(context)),
      ),
      SheetAction(label: context.t('newGroup.title'), icon: 'users', onTap: openNewGroup),
      SheetAction(label: context.t('mobile.conf.listTitle'), icon: 'video', onTap: openConferences),
      SheetAction(label: context.t('qr.myCode'), icon: 'qr', onTap: () => openQr()),
      SheetAction(label: context.t('qr.scan'), icon: 'scan', onTap: () => openQr(tab: 'scan')),
      SheetAction(label: context.t('invite.joinTitle'), icon: 'link', onTap: () => openJoinLink(context)),
      SheetAction(label: context.t('star.title'), icon: 'star', onTap: () => openStarred(context)),
      SheetAction(label: context.t('chats.filter.archived'), icon: 'archive', onTap: () => store.set((d) => d.copyWith(chatFilter: 'archived'))),
      SheetAction(label: context.t('mobile.lockNow'), icon: 'lock', hidden: !canLockNow, onTap: lockNow),
      SheetAction(label: context.t('settings.title'), icon: 'gear', onTap: () => openSettingsSection('account')),
    ]);
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final conversations = ref.watch(storeProvider.select((s) => s.conversations));
    final filter = ref.watch(storeProvider.select((s) => s.chatFilter));
    final dndUntil = ref.watch(prefsProvider.select((p) => p.dndUntil));
    final q = _q;
    // Empty direct chats are not listed until they have a message; a search still finds them.
    // A call link's group is listed with the calls instead (features/calls/call_links.dart).
    final all = (q.isNotEmpty ? conversations.values : conversations.values.where((c) => !c.isEmptyChat)).where((c) => !c.callLink);
    final archivedCount = all.where((c) => c.archived).length;
    final requestCount = all.where((c) => c.isRequest).length;
    final folders = chatFolders.value;
    // A filter left pointing to a folder removed (here or on another device) shows everything.
    final folder = folderOfFilter(filter, folders.folders);
    final current = filter.startsWith('folder:') && folder == null ? 'all' : filter;
    final now = DateTime.now().millisecondsSinceEpoch;
    Iterable<Conversation> out;
    if (q.isNotEmpty) {
      final digits = q.replaceAll(' ', '');
      // Note to Self is found by its name in English too, and comes first (sorted below).
      out = all.where((c) => c.title.toLowerCase().contains(q) || (c.noteToSelf && 'note to self'.contains(q)) || (c.peerNumber?.contains(digits) ?? false));
    } else if (current == 'archived') {
      out = all.where((c) => c.archived);
    } else if (current == 'requests') {
      out = all.where((c) => c.isRequest);
    } else if (folder != null) {
      out = all.where((c) => inFolder(folder, c, now: now));
    } else {
      out = all.where((c) => !c.archived);
    }
    final sorted = sortConversations(out);
    final list = q.isEmpty ? sorted : [...sorted.where((c) => c.noteToSelf), ...sorted.where((c) => !c.noteToSelf)];

    final near = q.isEmpty ? list.where(_near).toList() : const <Conversation>[];
    final far = near.isEmpty ? list : list.where((c) => !_near(c)).toList();
    // The mark also shows with internet, on the chat's usual place.
    Widget row(Conversation c) =>
        SwipeChatRow(key: ValueKey(c.id), conv: c, child: ChatListItem(conv: c, nearby: nearbyState.value.isLinked(c)));
    // What stands above the chats out of range: the ones nearby and the two labels.
    final top = <Widget>[
      if (near.isNotEmpty) ...[
        NearbyLabel(key: const ValueKey('nearby-label'), count: near.length),
        for (final c in near) row(c),
        if (far.isNotEmpty) SectionLabel(context.t('mobile.nearby.outOfRange'), key: const ValueKey('nearby-far')),
      ],
    ];

    Widget chip(String key, String label, [int count = 0]) {
      final active = current == key;
      final f = folderOfFilter(key, folders.folders);
      return Padding(
        padding: const EdgeInsets.only(right: 6),
        child: Tap(
          onTap: () => store.set((d) => d.copyWith(chatFilter: key)),
          // A folder's tab: long press edits it.
          onLongPress: f == null ? null : () => openFolderEditor(context, folder: f),
          color: active ? t.accentSoft : t.sunk,
          radius: t.chipRadius(32),
          child: Container(
            height: 32,
            padding: const EdgeInsets.symmetric(horizontal: 13),
            alignment: Alignment.center,
            child: Row(mainAxisSize: MainAxisSize.min, children: [
              Text(label, style: ts(13.5, weight: 600, color: active ? t.accentText : t.muted)),
              if (count > 0) ...[
                const SizedBox(width: 6),
                Text('$count', style: ts(11.5, weight: 600, color: (active ? t.accentText : t.muted).withValues(alpha: .75))),
              ],
            ]),
          ),
        ),
      );
    }

    return StoryRings(child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Padding(
        padding: const EdgeInsets.fromLTRB(20, 18, 16, 12),
        child: Row(children: [
          Expanded(child: Text(context.t('chats.title'), style: ts(25, weight: 750, color: t.ink, letterSpacing: -0.6))),
          if (dndUntil > 0) ...[
            Tooltip(
              message: '${context.t('dnd.on')} · ${dndUntilText(dndUntil, context.lang)}',
              child: Tap(
                onTap: () => unawaited(toggleDnd(context)),
                color: t.accentSoft,
                radius: BorderRadius.circular(999),
                child: Padding(
                  padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 5),
                  child: Row(mainAxisSize: MainAxisSize.min, children: [
                    AppIcon('moon', size: 14, color: t.accentText),
                    const SizedBox(width: 5),
                    Text(context.t('dnd.badge'), style: ts(12, weight: 650, color: t.accentText)),
                  ]),
                ),
              ),
            ),
            const SizedBox(width: 6),
          ],
          // The notification profile on (state/notification_profiles.dart): tapping turns it off.
          ValueListenableBuilder<NotificationProfiles>(
            valueListenable: notificationProfiles,
            builder: (context, st, _) {
              final p = activeProfile(st);
              if (p == null || st.active == null) return const SizedBox.shrink();
              return Padding(
                padding: const EdgeInsetsDirectional.only(end: 6),
                child: Tooltip(
                  message: '${context.t('notifProfiles.on')} · ${profileUntilText(st.active!.until)}',
                  child: Tap(
                    onTap: () => unawaited(toggleProfile(context, p)),
                    color: t.accentSoft,
                    radius: BorderRadius.circular(999),
                    semanticLabel: context.t('notifProfiles.turnOff'),
                    child: Padding(
                      padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 5),
                      child: Text(profileLabel(p), maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(12, weight: 650, color: t.accentText)),
                    ),
                  ),
                ),
              );
            },
          ),
          const NoticesBell(),
          const SizedBox(width: 4),
          // The one action to find at a glance: filled and round, unlike its neighbours.
          IconBtn('plus', size: 38, iconSize: 21, round: true, bg: t.accent, color: t.onAccent, tooltip: context.t('newChat.title'), onPressed: openNewChat),
          const SizedBox(width: 4),
          IconBtn('more', size: 38, iconSize: 19, tooltip: context.t('common.more'), onPressed: _more),
        ]),
      ),
      Padding(
        padding: const EdgeInsets.symmetric(horizontal: 16),
        child: SearchBox(controller: _search, hint: context.t('chats.search'), onChanged: (_) => setState(() {})),
      ),
      if (q.isEmpty)
        SizedBox(
          height: 56,
          child: ListView(
            scrollDirection: Axis.horizontal,
            padding: const EdgeInsets.fromLTRB(16, 12, 10, 12),
            children: [
              chip('all', context.t('chats.filter.all')),
              // Message requests get their own filter while there are any (they also stay in "all").
              if (requestCount > 0 || current == 'requests') chip('requests', context.t('chats.filter.requests'), requestCount),
              // The user's folders (state/chat_folders.dart; the starting ones are Unread and Groups).
              for (final f in folders.folders)
                chip('folder:${f.id}', '${f.emoji != null ? '${f.emoji} ' : ''}${folderName(f, context.t)}', folderUnread(f, all, now: now)),
              chip('archived', context.t('chats.filter.archived'), archivedCount),
              if (folders.folders.length < folders.max)
                Tooltip(
                  message: context.t('folders.new'),
                  child: Tap(
                    onTap: () => openFolderEditor(context),
                    color: t.sunk,
                    radius: t.chipRadius(32),
                    semanticLabel: context.t('folders.new'),
                    child: Container(height: 32, width: 38, alignment: Alignment.center, child: AppIcon('plus', size: 15, color: t.muted)),
                  ),
                ),
            ],
          ),
        )
      else
        const SizedBox(height: 8),
      if (q.isEmpty) const NearbyNotice(),
      Expanded(
        child: q.isNotEmpty
            ? _SearchResults(query: q, conversations: list)
            : list.isEmpty
                ? _EmptyList(filter: current)
                : ListView.builder(
                    padding: const EdgeInsets.only(bottom: 8),
                    itemCount: top.length + far.length + 1,
                    itemBuilder: (context, i) => i < top.length
                        ? top[i]
                        : i == top.length + far.length
                            ? const LockNote(padding: EdgeInsets.fromLTRB(20, 18, 20, 8))
                            : row(far[i - top.length]),
                  ),
      ),
      const TransferBar(),
    ]));
  }
}

class SearchBox extends StatelessWidget {
  const SearchBox({super.key, required this.controller, required this.hint, this.onChanged, this.autofocus = false});

  final TextEditingController controller;
  final String hint;
  final ValueChanged<String>? onChanged;
  final bool autofocus;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return Container(
      height: 42,
      padding: const EdgeInsets.only(left: 14, right: 6),
      decoration: BoxDecoration(color: t.sunk, borderRadius: t.inputRadius(42)),
      child: Row(children: [
        AppIcon('search', size: 17, color: t.muted),
        const SizedBox(width: 10),
        Expanded(
          child: TextField(
            enableIMEPersonalizedLearning: imePersonalizedLearning,
            controller: controller,
            autofocus: autofocus,
            onChanged: onChanged,
            style: ts(14.5, color: t.ink),
            decoration: InputDecoration(
              isDense: true,
              border: InputBorder.none,
              hintText: hint,
              hintStyle: ts(14.5, color: t.ink.withValues(alpha: .5)),
              contentPadding: EdgeInsets.zero,
            ),
          ),
        ),
        if (controller.text.isNotEmpty)
          IconBtn('x', size: 28, iconSize: 15, round: true, color: t.muted, tooltip: context.t('common.clear'), onPressed: () {
            controller.clear();
            onChanged?.call('');
          }),
      ]),
    );
  }
}

class LockNote extends StatelessWidget {
  const LockNote({super.key, this.padding = EdgeInsets.zero, this.text});
  final EdgeInsetsGeometry padding;
  final String? text;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return Padding(
      padding: padding,
      child: Row(mainAxisAlignment: MainAxisAlignment.center, children: [
        AppIcon('lock', size: 13, color: t.faint),
        const SizedBox(width: 6),
        Flexible(child: Text(text ?? context.t('chats.e2eFooter'), textAlign: TextAlign.center, style: ts(12, color: t.faint))),
      ]),
    );
  }
}

/// Bell on the chat list header: the notices from the server operator, with a dot while some
/// are unread. Hidden when the core does not support notices (older core).
class NoticesBell extends StatelessWidget {
  const NoticesBell({super.key});

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return ValueListenableBuilder<NoticesState>(
      valueListenable: noticesState,
      builder: (context, s, _) {
        if (!s.supported) return const SizedBox.shrink();
        final title = context.t('mobile.notices.title');
        return Padding(
          padding: const EdgeInsetsDirectional.only(end: 4),
          child: Stack(clipBehavior: Clip.none, children: [
            IconBtn('bell', size: 38, iconSize: 19, tooltip: s.unread > 0 ? '$title · ${context.t('mobile.notices.new')}' : title, onPressed: openNotices),
            if (s.unread > 0)
              PositionedDirectional(
                top: 7,
                end: 8,
                child: IgnorePointer(
                  child: Container(
                    key: const ValueKey('notices-dot'),
                    width: 9,
                    height: 9,
                    decoration: BoxDecoration(color: t.danger, shape: BoxShape.circle, border: Border.all(color: t.pane, width: 1.5)),
                  ),
                ),
              ),
          ]),
        );
      },
    );
  }
}

class _EmptyList extends StatelessWidget {
  const _EmptyList({required this.filter});
  final String filter;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return Padding(
      padding: const EdgeInsets.fromLTRB(24, 40, 24, 24),
      child: Column(children: [
        Text(context.t(filter.startsWith('folder:') ? 'chats.empty.folder' : 'chats.empty.$filter'), textAlign: TextAlign.center, style: ts(14, color: t.muted)),
        if (filter != 'all') ...[
          const SizedBox(height: 10),
          LinkBtn(label: context.t('chats.showAll'), onPressed: () => store.set((d) => d.copyWith(chatFilter: 'all'))),
        ],
      ]),
    );
  }
}

/// Status ticks of an outgoing message: clock, one check, two checks.
class StatusTicks extends StatelessWidget {
  const StatusTicks({super.key, required this.status, this.size = 15, required this.color, required this.readColor});

  final String status;
  final double size;
  final Color color;
  final Color readColor;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    if (status == 'failed') return AppIcon('alert', size: size, color: t.danger, semanticLabel: context.t('status.failed'));
    final name = status == 'pending' ? 'clock' : status == 'sent' ? 'check' : 'checks';
    return AppIcon(name,
        size: status == 'pending' ? size - 3 : size, color: status == 'read' ? readColor : color, semanticLabel: context.t('status.$status'));
  }
}

String? typingText(BuildContext context, Conversation conv, Map<String, TypingEntry>? typing) {
  final names = typing?.values.map((x) => x.name).toList() ?? const [];
  if (names.isEmpty) return null;
  if (!conv.isGroup) return context.t('presence.typing');
  if (names.length == 1) return context.t('presence.typingName', args: {'name': names.first});
  return context.t('presence.typingMany', count: names.length);
}

class ChatListItem extends ConsumerWidget {
  const ChatListItem({super.key, required this.conv, this.onTap, this.showPreviewOf, this.nearby = false});

  final Conversation conv;
  final VoidCallback? onTap;

  /// Search result: show this message instead of the last one.
  final (Message, String)? showPreviewOf;

  /// The contact's phone is near: the mark on the avatar.
  final bool nearby;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final t = context.tk;
    final lang = context.lang;
    final verified = ref.watch(storeProvider.select((s) => conv.peerAccountId == null ? false : (s.contacts[conv.peerAccountId]?.verified ?? false)));
    final official = ref.watch(storeProvider.select((s) => conversationOfficial(conv, s.contacts)));
    // A direct chat whose person has a story: true while something in it is new, null without one.
    final peer = conv.isGroup || conv.noteToSelf || showPreviewOf != null ? null : conv.peerAccountId;
    final peerBlocked = conv.blocked || ref.watch(storeProvider.select((s) => peer != null && (s.contacts[peer]?.blocked ?? false)));
    final story = peer == null || peerBlocked ? null : StoryRings.of(context, peer);
    final typing = typingText(context, conv, ref.watch(storeProvider.select((s) => s.typing[conv.id])));
    final muted = conv.isMuted();
    final last = conv.lastMessage;
    final unread = conv.unreadCount;
    final isUnread = conv.isUnread;
    // A chat that started through an alias: "via @alias" (ours) or "@alias" (theirs).
    final aliasTag = aliasTagText(context, conv);

    Widget? lead;
    InlineSpan preview;
    int? time = last?.sentAt;
    final sp = showPreviewOf;
    if (conv.locked) {
      // Neither what was written nor who is writing now.
      lead = Padding(padding: const EdgeInsets.only(right: 5), child: AppIcon('lock', size: 14, color: t.faint));
      preview = TextSpan(text: context.t('chatLock.locked'));
    } else if (sp != null) {
      final m = sp.$1;
      time = m.sentAt;
      final prefix = m.outgoing ? '${context.t('common.you')}: ' : conv.isGroup ? '${isolate(m.senderName)}: ' : '';
      final text = m.isViewOnce
          ? viewOnceLabel(m.kind, lang)
          : previewText(m.kind, m.text, lang, mediaExpired: m.attachments.any((a) => a.isExpired), note: m.isVideoNote);
      preview = TextSpan(children: [TextSpan(text: prefix), ..._highlight(text, sp.$2, t.ink)]);
    } else if (typing != null) {
      preview = TextSpan(text: typing, style: ts(14, weight: 600, color: t.accentText));
    } else if (conv.draft != null && conv.draft!.isNotEmpty) {
      preview = TextSpan(children: [
        TextSpan(text: '${context.t('chat.draft')} ', style: ts(14, weight: 600, color: t.danger)),
        TextSpan(text: conv.draft),
      ]);
    } else if (last != null) {
      final text = last.deleted
          ? context.t(last.outgoing ? 'message.deletedByYou' : 'message.deleted')
          : last.kind == 'system'
              ? (last.system != null && systemText(last.system!, lang).isNotEmpty
                  ? systemText(last.system!, lang)
                  : context.t('message.groupEvent'))
              : last.viewOnce
                  ? viewOnceLabel(last.kind, lang)
                  : last.prompt != null
                      ? promptPreview(last.text)
                      : last.poll
                          ? pollPreview(last.text)
                          : previewText(last.kind, last.text, lang, mediaExpired: last.mediaExpired, note: last.note);
      final prefix = conv.isGroup && !last.deleted && last.kind != 'system' && !last.outgoing && (last.senderName?.isNotEmpty ?? false)
          ? '${last.senderName!.split(' ').first}: '
          : '';
      if (last.outgoing && !last.deleted && last.kind != 'system') {
        lead = Padding(
          padding: const EdgeInsets.only(right: 5),
          child: StatusTicks(status: last.status, size: 16, color: t.faint, readColor: t.accentText),
        );
      }
      preview = TextSpan(
        style: last.deleted ? const TextStyle(fontStyle: FontStyle.italic) : null,
        children: [
          if (prefix.isNotEmpty) TextSpan(text: prefix, style: ts(14, weight: 500, color: t.ink)),
          TextSpan(text: text),
        ],
      );
    } else {
      preview = const TextSpan(text: '');
    }

    final avatar = Avatar(name: conv.title, path: conv.avatarPath, seed: conv.id, size: 50, group: conv.isGroup, bot: conv.bot != null, note: conv.noteToSelf);
    final row = Padding(
      padding: EdgeInsets.symmetric(horizontal: t.rowMx),
      child: Tap(
        radius: BorderRadius.circular(t.rowRadius),
        onTap: onTap ?? () => openChat(conv.id),
        onLongPress: () => showActionSheet(context, title: conv.title, actions: listActions(context, conv)),
        padding: EdgeInsets.symmetric(horizontal: t.rowPx, vertical: 11),
        child: Row(children: [
          Stack(clipBehavior: Clip.none, children: [
            if (story == null) avatar else StoryAvatarRing(accountId: peer!, name: conv.title, fresh: story, child: avatar),
            // Disappearing messages on (like other messengers): visible before opening the chat.
            if (conv.disappearingSeconds > 0)
              Positioned(
                right: -2,
                top: nearby ? -2 : null,
                bottom: nearby ? null : -2,
                child: Semantics(
                  label: context.t('disappearing.title'),
                  child: Container(
                    width: 20,
                    height: 20,
                    decoration: BoxDecoration(color: t.ink, shape: BoxShape.circle, border: Border.all(color: t.pane, width: 2)),
                    child: Center(child: AppIcon('timer', size: 12, color: t.pane)),
                  ),
                ),
              ),
            if (nearby) const Positioned(right: -2, bottom: -2, child: NearbyMark()),
          ]),
          const SizedBox(width: 13),
          Expanded(
            child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
              Row(children: [
                Expanded(
                  child: Row(children: [
                    Flexible(child: Text(conv.title, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(15.5, weight: 650, color: t.ink))),
                    if (conv.bot != null) ...[const SizedBox(width: 6), const BotBadge(small: true)],
                    OfficialBadge(official, size: 15),
                    if (verified) ...[const SizedBox(width: 6), AppIcon('shield', size: 14, color: t.accentText, semanticLabel: context.t('safety.verified'))],
                    if (aliasTag != null)
                      Container(
                        key: const ValueKey('alias-tag'),
                        constraints: const BoxConstraints(maxWidth: 120),
                        padding: const EdgeInsets.only(left: 7),
                        child: Text(aliasTag, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(12, color: t.faint)),
                      ),
                  ]),
                ),
                if (time != null) ...[
                  const SizedBox(width: 6),
                  Text(formatListTime(time, lang), style: ts(12, weight: isUnread ? 700 : 500, color: isUnread ? t.accentText : t.faint)),
                ],
              ]),
              const SizedBox(height: 3),
              Row(children: [
                ?lead,
                if (conv.isRequest)
                  Container(
                    margin: const EdgeInsets.only(right: 6),
                    padding: const EdgeInsets.symmetric(horizontal: 7, vertical: 1),
                    decoration: BoxDecoration(color: t.accentSoft, borderRadius: BorderRadius.circular(999)),
                    child: Text(context.t(conv.isGroup ? 'request.groupBadge' : 'request.badge'), style: ts(11.5, weight: 650, color: t.accentText)),
                  ),
                Expanded(
                  child: Text.rich(preview, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(14, color: t.muted)),
                ),
                if (conv.blocked) ...[const SizedBox(width: 5), AppIcon('ban', size: 15, color: t.faint)],
                if (muted) ...[const SizedBox(width: 5), AppIcon('mute', size: 15, color: t.faint, semanticLabel: context.t('chat.muted'))],
                if (conv.pinned && !conv.archived) ...[const SizedBox(width: 5), AppIcon('pin', size: 15, color: t.faint, semanticLabel: context.t('chat.pinned'))],
                if (unread > 0 && sp == null && conv.unreadMentions > 0) ...[
                  const SizedBox(width: 5),
                  Semantics(
                    label: context.t('mention.unread'),
                    child: Container(
                      width: 21,
                      height: 21,
                      decoration: BoxDecoration(color: t.accent, borderRadius: BorderRadius.circular(999)),
                      alignment: Alignment.center,
                      child: Text('@', style: ts(12, weight: 700, color: t.onAccent, height: 1)),
                    ),
                  ),
                ],
                if (unread > 0 && sp == null) ...[
                  const SizedBox(width: 5),
                  Container(
                    constraints: const BoxConstraints(minWidth: 21),
                    height: 21,
                    padding: const EdgeInsets.symmetric(horizontal: 6),
                    decoration: BoxDecoration(color: muted ? t.faint : t.accent, borderRadius: BorderRadius.circular(999)),
                    alignment: Alignment.center,
                    child: Text(unread > 99 ? '99+' : '$unread', style: ts(11.5, weight: 700, color: muted ? t.pane : t.onAccent, height: 1)),
                  ),
                ]
                // Marked unread by hand: nothing to count.
                else if (isUnread && sp == null) ...[
                  const SizedBox(width: 5),
                  Semantics(
                    label: context.t('chats.filter.unread'),
                    child: Container(
                      key: const ValueKey('unread-dot'),
                      width: 12,
                      height: 12,
                      decoration: BoxDecoration(color: muted ? t.faint : t.accent, shape: BoxShape.circle),
                    ),
                  ),
                ],
              ]),
              // Our virtual assistant's state here (normally only known on the desktop running it).
              if (conv.assistantMode != null && sp == null) ...[
                const SizedBox(height: 5),
                Align(alignment: AlignmentDirectional.centerStart, child: AssistantModePill(mode: conv.assistantMode!)),
              ],
            ]),
          ),
        ]),
      ),
    );
    // Style "Monocrom": a hairline under each row.
    if (!t.rowLine) return row;
    return DecoratedBox(
      position: DecorationPosition.foreground,
      decoration: BoxDecoration(border: Border(bottom: BorderSide(color: t.line))),
      child: row,
    );
  }
}

List<InlineSpan> _highlight(String text, String query, Color ink) {
  final i = text.toLowerCase().indexOf(query.toLowerCase());
  if (i < 0 || query.isEmpty) return [TextSpan(text: text)];
  return [
    TextSpan(text: text.substring(0, i)),
    TextSpan(text: text.substring(i, i + query.length), style: TextStyle(color: ink, fontWeight: FontWeight.w700)),
    TextSpan(text: text.substring(i + query.length)),
  ];
}

class SectionLabel extends StatelessWidget {
  const SectionLabel(this.text, {super.key});
  final String text;

  @override
  Widget build(BuildContext context) => Padding(
        padding: const EdgeInsets.fromLTRB(20, 14, 20, 6),
        child: Text(text.toUpperCase(), style: ts(12, weight: 600, color: context.tk.muted, letterSpacing: .72)),
      );
}

class _SearchResults extends ConsumerStatefulWidget {
  const _SearchResults({required this.query, required this.conversations});
  final String query;
  final List<Conversation> conversations;

  @override
  ConsumerState<_SearchResults> createState() => _SearchResultsState();
}

class _SearchResultsState extends ConsumerState<_SearchResults> {
  Timer? _debounce;
  List<Message> _messages = const [];
  String _searched = '';
  FoundAccount? _found;

  /// A bot with the searched username, when no account has it.
  BotInfo? _bot;

  /// A 16-digit account number or a @username: worth asking the directory.
  static bool _isAccountQuery(String q) {
    final digits = q.replaceAll(RegExp(r'[\s-]'), '');
    if (RegExp(r'^\d{16}$').hasMatch(digits)) return true;
    // Phone numbers: international (+40..., 0040...) or national (07..., with our own country).
    final phoneDigits = q.replaceAll(RegExp(r'\D'), '').length;
    if (RegExp(r'^\+?[\d\s().-]+$').hasMatch(q) && RegExp(r'^(\+|0)').hasMatch(q) && phoneDigits >= 6 && phoneDigits <= 15) {
      return true;
    }
    return RegExp(r'^@?[a-z][a-z0-9_.]{2,31}$').hasMatch(q);
  }

  @override
  void initState() {
    super.initState();
    _schedule();
  }

  @override
  void didUpdateWidget(_SearchResults old) {
    super.didUpdateWidget(old);
    if (old.query != widget.query) _schedule();
  }

  @override
  void dispose() {
    _debounce?.cancel();
    super.dispose();
  }

  void _schedule() {
    _debounce?.cancel();
    _debounce = Timer(const Duration(milliseconds: 250), () async {
      final q = widget.query;
      if (q.length < 2) {
        if (mounted) {
          setState(() {
            _messages = const [];
            _found = null;
          });
        }
        return;
      }
      if (_isAccountQuery(q)) {
        backend.findAccount(q).then((f) async {
          // No account has this name: it may be a bot's (their names end in "bot").
          final name = q.trim().replaceFirst('@', '').toLowerCase();
          BotInfo? bot;
          if (f == null && looksLikeBotName(name)) {
            try {
              bot = await backend.botFind(name);
            } catch (_) {}
          }
          if (mounted && widget.query == q) {
            setState(() {
              _found = f;
              _bot = bot;
            });
          }
        }).catchError((Object _) {
          if (mounted) setState(() => _found = null);
        });
      } else if (_found != null) {
        setState(() => _found = null);
      }
      try {
        final res = await backend.searchMessages(q, limit: 50);
        if (mounted && widget.query == q) {
          setState(() {
            _messages = res;
            _searched = q;
          });
        }
      } catch (_) {}
    });
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final convs = ref.watch(storeProvider.select((s) => s.conversations));
    final msgs = _messages.where((m) => convs.containsKey(m.conversationId)).toList();
    final found = _found;
    return ListView(padding: const EdgeInsets.only(bottom: 8), children: [
      if (found != null) ...[
        SectionLabel(context.t('mobile.searchAccount')),
        _FoundAccountRow(found: found),
      ] else if (_bot != null && _isAccountQuery(widget.query)) ...[
        SectionLabel(context.t('mobile.searchAccount')),
        BotFoundRow(bot: _bot!),
      ],
      // Never written to yet: offered at the top, like in "New chat".
      if (matchesNoteToSelf(widget.query, context.t('noteToSelf.title')) && !widget.conversations.any((c) => c.noteToSelf)) const NoteToSelfRow(),
      if (widget.conversations.isNotEmpty) SectionLabel(context.t('chats.searchChats')),
      for (final c in widget.conversations) ChatListItem(conv: c),
      if (msgs.isNotEmpty) SectionLabel(context.t('chats.searchMessages')),
      for (final m in msgs)
        ChatListItem(
          conv: convs[m.conversationId]!,
          showPreviewOf: (m, _searched),
          onTap: () => openChat(m.conversationId, highlightId: m.id),
        ),
      if (widget.conversations.isEmpty && msgs.isEmpty && found == null)
        Padding(
          padding: const EdgeInsets.all(40),
          child: Text(context.t('chats.noResults'), textAlign: TextAlign.center, style: ts(14, color: t.muted)),
        ),
    ]);
  }
}

/// Account found in the directory by number or @username, with a "start chat" button.
class _FoundAccountRow extends StatefulWidget {
  const _FoundAccountRow({required this.found});
  final FoundAccount found;

  @override
  State<_FoundAccountRow> createState() => _FoundAccountRowState();
}

class _FoundAccountRowState extends State<_FoundAccountRow> {
  bool _busy = false;

  Future<void> _start() async {
    setState(() => _busy = true);
    final f = widget.found;
    try {
      Conversation c;
      try {
        c = await backend.openDirectConversation(f.accountId);
      } catch (_) {
        // Not a contact yet: add it from the directory first.
        final contact = await backend.addContactByQuery(f.username != null ? '@${f.username}' : f.number);
        store.upsertContact(contact);
        c = await backend.openDirectConversation(contact.accountId);
      }
      store.upsertConversation(c);
      openChat(c.id);
    } catch (e) {
      notifyError(e);
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final f = widget.found;
    // Found through an alias with a name: the name on top (displayName already is that name),
    // "@alias" under it ([username] is then the alias).
    final sub = [if (f.username != null) '@${f.username}', formatAccountNumber(f.number)].join(' · ');
    return Padding(
      padding: EdgeInsets.symmetric(horizontal: t.rowMx),
      child: Padding(
        padding: EdgeInsets.symmetric(horizontal: t.rowPx, vertical: 10),
        child: Row(children: [
          Avatar(name: f.displayName, path: f.avatarPath, seed: f.accountId, size: 50),
          const SizedBox(width: 13),
          Expanded(
            child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
              Row(children: [
                Flexible(child: Text(f.displayName, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(15.5, weight: 650, color: t.ink))),
                OfficialBadge(f.official, size: 15),
              ]),
              Text(f.isMe ? context.t('mobile.itsYou') : sub, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(13, color: t.muted)),
            ]),
          ),
          if (!f.isMe) ...[
            const SizedBox(width: 8),
            Btn(label: context.t('mobile.startChat'), icon: 'chat', height: 36, fontSize: 13, expand: false, busy: _busy, onPressed: _start),
          ],
        ]),
      ),
    );
  }
}

/// Whether a search matches "Note to Self" (in the app's language, or in English).
bool matchesNoteToSelf(String query, String title) {
  final q = query.trim().toLowerCase();
  return q.isNotEmpty && (title.toLowerCase().contains(q) || 'note to self'.contains(q));
}

/// "Note to Self": a conversation with ourselves, synced to our own linked devices only.
class NoteToSelfRow extends StatelessWidget {
  const NoteToSelfRow({super.key});

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return Tap(
      key: const ValueKey('note-to-self'),
      onTap: () => openNoteToSelf(),
      padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 10),
      child: Row(children: [
        Avatar(name: context.t('noteToSelf.title'), seed: 'note-to-self', size: 44, note: true),
        const SizedBox(width: 12),
        Expanded(
          child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
            Text(context.t('noteToSelf.title'), style: ts(15, weight: 650, color: t.ink)),
            Text(context.t('noteToSelf.hint'), maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(13, color: t.muted)),
          ]),
        ),
      ]),
    );
  }
}
