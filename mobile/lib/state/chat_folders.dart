// Chat folders (port of the desktop's lib/chatFolders.ts): tabs of the chat list the user makes
// (next to "All"). The list lives in the core (engine/chat_folders.rs), which checks it and syncs
// it to our other devices; chatFolders mirrors it, and the rules below decide which chats a
// folder shows.

import 'dart:math';

import 'package:flutter/foundation.dart';

import '../app/globals.dart';
import '../core/models.dart';
import 'unread.dart';

/// Folders the apps suggest (the list starts with Unread and Groups).
const kFolderPresets = ['unread', 'direct', 'groups'];
const kMaxFolderName = 32;

/// A new folder id (a version 4 UUID, as the core expects).
String newFolderId() {
  final r = Random.secure();
  final b = List<int>.generate(16, (_) => r.nextInt(256));
  b[6] = (b[6] & 0x0f) | 0x40;
  b[8] = (b[8] & 0x3f) | 0x80;
  final h = b.map((x) => x.toRadixString(16).padLeft(2, '0')).join();
  return '${h.substring(0, 8)}-${h.substring(8, 12)}-${h.substring(12, 16)}-${h.substring(16, 20)}-${h.substring(20)}';
}

ChatFolder presetFolder(String preset, [String? id]) => ChatFolder(
      id: id ?? newFolderId(),
      preset: preset,
      direct: preset != 'groups',
      groups: preset != 'direct',
      unreadOnly: preset == 'unread',
    );

/// What an account has before the list is ever changed (as the core gives it).
final kDefaultFolders = ChatFolders(
  folders: [presetFolder('unread', '00000000-0000-4000-8000-0000000f0001'), presetFolder('groups', '00000000-0000-4000-8000-0000000f0002')],
  untouched: true,
);

final chatFolders = ValueNotifier<ChatFolders>(kDefaultFolders);

void applyChatFolders(ChatFolders f) => chatFolders.value = f;

Future<void> loadChatFolders() async {
  try {
    applyChatFolders(await backend.getChatFolders());
  } catch (_) {
    // Older core: the starting folders.
    applyChatFolders(kDefaultFolders);
  }
}

/// Saves the whole list (the core refuses a bad one; callers go through attempt()).
Future<void> saveChatFolders(List<ChatFolder> folders) async => applyChatFolders(await backend.setChatFolders(folders));

/// How a folder names a chat (the same on all our devices).
String? chatRef(Conversation c) {
  if (c.isGroup) return c.groupId == null ? null : 'group:${c.groupId}';
  return c.peerAccountId == null ? null : 'peer:${c.peerAccountId}';
}

/// Whether a chat is in a folder. Archived chats never are (they have their own tab). A chat
/// left out stays out; a chat picked one by one is in whatever its kind; "unread only" and
/// "muted off" apply to every chat.
bool inFolder(ChatFolder f, Conversation c, {int? now, bool ignoreArchived = false}) {
  if (c.archived && !ignoreArchived) return false;
  // A call link's group is listed with the calls (features/calls/call_links.dart).
  if (c.callLink) return false;
  final ref = chatRef(c);
  if (ref != null && f.exclude.contains(ref)) return false;
  final picked = ref != null && f.include.contains(ref);
  if (!picked && !(c.isGroup ? f.groups : f.direct)) return false;
  if (f.unreadOnly && !c.isUnread) return false;
  if (!f.muted && c.isMuted(now)) return false;
  return true;
}

/// Whether a chat belongs to a folder whatever its state right now: not left out, and picked
/// one by one or of a kind the folder takes. "Unread only", "muted off" and the archive only
/// decide whether it shows at the moment: "Add to folder" ticks and toggles this, so a chat
/// that is read or muted can still be taken out of such a folder.
bool isFolderMember(ChatFolder f, Conversation c) {
  if (c.callLink) return false;
  final ref = chatRef(c);
  if (ref != null && f.exclude.contains(ref)) return false;
  return (ref != null && f.include.contains(ref)) || (c.isGroup ? f.groups : f.direct);
}

/// Number of unread chats in a folder (shown on its tab).
int folderUnread(ChatFolder f, Iterable<Conversation> list, {int? now}) => list.where((c) => c.isUnread && inFolder(f, c, now: now)).length;

/// The name shown for a folder (a preset keeps its translated name until renamed).
String folderName(ChatFolder f, String Function(String key) t) => f.name.isNotEmpty ? f.name : (f.preset != null ? t('folders.preset.${f.preset}') : '');

/// Suggested folders the list does not have yet.
List<String> missingPresets(List<ChatFolder> folders) => [for (final p in kFolderPresets) if (!folders.any((f) => f.preset == p)) p];

/// The folder a chat filter points to (`folder:<id>`), if it still exists.
ChatFolder? folderOfFilter(String filter, List<ChatFolder> folders) {
  if (!filter.startsWith('folder:')) return null;
  final id = filter.substring(7);
  for (final f in folders) {
    if (f.id == id) return f;
  }
  return null;
}

/// The list with a chat put in (or taken out of) a folder.
List<ChatFolder> withChat(List<ChatFolder> folders, String folderId, String ref, bool add) => [
      for (final f in folders)
        if (f.id != folderId)
          f
        else
          f.copyWith(
            include: [...f.include.where((r) => r != ref), if (add) ref],
            exclude: [...f.exclude.where((r) => r != ref), if (!add) ref],
          ),
    ];

/// Moves a folder one place up (-1) or down (+1).
List<ChatFolder> moveFolder(List<ChatFolder> folders, String id, int by) {
  final i = folders.indexWhere((f) => f.id == id);
  final j = i + by;
  if (i < 0 || j < 0 || j >= folders.length) return folders;
  final out = [...folders];
  final tmp = out[i];
  out[i] = out[j];
  out[j] = tmp;
  return out;
}
