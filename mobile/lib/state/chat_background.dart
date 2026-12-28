// Chat backgrounds: one for all chats, and another for a chat that has its own. Kept only on
// this device, inside the account's encrypted database (chat-core engine/local_ui.rs), the
// user's own photo included: never synced or sent, gone with the account's data.

import 'dart:convert';

import 'package:flutter/material.dart';

import '../app/globals.dart';

/// The preset backgrounds, in the order they are offered ("none": the theme's own).
const kChatBackgrounds = ['none', 'sand', 'sky', 'mint', 'rose', 'graphite', 'dusk', 'dawn'];

/// The user's own photo.
const kOwnBackground = 'own';

/// The colors of a preset (one: solid, two: a gradient from the top), quiet enough for the
/// bubbles and the notes on top of them.
List<Color> backgroundColors(String id, {required bool dark}) => switch (id) {
      'sand' => [dark ? const Color(0xFF26221A) : const Color(0xFFF1E9DA)],
      'sky' => [dark ? const Color(0xFF17222C) : const Color(0xFFDCEAF5)],
      'mint' => [dark ? const Color(0xFF16251E) : const Color(0xFFDDF0E5)],
      'rose' => [dark ? const Color(0xFF2A1B1F) : const Color(0xFFF6E1E4)],
      'graphite' => [dark ? const Color(0xFF1B1D21) : const Color(0xFFD9DCE0)],
      'dusk' => dark ? const [Color(0xFF1E1A30), Color(0xFF2C1B22)] : const [Color(0xFFE3DDF3), Color(0xFFF6DDD8)],
      'dawn' => dark ? const [Color(0xFF2B2118), Color(0xFF17222E)] : const [Color(0xFFFBE6CF), Color(0xFFDCE9F7)],
      _ => const [],
    };

@immutable
class ChatBackground {
  const ChatBackground(this.id, {this.blur = 0, this.dim = .25});
  final String id;

  /// Own photo: how blurred and how darkened, 0 to 1.
  final double blur;
  final double dim;

  static const none = ChatBackground('none');

  bool get own => id == kOwnBackground;

  ChatBackground copyWith({double? blur, double? dim}) => ChatBackground(id, blur: blur ?? this.blur, dim: dim ?? this.dim);

  Map<String, Object> toJson() => {'id': id, if (own) 'blur': blur, if (own) 'dim': dim};

  static ChatBackground? fromJson(Object? j) {
    if (j is! Map) return null;
    final id = j['id'];
    if (id != kOwnBackground && !kChatBackgrounds.contains(id)) return null;
    double part(Object? v, double or) => v is num ? v.toDouble().clamp(0, 1) : or;
    return ChatBackground(id as String, blur: part(j['blur'], 0), dim: part(j['dim'], .25));
  }

  @override
  bool operator ==(Object other) => other is ChatBackground && other.id == id && other.blur == blur && other.dim == dim;

  @override
  int get hashCode => Object.hash(id, blur, dim);
}

@immutable
class ChatBackgrounds {
  const ChatBackgrounds({this.all = ChatBackground.none, this.chats = const {}});
  final ChatBackground all;

  /// By conversation id; the others follow [all].
  final Map<String, ChatBackground> chats;

  ChatBackground of(String? conversationId) => chats[conversationId] ?? all;

  String encode() => jsonEncode({
        'all': all.toJson(),
        'chats': {for (final e in chats.entries) e.key: e.value.toJson()},
      });

  static ChatBackgrounds decode(String? text) {
    try {
      final j = jsonDecode(text ?? '') as Map<String, dynamic>;
      final chats = j['chats'];
      return ChatBackgrounds(
        all: ChatBackground.fromJson(j['all']) ?? ChatBackground.none,
        chats: {
          if (chats is Map)
            for (final e in chats.entries) '${e.key}': ?ChatBackground.fromJson(e.value),
        },
      );
    } catch (_) {
      return const ChatBackgrounds();
    }
  }
}

final chatBackgrounds = ValueNotifier<ChatBackgrounds>(const ChatBackgrounds());

const _key = 'chat_background';
String _photoKey(String? conversationId) => 'chat_background_photo:${conversationId ?? 'all'}';

/// Photos read from the database, by their key.
final _photos = <String, Future<MemoryImage?>>{};

Future<void> loadChatBackgrounds() async {
  try {
    chatBackgrounds.value = ChatBackgrounds.decode(await backend.call('local_ui_get', {'key': _key}) as String?);
  } catch (_) {
    // An older core: the theme's own background.
  }
}

/// Another account, or none: nothing of the last one stays.
void resetChatBackgrounds() {
  _photos.clear();
  chatBackgrounds.value = const ChatBackgrounds();
}

/// The photo of the chat's own background, or of the one for all chats ([conversationId] null).
Future<MemoryImage?> backgroundPhoto(String? conversationId) => _photos[_photoKey(conversationId)] ??= () async {
      try {
        final text = await backend.call('local_ui_get', {'key': _photoKey(conversationId)}) as String?;
        return text == null ? null : MemoryImage(base64Decode(text));
      } catch (_) {
        return null;
      }
    }();

/// Sets the background of one chat, or of all chats ([conversationId] null). A null
/// [background] takes the chat back to the one for all chats. [save] false: only shown (a
/// slider being moved).
Future<void> setChatBackground(String? conversationId, ChatBackground? background, {bool save = true}) async {
  final before = chatBackgrounds.value;
  final next = conversationId == null
      ? ChatBackgrounds(all: background ?? ChatBackground.none, chats: before.chats)
      : ChatBackgrounds(all: before.all, chats: {
          for (final e in before.chats.entries)
            if (e.key != conversationId) e.key: e.value,
          conversationId: ?background,
        });
  chatBackgrounds.value = next;
  if (!save) return;
  await backend.call('local_ui_set', {'key': _key, 'value': next.encode()});
  // A photo no longer used is not kept.
  if (!(background?.own ?? false)) {
    _photos.remove(_photoKey(conversationId));
    await backend.call('local_ui_set', {'key': _photoKey(conversationId), 'value': null});
  }
}

/// Uses the user's own photo [jpeg] as background.
Future<void> setOwnBackground(String? conversationId, List<int> jpeg) async {
  final key = _photoKey(conversationId);
  await backend.call('local_ui_set', {'key': key, 'value': base64Encode(jpeg)});
  _photos.remove(key);
  final now = conversationId == null ? chatBackgrounds.value.all : chatBackgrounds.value.chats[conversationId];
  // The sliders keep their place when only the photo changes; a new value either way, so it is drawn.
  final base = now != null && now.own ? now : const ChatBackground(kOwnBackground);
  await setChatBackground(conversationId, base);
  photoVersion.value++;
}

/// Counts the photos chosen: what draws one reads it again.
final photoVersion = ValueNotifier<int>(0);
