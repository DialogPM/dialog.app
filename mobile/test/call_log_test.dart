// The call log of the Calls tab (state/call_log.dart): rows, and the missed call notification.

import 'package:flutter_test/flutter_test.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/state/call_log.dart';

CallLogEntry entry({String direction = 'incoming', int durationMs = 0, int count = 1, List<String> ids = const ['sys-call-1']}) =>
    CallLogEntry(id: ids.first, messageIds: ids, conversationId: 'c', direction: direction, at: 1, durationMs: durationMs, count: count);

void main() {
  String t(String key, {Map<String, Object?>? args}) => args == null ? key : '$key:${args['name']}';

  test('rows say the direction and how long a connected call was', () {
    expect(callLogSubtitle(entry(durationMs: 125000), t), 'calls.incoming · 2:05');
    expect(callLogSubtitle(entry(direction: 'missed', durationMs: 125000), t), 'calls.missed');
    expect(callLogTitle('Ana', entry()), 'Ana');
    expect(callLogTitle('Ana', entry(count: 3)), 'Ana (3)');
  });

  test('a row goes once all of its calls are deleted', () {
    final rows = [entry(ids: ['a', 'b']), entry(ids: ['c'])];
    expect(withoutCallMessages(rows, {'a'}).length, 2);
    expect(withoutCallMessages(rows, {'a', 'b'}).map((e) => e.id), ['c']);
    expect(isCallEntryId('sys-call-x') && isCallEntryId('sys-group-call-x') && !isCallEntryId('sys-x'), isTrue);
  });

  test('entries are read from the core', () {
    final e = CallLogEntry.fromJson({
      'id': 'sys-call-1', 'message_ids': ['sys-call-1', 'sys-call-0'], 'conversation_id': 'c', 'group': false,
      'peer_account_id': 'p', 'direction': 'missed', 'status': 'missed', 'video': true, 'at': 5, 'duration_ms': 0, 'count': 2, 'unseen': true,
    });
    expect((e.messageIds.length, e.direction, e.video, e.count, e.unseen), (2, 'missed', true, 2, true));
  });

  test('missed call notification follows do not disturb, mute and preview', () {
    const ev = MissedCallEvent(conversationId: 'c', accountId: 'p', callId: 'x', video: true);
    (String, String)? n({bool dnd = false, bool muted = false, bool notify = true, bool preview = true}) =>
        missedCallNotification(ev, name: 'Ana', muted: muted, dnd: dnd, notify: notify, preview: preview, brand: 'Dialog', t: t);
    expect(n(), ('Ana', 'calls.missedVideoFrom:Ana'));
    expect(n(dnd: true), isNull);
    expect(n(muted: true), isNull);
    expect(n(notify: false), isNull);
    expect(n(preview: false), ('Dialog', 'calls.missedCall'));
  });
}
