// Dialogs and menu actions that apply to a whole conversation (chat list long press, conversation
// header menu, info pane). Port of app/src/features/chats/dialogs.tsx.

import 'dart:async';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../app/globals.dart';
import '../../app/nav.dart' show openChat;
import '../../core/backend.dart' show parseError;
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../services/files.dart';
import '../../services/media.dart';
import '../../state/actions.dart';
import '../../state/notification_profiles.dart' show ringsWhileMuted;
import '../../state/store.dart' show storeProvider;
import '../../state/unread.dart';
import '../../theme/app_theme.dart';
import '../../util/chat_export.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/toast.dart';
import '../../widgets/ui.dart';
import '../lock/chat_lock.dart' show askUnlockChat;
import 'folders.dart' show showAddToFolder;
import 'report_sheet.dart';
import '../../util/format.dart' show kDisappearingOptions;

const _hour = 3600000;

Future<void> openMuteDialog(BuildContext context, Conversation conv) async {
  final v = await showOptions(
    context,
    title: context.t('chat.mute.title'),
    description: context.t('chat.mute.description'),
    initial: '8h',
    options: [('8h', context.t('chat.mute.h8')), ('1w', context.t('chat.mute.w1')), ('always', context.t('chat.mute.always'))],
  );
  if (v == null) return;
  final now = DateTime.now().millisecondsSinceEpoch;
  final until = v == 'always' ? -1 : now + (v == '8h' ? 8 * _hour : 7 * 24 * _hour);
  await patchConversation(conv.id, ConversationSettingsPatch(setMuted: true, mutedUntil: until));
}

Future<void> toggleMute(BuildContext context, Conversation conv) async {
  if (conv.isMuted()) {
    await patchConversation(conv.id, const ConversationSettingsPatch(setMuted: true, mutedUntil: null));
  } else {
    await openMuteDialog(context, conv);
  }
}

/// A muted chat's exceptions (crates/chat-core/src/engine/chat_alerts.rs): @mentions of us,
/// replies to our messages, mentions of everyone and calls can still notify. Synced to our other devices.
Future<void> openMuteExceptions(BuildContext context, Conversation conv) => showAppDialog<void>(
      context,
      title: context.t('chat.exceptions.title'),
      builder: (ctx) => Consumer(builder: (ctx, ref, _) {
        final c = ref.watch(storeProvider.select((s) => s.conversations[conv.id])) ?? conv;
        final calls = ringsWhileMuted(c);
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Text(ctx.t('chat.exceptions.hint'), style: ts(13.5, color: ctx.tk.muted, height: 1.45)),
          const SizedBox(height: 12),
          ListCard(children: [
            ToggleRow(
              icon: 'user',
              label: ctx.t('chat.exceptions.mentions'),
              on: c.notifyMentions,
              onToggle: () => unawaited(patchConversation(c.id, ConversationSettingsPatch(notifyMentions: !c.notifyMentions))),
            ),
            if (c.isGroup)
              ToggleRow(
                icon: 'users',
                label: ctx.t('chat.exceptions.everyone'),
                on: c.notifyEveryone,
                onToggle: () => unawaited(patchConversation(c.id, ConversationSettingsPatch(notifyEveryone: !c.notifyEveryone))),
              ),
            ToggleRow(
              icon: 'reply',
              label: ctx.t('chat.exceptions.replies'),
              on: c.notifyReplies,
              onToggle: () => unawaited(patchConversation(c.id, ConversationSettingsPatch(notifyReplies: !c.notifyReplies))),
            ),
            ToggleRow(
              icon: 'phone',
              label: ctx.t('chat.exceptions.calls'),
              on: calls,
              onToggle: () => unawaited(patchConversation(c.id, ConversationSettingsPatch(ringCalls: !calls))),
            ),
          ]),
          const SizedBox(height: 12),
          DialogActions(children: [Btn(label: ctx.t('common.ok'), height: 42, expand: false, onPressed: () => Navigator.of(ctx).pop())]),
        ]);
      }),
    );

/// The chat opened with "Peek" (read without receipts until it is left), if any.
String? _peekedChat;

/// Peek (long press in the chat list): opens a chat without sending read receipts or marking it
/// read on our other devices; leaving it ends that (a chat already read without receipts keeps
/// the mode).
Future<void> peekChat(Conversation conv) async {
  if (!conv.readIncognito) {
    final ok = await attempt(() async {
      await backend.setReadIncognito(conv.id, true);
      return true;
    });
    if (ok != true) return;
    _peekedChat = conv.id;
  }
  // Already on screen (a wide layout): only the mode changes.
  if (appData.activeId != conv.id) openChat(conv.id);
}

/// The conversation page closed: a peek ends there (the chat stays unread).
void endPeek(String conversationId) {
  if (_peekedChat != conversationId) return;
  _peekedChat = null;
  unawaited(backend.setReadIncognito(conversationId, false).catchError((_) {}));
}

/// Reading without receipts on or off; turned off in the open chat, the chat is read now.
Future<void> setChatIncognito(String conversationId, bool on) async {
  final ok = await attempt(() async {
    await backend.setReadIncognito(conversationId, on);
    return true;
  });
  if (ok != true) return;
  if (_peekedChat == conversationId) _peekedChat = null;
  if (!on && appData.activeId == conversationId) unawaited(backend.markRead(conversationId).catchError((_) {}));
}

SheetAction incognitoAction(BuildContext context, Conversation conv) => SheetAction(
      label: context.t(conv.readIncognito ? 'chat.incognito.menuOff' : 'chat.incognito.turnOn'),
      icon: 'eyeoff',
      hidden: conv.noteToSelf,
      onTap: () => unawaited(setChatIncognito(conv.id, !conv.readIncognito)),
    );

/// Turns the chat lock on, after saying what it does and what it does not, or off, once unlocked.
Future<void> toggleChatLock(BuildContext context, Conversation conv) async {
  if (conv.locked) {
    if (await askUnlockChat(context, [conv])) await patchConversation(conv.id, const ConversationSettingsPatch(locked: false));
    return;
  }
  final ok = await showConfirm(
    context,
    title: context.t('chatLock.title'),
    body: context.t('chatLock.body'),
    confirmLabel: context.t('chatLock.lock'),
    danger: false,
  );
  if (ok) await patchConversation(conv.id, const ConversationSettingsPatch(locked: true));
}

SheetAction lockAction(BuildContext context, Conversation conv) => SheetAction(
      label: context.t(conv.locked ? 'chatLock.turnOff' : 'chatLock.lock'),
      icon: 'lock',
      onTap: () => unawaited(toggleChatLock(context, conv)),
    );

SheetAction exceptionsAction(BuildContext context, Conversation conv) => SheetAction(
      label: context.t('chat.exceptions.title'),
      icon: 'bell',
      hidden: !conv.isMuted(),
      onTap: () => unawaited(openMuteExceptions(context, conv)),
    );

Future<void> openDisappearingDialog(BuildContext context, Conversation conv) async {
  final v = await showOptions(
    context,
    title: context.t('disappearing.title'),
    description: context.t('disappearing.description'),
    initial: '${conv.disappearingSeconds}',
    options: [for (final (secs, key) in kDisappearingOptions) ('$secs', context.t('disappearing.$key'))],
  );
  if (v == null) return;
  await patchConversation(conv.id, ConversationSettingsPatch(disappearingSeconds: int.parse(v)));
}

/// Asks for the account password (checked) before a destructive "for everyone" action;
/// returns it, or null when cancelled. The core checks it again.
Future<String?> _askPassword(BuildContext context, {required String title, required String confirmLabel}) {
  final pw = TextEditingController();
  return showAppDialog<String>(context, title: title, builder: (ctx) {
    String? error;
    var busy = false;
    return StatefulBuilder(builder: (ctx, setState) {
      Future<void> submit() async {
        setState(() {
          busy = true;
          error = null;
        });
        try {
          if (await backend.verifyPassword(pw.text)) {
            if (ctx.mounted) Navigator.of(ctx).pop(pw.text);
            return;
          }
          setState(() => error = tr('password.wrong'));
        } catch (e) {
          setState(() => error = errorText(e));
        } finally {
          if (ctx.mounted) setState(() => busy = false);
        }
      }

      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        AppField(
          controller: pw,
          label: ctx.t('password.confirmAction'),
          password: true,
          error: error,
          onChanged: (_) => setState(() {}),
          onSubmitted: (_) => pw.text.isEmpty ? null : submit(),
        ),
        const SizedBox(height: 18),
        DialogActions(children: [
          Btn(label: ctx.t('common.cancel'), kind: BtnKind.secondary, height: 42, expand: false, onPressed: () => Navigator.of(ctx).pop()),
          Btn(label: confirmLabel, kind: BtnKind.danger, height: 42, expand: false, busy: busy, onPressed: pw.text.isEmpty ? null : submit),
        ]),
      ]);
    });
  });
}

/// Deletes the chat (only here, or also for the other side); returns true when deleted.
Future<bool> confirmDeleteChat(BuildContext context, Conversation conv) async {
  // An active group can only be cleared: deleting it would lose the group.
  if (conv.isGroup && !conv.left) {
    await confirmClearChat(context, conv);
    return false;
  }
  final self = !conv.isGroup && conv.peerAccountId == appData.appState?.account?.accountId;
  var everyone = false;
  if ((conv.isGroup && conv.left) || self) {
    final ok = await showConfirm(
      context,
      title: context.t('chat.delete.title', args: {'name': conv.title}),
      body: context.t('chat.delete.body'),
      confirmLabel: context.t('chat.delete.confirm'),
    );
    if (!ok) return false;
  } else {
    final v = await showOptions(
      context,
      title: context.t('chat.delete.title', args: {'name': conv.title}),
      description: context.t('chat.delete.forBothHint', args: {'name': conv.title}),
      initial: 'me',
      options: [
        ('me', context.t('chat.delete.forMe')),
        ('everyone', context.t('chat.delete.forBoth', args: {'name': conv.title})),
      ],
    );
    if (v == null) return false;
    everyone = v == 'everyone';
  }
  // The choice above is the confirmation, for the other side too: no password.
  final done = await attempt(() async {
    if (everyone) {
      await backend.deleteConversationForEveryone(conv.id);
    } else {
      await backend.deleteConversation(conv.id);
    }
    return true;
  });
  if (done == true) store.removeConversation(conv.id);
  return done == true;
}

/// An ended group: the member leaves it and its chat goes from this device.
Future<bool> confirmDeleteEndedGroup(BuildContext context, Conversation conv) async {
  final ok = await showConfirm(
    context,
    title: context.t('chat.delete.title', args: {'name': conv.title}),
    body: context.t('chat.delete.body'),
    confirmLabel: context.t('chat.delete.confirm'),
  );
  if (!ok) return false;
  final done = await attempt(() async {
    await backend.deleteEndedGroup(conv.id);
    return true;
  });
  if (done == true) store.removeConversation(conv.id);
  return done == true;
}

Future<void> confirmClearChat(BuildContext context, Conversation conv) async {
  final group = conv.isGroup && !conv.left;
  var everyone = false;
  // Group admins can also clear the history for every member.
  if (group && appData.groups[conv.id]?.myRole == 'admin') {
    final v = await showOptions(
      context,
      title: context.t('chat.clear.title'),
      description: context.t('chat.clear.forGroupHint'),
      initial: 'me',
      options: [('me', context.t('chat.clear.forMe')), ('everyone', context.t('chat.clear.forGroup'))],
    );
    if (v == null) return;
    everyone = v == 'everyone';
  } else {
    final ok = await showConfirm(
      context,
      title: context.t('chat.clear.title'),
      body: context.t(group ? 'chat.clear.groupBody' : 'chat.clear.body'),
      confirmLabel: context.t('chat.clear.confirm'),
    );
    if (!ok) return;
  }
  final password = everyone && context.mounted
      ? await _askPassword(context, title: context.t('chat.clear.title'), confirmLabel: context.t('chat.clear.confirm'))
      : null;
  if (everyone && password == null) return;
  final done = await attempt(() async {
    if (password != null) {
      await backend.clearGroupForEveryone(conv.id, password);
    } else {
      await backend.clearConversation(conv.id);
    }
    return true;
  });
  if (done != true) return;
  store.clearConvMessages(conv.id);
  // Clearing for everyone leaves a notice.
  if (everyone) await loadMessages(conv.id);
}

Future<void> confirmBlock(BuildContext context, String accountId, String name, bool block) async {
  if (!block) {
    await setBlocked(accountId, false);
    return;
  }
  final ok = await showConfirm(
    context,
    title: context.t('chat.block.title', args: {'name': name}),
    body: context.t('chat.block.body'),
    confirmLabel: context.t('chat.block.confirm'),
  );
  if (ok) await setBlocked(accountId, true);
}

/// Asks why, then reports the account to the server for review and blocks it.
Future<void> confirmReportSpam(BuildContext context, String accountId) async {
  final report = await showReportSheet(context);
  if (report == null || !context.mounted) return;
  final reported = context.t('security.reported');
  final c = await attempt(
    () => backend.reportSpam(accountId, reason: report.reason, comment: report.comment, includeMessages: report.includeMessages),
  );
  if (c != null) {
    store.upsertContact(c);
    notifyOk(reported);
  }
}

Future<void> confirmLeaveGroup(BuildContext context, Conversation conv) async {
  final ok = await showConfirm(
    context,
    title: context.t('group.leave.title', args: {'name': conv.title}),
    body: context.t('group.leave.body'),
    confirmLabel: context.t('group.leave.confirm'),
  );
  if (ok) await attempt(() => backend.leaveGroup(conv.id));
}

const _exportPage = 500;

/// Every message of a conversation, oldest first (the order the conversation shows them in).
Future<List<Message>> loadAllMessages(String conversationId) async {
  final seen = <String>{};
  final all = <Message>[];
  int? before;
  while (true) {
    final page = await backend.getMessages(conversationId, before: before, limit: _exportPage);
    final fresh = page.where((m) => seen.add(m.id)).toList();
    all.addAll(fresh);
    if (page.length < _exportPage || fresh.isEmpty) break;
    // Pages are cut by arrival time; messages that arrived in the same millisecond as the
    // last one are asked for again rather than lost (duplicates are dropped above).
    before = page.map((m) => m.receivedAt).reduce((a, b) => a < b ? a : b) + 1;
  }
  return all.reversed.toList();
}

/// "Export chat": the file leaves the app unencrypted, so the dialog says so first. Returns
/// "text", "media" or null when cancelled.
Future<String?> _askExport(BuildContext context, Conversation conv) {
  return showAppDialog<String>(context, title: context.t('chat.export.title', args: {'name': conv.title}), builder: (ctx) {
    var value = 'text';
    return StatefulBuilder(builder: (ctx, setState) {
      final t = ctx.tk;
      Widget option(String v, String label, String hint) => Tap(
            onTap: () => setState(() => value = v),
            radius: BorderRadius.circular(10),
            padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 10),
            child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
              Padding(padding: const EdgeInsets.only(top: 1), child: RadioDot(on: value == v)),
              const SizedBox(width: 12),
              Expanded(
                child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                  Text(label, style: ts(14.5, weight: 550, color: t.ink)),
                  const SizedBox(height: 2),
                  Text(hint, style: ts(12.5, color: t.muted, height: 1.4)),
                ]),
              ),
            ]),
          );
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Container(
          padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
          decoration: BoxDecoration(
            color: t.danger.withValues(alpha: 0.09),
            border: Border.all(color: t.danger.withValues(alpha: 0.35)),
            borderRadius: BorderRadius.circular(10),
          ),
          child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
            AppIcon('alert', size: 18, color: t.danger),
            const SizedBox(width: 10),
            Expanded(child: Text(ctx.t('chat.export.warning'), style: ts(13.5, color: t.danger, height: 1.4))),
          ]),
        ),
        const SizedBox(height: 8),
        option('text', ctx.t('chat.export.textOnly'), ctx.t('chat.export.textOnlyHint')),
        option('media', ctx.t('chat.export.withMedia'), ctx.t('chat.export.withMediaHint')),
        const SizedBox(height: 12),
        DialogActions(children: [
          Btn(label: ctx.t('common.cancel'), kind: BtnKind.secondary, height: 42, expand: false, onPressed: () => Navigator.of(ctx).pop()),
          Btn(label: ctx.t('chat.export.confirm'), height: 42, expand: false, onPressed: () => Navigator.of(ctx).pop(value)),
        ]),
      ]);
    });
  });
}

/// Writes the conversation to a temporary file (text, or an archive with the media) and hands
/// it to the system's share sheet; the file is removed afterwards.
Future<void> exportChat(BuildContext context, Conversation conv) async {
  // The file can be read without any password: a locked chat is unlocked first.
  if (!await askUnlockChat(context, [conv]) || !context.mounted) return;
  final lang = context.lang;
  final choice = await _askExport(context, conv);
  if (choice == null) return;
  final withMedia = choice == 'media';
  final base = exportBaseName(conv.title);
  notifyOk(translate(lang, 'chat.export.working'));
  File? out;
  try {
    final transcript = buildTranscript(conv, await loadAllMessages(conv.id), lang, withMedia: withMedia);
    out = await newExportFile('$base.${withMedia ? 'zip' : 'txt'}');
    final skipped = await backend.exportConversation(
      conversationId: conv.id,
      destPath: out.path,
      text: transcript.text,
      archive: withMedia,
      textName: '$base.txt',
      media: [for (final m in transcript.media) m.toJson()],
    );
    if (skipped > 0) notifyOk(translate(lang, 'chat.export.doneSkipped', args: {'count': skipped}));
    await shareExport(out, withMedia ? 'application/zip' : 'text/plain');
  } catch (e) {
    if (out != null) unawaited(discardExport(out));
    if (parseError(e).message == 'export_too_large') {
      showToast(translate(lang, 'chat.export.tooLarge'));
    } else {
      notifyError(e);
    }
  }
}

/// Actions of the chat list long-press sheet.
/// "Turn on sessions" / "Turn off sessions" (features/sessions): only for direct chats with an
/// ordinary account (hidden for groups and Bot API bots).
SheetAction sessionsToggleAction(BuildContext context, Conversation conv) => SheetAction(
      label: context.t(conv.sessionsEnabled ? 'sessions.disable' : 'sessions.enable'),
      icon: 'panel',
      hidden: !conv.canHaveSessions,
      onTap: () => setSessionsEnabled(conv.id, !conv.sessionsEnabled),
    );

/// "Add to contacts": someone who wrote to us is not a contact until we save them, and only
/// contacts are offered when starting a new chat. Saving keeps their profile name; "Edit
/// name" can give them our own name afterwards.
SheetAction addContactAction(BuildContext context, Conversation conv) => SheetAction(
      label: context.t('contact.add'),
      icon: 'user',
      hidden: conv.isGroup || conv.bot != null || conv.peerAccountId == null || conv.peerIsContact,
      onTap: () => unawaited(addToContacts(conv)),
    );

Future<void> addToContacts(Conversation conv) async {
  final id = conv.peerAccountId;
  if (id == null) return;
  final c = await attempt(() => backend.renameContact(id, null));
  if (c == null) return;
  store.upsertContact(c);
  // The conversation says whether its peer is a contact (the menu item goes away).
  unawaited(reloadConversations());
  notifyOk(tr('contactCard.added'));
}

/// Archives a chat (it is unpinned too) or takes it out of the archive.
Future<void> toggleArchived(Conversation conv) =>
    patchConversation(conv.id, ConversationSettingsPatch(archived: !conv.archived, pinned: conv.archived ? conv.pinned : false));

/// "Mark as read" or "Mark as unread", whichever applies; null for a chat with unread messages
/// being read without receipts, where neither would change anything.
SheetAction? readToggle(BuildContext context, Conversation conv) {
  if (conv.canMarkRead) {
    return SheetAction(label: context.t('chat.markRead'), icon: 'check', onTap: () => unawaited(attempt(() => backend.markRead(conv.id))));
  }
  if (!conv.canMarkUnread) return null;
  return SheetAction(label: context.t('mobile.markUnread'), icon: 'chat', onTap: () => unawaited(attempt(() => backend.markUnread(conv.id))));
}

List<SheetAction> listActions(BuildContext context, Conversation conv) {
  final muted = conv.isMuted();
  return [
    SheetAction(
      label: context.t('chat.incognito.peek'),
      icon: 'eye',
      hidden: conv.unreadCount == 0 || conv.noteToSelf || conv.readIncognito,
      onTap: () => unawaited(peekChat(conv)),
    ),
    addContactAction(context, conv),
    SheetAction(
      label: context.t(conv.archived ? 'chat.unarchive' : 'chat.archive'),
      icon: conv.archived ? 'unarchive' : 'archive',
      onTap: () => unawaited(toggleArchived(conv)),
    ),
    SheetAction(
      label: context.t(conv.pinned ? 'chat.unpin' : 'chat.pin'),
      icon: conv.pinned ? 'pinoff' : 'pin',
      hidden: conv.archived,
      onTap: () => patchConversation(conv.id, ConversationSettingsPatch(pinned: !conv.pinned)),
    ),
    SheetAction(label: context.t('folders.addTo'), icon: 'folderplus', onTap: () => showAddToFolder(context, conv)),
    SheetAction(
      label: context.t(muted ? 'chat.unmute' : 'chat.muteAction'),
      icon: muted ? 'bell' : 'mute',
      onTap: () => toggleMute(context, conv),
    ),
    exceptionsAction(context, conv),
    lockAction(context, conv),
    sessionsToggleAction(context, conv),
    ?readToggle(context, conv),
    SheetAction(label: context.t('chat.export.action'), icon: 'share', onTap: () => exportChat(context, conv)),
    if (conv.isGroup && !conv.left)
      SheetAction(label: context.t('chat.clear.action'), icon: 'eraser', danger: true, onTap: () => confirmClearChat(context, conv))
    else
      SheetAction(label: context.t('chat.delete.action'), icon: 'trash', danger: true, onTap: () => confirmDeleteChat(context, conv)),
  ];
}
