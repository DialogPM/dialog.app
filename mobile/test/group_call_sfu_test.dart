import 'dart:convert';

import 'package:chatapp/core/backend.dart';
import 'package:chatapp/state/group_call_sfu_logic.dart';
import 'package:flutter_test/flutter_test.dart';

GroupCallKey _key({String tag = 'abcdef0123', String? key, int index = 0, bool me = false, int switchInMs = 0}) => GroupCallKey(
      conversationId: 'c',
      callId: 'k',
      accountId: 'a',
      deviceId: 1,
      tag: tag,
      key: key ?? base64.encode(List<int>.generate(32, (i) => i)),
      index: index,
      me: me,
      switchInMs: switchInMs,
    );

void main() {
  test('a reply of the media server is read up to a limit', () async {
    Stream<List<int>> body(int blocks) => Stream.fromIterable(List.generate(blocks, (_) => utf8.encode('aé')));
    expect(await readLimited(body(3), 9), 'aéaéaé');
    await expectLater(readLimited(body(4), 9), throwsFormatException);
    // One that never ends is given up too.
    await expectLater(readLimited(Stream.periodic(Duration.zero, (_) => List.filled(64 * 1024, 97)), sfuMaxReplyBytes), throwsFormatException);
  });

  test('large call fields parse (and old payloads mean a mesh call)', () {
    final info = GroupCallInfo.fromJson({
      'group_id': 'g',
      'conversation_id': 'c',
      'call_id': 'k',
      'started_by': 'a',
      'started_at': 1,
      'video': false,
      'participants': [
        {'account_id': 'a', 'device_id': 1, 'me': true, 'tag': 'aaaaaaaa1'},
        {'account_id': 'b', 'device_id': 2, 'tag': 'bbbbbbbb2'},
        {'account_id': 'c', 'device_id': 3, 'outdated': true},
      ],
      'joined': true,
      'ringing': false,
      'ended': false,
      'max_participants': 50,
      'sfu': true,
    });
    expect(info.sfu, isTrue);
    expect(info.maxParticipants, 50);
    expect(info.participants[1].tag, 'bbbbbbbb2');
    expect(info.participants[2].tag, isNull);
    expect(info.participants[2].outdated, isTrue);
    expect(sfuTagKeys(info.participants), {'bbbbbbbb2': 'b:2'});

    final old = GroupCallInfo.fromJson({'participants': <Object>[]});
    expect(old.sfu, isFalse);
    expect(old.maxParticipants, 8);
  });

  test('key events parse and bad ones are dropped', () {
    final k = GroupCallKey.fromJson({
      'conversation_id': 'c',
      'call_id': 'k',
      'account_id': 'a',
      'device_id': 2,
      'tag': 'abcdef0123',
      'key': base64.encode(List<int>.filled(32, 7)),
      'index': 3,
      'me': true,
      'switch_in_ms': 1500,
    });
    final parsed = parseSfuKey(k)!;
    expect(parsed.tag, 'abcdef0123');
    expect(parsed.index, 3);
    expect(parsed.material.length, 32);
    expect(parsed.me, isTrue);
    expect(parsed.switchInMs, 1500);

    expect(parseSfuKey(_key(index: 16)), isNull);
    expect(parseSfuKey(_key(index: -1)), isNull);
    expect(parseSfuKey(_key(tag: 'short')), isNull);
    expect(parseSfuKey(_key(tag: 'ABCDEFGH12')), isNull);
    expect(parseSfuKey(_key(key: base64.encode(List<int>.filled(16, 1)))), isNull);
    expect(parseSfuKey(_key(key: 'not base64!')), isNull);
    expect(parseSfuKey(_key(switchInMs: -5))!.switchInMs, 0);
  });

  test('our first key is used at once, later ones after their delay, the newest wins', () {
    final own = SfuOwnKey();
    expect(own.ready, isFalse);
    final (g0, d0) = own.arrived(0, 1500);
    expect(d0, 0);
    expect(own.apply(g0, 0), isTrue);
    expect(own.current, 0);

    final (g1, d1) = own.arrived(1, 1500);
    expect(d1, 1500);
    // Before the switch, the old index stays.
    expect(own.current, 0);
    final (g2, d2) = own.arrived(2, 1500);
    expect(d2, 1500);
    // The superseded switch fires late: ignored.
    expect(own.apply(g1, 1), isFalse);
    expect(own.current, 0);
    expect(own.apply(g2, 2), isTrue);
    expect(own.current, 2);

    // A ratcheted key (same index, no delay) applies at once.
    final (g3, d3) = own.arrived(2, 0);
    expect(d3, 0);
    expect(own.apply(g3, 2), isTrue);
  });

  test('large calls: asked, or automatic above six members, never without frame encryption', () {
    expect(wantsLargeCall(members: 7, cryptoSupported: true), isTrue);
    expect(wantsLargeCall(members: 6, cryptoSupported: true), isFalse);
    expect(wantsLargeCall(members: 3, cryptoSupported: true, asked: true), isTrue);
    expect(wantsLargeCall(members: 30, cryptoSupported: true, asked: false), isFalse);
    expect(wantsLargeCall(members: 30, cryptoSupported: false), isFalse);
    expect(wantsLargeCall(members: 3, cryptoSupported: false, asked: true), isFalse);
  });

  test('grid pages', () {
    expect(sfuPageCount(0), 1);
    expect(sfuPageCount(9), 1);
    expect(sfuPageCount(10), 2);
    expect(sfuPageCount(50), 6);
    final items = List<int>.generate(20, (i) => i);
    expect(sfuPageOf(items, 0), List<int>.generate(9, (i) => i));
    expect(sfuPageOf(items, 2), [18, 19]);
    // Out of range (people left): the last page.
    expect(sfuPageOf(items, 7), [18, 19]);
    expect(sfuClampPage(5, 10), 1);
    expect(sfuClampPage(-1, 10), 0);
  });

  test('the view names the tags of the videos shown, with their heights', () {
    final view = sfuView(
      {'b:2': 240.4, 'c:3': 120, 'd:4': 5000, 'e:5': 100},
      {'b:2': 'bbbbbbbb2', 'c:3': null, 'd:4': 'dddddddd4', 'e:5': 'BAD'},
    );
    expect(view, {'bbbbbbbb2': 240, 'dddddddd4': 2160});
    expect(jsonDecode(sfuViewMessage(view)), {
      't': 'view',
      'tiles': {'bbbbbbbb2': 240, 'dddddddd4': 2160},
    });
    expect(sameSfuView(null, const {}), isFalse);
    expect(sameSfuView(const {'a': 1}, const {'a': 1}), isTrue);
    expect(sameSfuView(const {'a': 1}, const {'a': 2}), isFalse);
    expect(jsonDecode(sfuLeaveMessage), {'t': 'leave'});
  });

  test('media server messages', () {
    expect(parseSfuMessage('{"type":"offer","sdp":"v=0\\r\\n"}')!.offer, 'v=0\r\n');
    final sp = parseSfuMessage('{"t":"speakers","tags":["bbbbbbbb2","x","aaaaaaaa1",3]}')!;
    expect(sp.speakers, ['bbbbbbbb2', 'aaaaaaaa1']);
    expect(sfuSpeakerKeys(sp.speakers!, {'aaaaaaaa1': 'a:1', 'bbbbbbbb2': 'b:2'}), ['b:2', 'a:1']);
    expect(sfuSpeakerKeys(['zzzzzzzz9'], const {}), isEmpty);
    expect(parseSfuMessage('nonsense'), isNull);
    expect(parseSfuMessage('{"type":"answer","sdp":"v=0"}'), isNull);
    expect(parseSfuMessage('[1]'), isNull);
  });

  test('join request and answer', () {
    final body = jsonDecode(sfuJoinBody(token: 't', tag: 'abcdef0123', sdp: 'v=0\r\n'));
    expect(body, {
      'token': 't',
      'tag': 'abcdef0123',
      'offer': {'type': 'offer', 'sdp': 'v=0\r\n'},
    });
    expect(sfuAnswerSdp('{"answer":{"type":"answer","sdp":"v=0\\r\\n"}}'), 'v=0\r\n');
    expect(sfuAnswerSdp('{"answer":{"type":"offer","sdp":"v=0"}}'), isNull);
    expect(sfuAnswerSdp('{"error":"full"}'), isNull);
    expect(sfuAnswerSdp('<html>'), isNull);
    expect(sfuJoinError(401), 'bad_token');
    expect(sfuJoinError(403), 'full');
    expect(sfuJoinError(409), 'tag_taken');
    expect(sfuJoinError(500), 'failed');
    expect(sfuSdpOk('v=0\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n'), isTrue);
    expect(sfuSdpOk('hello'), isFalse);
    expect(sfuSdpOk('v=0${'a' * (sfuMaxSdpBytes + 1)}'), isFalse);
  });

  test('simulcast layers: data saving turns the full one off', () {
    final normal = sfuLayers();
    expect([for (final l in normal) l.rid], ['q', 'h', 'f']);
    expect([for (final l in normal) l.scale], [4, 2, 1]);
    expect(normal.every((l) => l.active), isTrue);
    expect(normal.last.maxBitrate, 1200000);
    expect(sfuLayers(relayed: true).last.maxBitrate, lessThan(1200000));
    final low = sfuLayers(low: true);
    expect(low.last.active, isFalse);
    expect(low.first.maxBitrate, lessThan(normal.first.maxBitrate));
    expect(sfuLayers(), equals(sfuLayers()));
  });
}
