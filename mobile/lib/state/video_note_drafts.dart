// Video messages recorded and stopped but not sent yet (the minute was up, "stop and watch", the
// chat was left), per conversation. The same as the drafts of voice messages (voice_drafts.dart):
// in memory only, never written to disk (the player plays a temporary copy), dropped when sent
// or deleted, at logout and when the app quits.

import 'dart:convert';

import 'package:flutter/foundation.dart';

import '../core/models.dart';

/// The longest video message.
const kMaxVideoNote = Duration(seconds: 60);

class VideoNoteDraft {
  const VideoNoteDraft({required this.bytes, required this.durationMs, this.width, this.height, this.thumbnail});

  /// The recording as it will be sent (MP4).
  final Uint8List bytes;
  final int durationMs;
  final int? width;
  final int? height;

  /// A still frame (JPEG data: URL).
  final String? thumbnail;

  OutgoingAttachment toAttachment() {
    final stamp = DateTime.now().toIso8601String().replaceAll(RegExp(r'[:.]'), '-');
    return OutgoingAttachment(
      dataBase64: base64Encode(bytes),
      fileName: 'video-message-$stamp.mp4',
      mime: 'video/mp4',
      kind: 'video',
      note: true,
      // The encoder may close the last moment after the minute.
      durationMs: durationMs.clamp(0, kMaxVideoNote.inMilliseconds),
      width: width,
      height: height,
      thumbnail: thumbnail,
    );
  }
}

/// The drafts, by conversation id.
final videoNoteDrafts = ValueNotifier<Map<String, VideoNoteDraft>>(const {});

void setVideoNoteDraft(String conversationId, VideoNoteDraft? draft) {
  final next = {...videoNoteDrafts.value};
  if (draft == null) {
    next.remove(conversationId);
  } else {
    next[conversationId] = draft;
  }
  videoNoteDrafts.value = next;
}
