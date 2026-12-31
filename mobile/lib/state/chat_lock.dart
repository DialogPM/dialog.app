// A locked chat (Conversation.locked, crates/chat-core/src/engine/chat_lock.rs) opens only after
// the phone's biometrics, where the user allowed them, or the account password. It locks again
// when it is left or the app goes to the background. It hides the chat from someone using an
// unlocked phone; it is not another layer of encryption.

import 'package:flutter/foundation.dart';

import '../core/models.dart';

/// The locked chat that was unlocked and is on screen. In memory only.
final openLockedChat = ValueNotifier<String?>(null);

/// Locked, and not unlocked now: nothing of what was written in it may show.
bool isChatHidden(Conversation? c) => c != null && c.locked && openLockedChat.value != c.id;

/// The chat was unlocked, or was locked while on screen: it stays open until it is left.
void keepChatOpen(String conversationId) => openLockedChat.value = conversationId;

void relockChat() => openLockedChat.value = null;

/// How many pages show each chat (the conversation, its details over it).
final _pages = <String, int>{};

void chatPageOpened(String conversationId) => _pages[conversationId] = (_pages[conversationId] ?? 0) + 1;

/// The last page of a chat closed: it is locked again.
void chatPageClosed(String conversationId) {
  final left = (_pages[conversationId] ?? 1) - 1;
  if (left > 0) {
    _pages[conversationId] = left;
    return;
  }
  _pages.remove(conversationId);
  if (openLockedChat.value == conversationId) relockChat();
}
