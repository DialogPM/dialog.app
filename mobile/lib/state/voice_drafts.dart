// Voice messages recorded and stopped but not sent yet (the recorder's "stop and listen"), per
// conversation. Kept in memory only, so a draft survives leaving the chat: never written to
// disk (the player plays a temporary copy, see features/conversation/voice.dart), dropped when
// sent or deleted, at logout and when the app quits. Same as the desktop app
// (app/src/features/conversation/uiStore.ts, useVoiceDrafts).

import 'dart:convert';

import 'package:flutter/foundation.dart';

import '../core/models.dart';

class VoiceDraft {
  const VoiceDraft({
    required this.bytes,
    required this.mime,
    required this.ext,
    required this.durationMs,
    required this.waveform,
    required this.viewOnce,
  });

  /// The recording as it will be sent (already anonymized when the anonymized voice is on).
  final Uint8List bytes;
  final String mime;
  final String ext;
  final int durationMs;
  final List<double> waveform;
  final bool viewOnce;

  VoiceDraft withViewOnce(bool on) =>
      VoiceDraft(bytes: bytes, mime: mime, ext: ext, durationMs: durationMs, waveform: waveform, viewOnce: on);

  OutgoingAttachment toAttachment() {
    final stamp = DateTime.now().toIso8601String().replaceAll(RegExp(r'[:.]'), '-');
    return OutgoingAttachment(
      dataBase64: base64Encode(bytes),
      fileName: 'voice-$stamp.$ext',
      mime: mime,
      kind: 'voice',
      durationMs: durationMs,
      waveform: waveform,
    );
  }
}

/// The drafts, by conversation id.
final voiceDrafts = ValueNotifier<Map<String, VoiceDraft>>(const {});

void setVoiceDraft(String conversationId, VoiceDraft? draft) {
  final next = {...voiceDrafts.value};
  if (draft == null) {
    next.remove(conversationId);
  } else {
    next[conversationId] = draft;
  }
  voiceDrafts.value = next;
}
