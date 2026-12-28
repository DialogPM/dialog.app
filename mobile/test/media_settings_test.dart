import 'dart:convert';

import 'package:chatapp/app/nav.dart' show canReplyPrivately;
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:flutter_test/flutter_test.dart';

Message _msg({bool outgoing = false, bool deleted = false, String? viewOnce, String kind = 'text', Map<String, dynamic>? replyTo}) =>
    Message.fromJson(jsonDecode(jsonEncode({
      'id': 'm1',
      'conversation_id': 'g',
      'sender_account_id': 'a1',
      'sender_name': 'Ana',
      'outgoing': outgoing,
      'kind': kind,
      'text': 'hi',
      'attachments': <Object>[],
      'status': 'delivered',
      'sent_at': 1,
      'received_at': 2,
      'deleted': deleted,
      'forwarded': false,
      'view_once': viewOnce,
      'reply_to': replyTo,
    })) as Map<String, dynamic>);

Conversation _conv(String kind) => Conversation.fromJson({'id': 'g', 'kind': kind, 'title': 'Team'});

void main() {
  test('MediaSettings parses, with defaults for what is missing', () {
    final s = MediaSettings.fromJson({
      'high_quality': true,
      'auto_download': {
        'videos': {'wifi': true, 'cellular': false},
        'photos': {'cellular': false},
      },
      'metered': true,
    });
    expect(s.highQuality, isTrue);
    expect(s.metered, isTrue);
    expect(s.rule('videos').wifi, isTrue);
    expect(s.rule('videos').cellular, isFalse);
    expect(s.rule('photos').wifi, isTrue, reason: 'missing fields keep the default');
    expect(s.rule('photos').cellular, isFalse);
    expect(s.rule('voice').cellular, isTrue);
    expect(s.rule('files').wifi, isFalse);
    final d = MediaSettings.fromJson({});
    expect(d.highQuality, isFalse);
    expect(d.rule('photos').cellular, isTrue);
    expect(d.rule('videos').wifi, isFalse);
  });

  test('the HD choice goes with photos only when set', () {
    expect(const OutgoingAttachment(path: 'p', fileName: 'a.jpg', mime: 'image/jpeg', kind: 'image', hd: true).toJson()['hd'], isTrue);
    expect(const OutgoingAttachment(path: 'p', fileName: 'a.mp4', mime: 'video/mp4', kind: 'video').toJson().containsKey('hd'), isFalse);
  });

  test('a private reply quote names its group', () {
    final m = _msg(replyTo: {'id': 'q', 'sender_name': 'You', 'kind': 'text', 'text': 'lunch?', 'group_id': 'g1', 'group_name': 'Team'});
    expect(m.replyTo!.groupId, 'g1');
    expect(m.replyTo!.groupName, 'Team');
    final old = _msg(replyTo: {'id': 'q', 'sender_name': 'Ana', 'kind': 'text', 'text': 'x'});
    expect(old.replyTo!.groupName, isNull);
  });

  test('reply privately is offered on someone else\'s group message only', () {
    expect(canReplyPrivately(_msg(), _conv('group')), isTrue);
    expect(canReplyPrivately(_msg(), _conv('direct')), isFalse);
    expect(canReplyPrivately(_msg(), null), isFalse);
    expect(canReplyPrivately(_msg(outgoing: true), _conv('group')), isFalse);
    expect(canReplyPrivately(_msg(deleted: true), _conv('group')), isFalse);
    expect(canReplyPrivately(_msg(viewOnce: 'unopened'), _conv('group')), isFalse);
    expect(canReplyPrivately(_msg(kind: 'system'), _conv('group')), isFalse);
  });
}
