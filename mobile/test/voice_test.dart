import 'dart:convert';
import 'dart:typed_data';

import 'package:chatapp/core/models.dart';
import 'package:chatapp/features/conversation/voice.dart';
import 'package:chatapp/l10n/strings.g.dart';
import 'package:chatapp/state/voice_drafts.dart';
import 'package:flutter_test/flutter_test.dart';

Message _msg(String id, {String kind = 'voice', bool deleted = false, String? viewOnce, bool audio = true}) => Message.fromJson({
      'id': id,
      'conversation_id': 'c1',
      'kind': kind,
      'outgoing': false,
      'attachments': [
        if (audio) {'id': 'a-$id', 'mime': 'audio/mp4', 'file_name': 'v.m4a', 'size': 10, 'download_state': 'done'},
      ],
      'status': 'delivered',
      'sent_at': 1,
      'received_at': 2,
      'deleted': deleted,
      'view_once': viewOnce,
    });

void main() {
  test('continuous playback picks the next unplayed voice message only', () {
    final ids = ['v1', 'v2', 't', 'v3', 'v4', 'v5', 'v6'];
    final messages = {
      'v1': _msg('v1'),
      'v2': _msg('v2'),
      't': _msg('t', kind: 'text', audio: false),
      'v3': _msg('v3'),
      'v4': _msg('v4', viewOnce: 'unopened'),
      'v5': _msg('v5', deleted: true),
      'v6': _msg('v6'),
    };
    expect(nextVoiceId(ids, messages, 'v1', {}), 'v2');
    expect(nextVoiceId(ids, messages, 'v1', {'v2'}), isNull);
    expect(nextVoiceId(ids, messages, 'v2', {}), isNull);
    expect(nextVoiceId(ids, messages, 'v3', {}), isNull);
    expect(nextVoiceId(ids, messages, 'v4', {}), isNull);
    expect(nextVoiceId(ids, messages, 'v6', {}), isNull);
    expect(nextVoiceId(ids, messages, 'x', {}), isNull);
  });

  test('voice drafts are kept per chat and sent as recorded', () {
    final d = VoiceDraft(
      bytes: Uint8List.fromList([1, 2, 3]),
      mime: 'audio/mp4',
      ext: 'm4a',
      durationMs: 1500,
      waveform: const [0.1, 0.5],
      viewOnce: false,
    );
    setVoiceDraft('c1', d);
    setVoiceDraft('c2', d.withViewOnce(true));
    expect(voiceDrafts.value.keys, containsAll(['c1', 'c2']));
    expect(voiceDrafts.value['c2']!.viewOnce, isTrue);
    final att = voiceDrafts.value['c1']!.toAttachment();
    expect(base64Decode(att.dataBase64!), [1, 2, 3]);
    expect(att.kind, 'voice');
    expect(att.durationMs, 1500);
    expect(att.fileName, endsWith('.m4a'));
    setVoiceDraft('c1', null);
    setVoiceDraft('c2', null);
    expect(voiceDrafts.value, isEmpty);
  });

  test('the new texts exist in every language', () {
    expect(kStrings.length, 46);
    for (final lang in kStrings.keys) {
      for (final key in [
        'format.spoiler',
        'message.showSpoiler',
        'voice.pauseRecording',
        'voice.resumeRecording',
        'voice.paused',
        'voice.review',
        'voice.discard',
        'voice.draft',
        'voice.slideToLock',
        'voice.slideToCancel',
      ]) {
        expect(kStrings[lang]![key]?.trim(), isNotEmpty, reason: '$lang: $key');
      }
    }
  });
}
