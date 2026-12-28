// The direct file transfer protocol, held to the cases the desktop answers too
// (test/fixtures/transfer_protocol_cases.json, app/src/lib/transferProtocol.test.ts).

import 'dart:convert';
import 'dart:io';

import 'package:chatapp/state/call_checks.dart';
import 'package:chatapp/state/transfer_protocol.dart';
import 'package:flutter_test/flutter_test.dart';

Map<String, Object?>? _frame(TransferFrame? f) => f == null ? null : jsonDecode(f.encode()) as Map<String, Object?>;

Map<String, Object?>? _entry(TransferEntry? e) => e == null
    ? null
    : {
        'id': e.id,
        'files': [for (final f in e.files) f.toJson()],
        'status': e.status,
        'from_me': e.fromMe,
        'device': e.device,
      };

List<TransferFile> _files(List<Object?> sizes) => [for (final (k, s) in sizes.indexed) TransferFile('f$k', s as int)];

void main() {
  final cases = jsonDecode(File('test/fixtures/transfer_protocol_cases.json').readAsStringSync()) as Map<String, dynamic>;
  List<Map<String, dynamic>> of(String name) => (cases[name] as List).cast<Map<String, dynamic>>();

  test('reads the frames of the channel and nothing else', () {
    for (final c in of('frames')) {
      expect(_frame(parseTransferFrame(c['text'] as String)), c['frame'], reason: c['text'] as String);
    }
  });

  test('the partial file a transfer made is known again after a restart, for its own file only', () {
    final kept = jsonDecode(jsonEncode({'folder': 'x', 'part': const TransferPart(2, 'primary:a (1).bin.part').toJson()})) as Map;
    final part = TransferPart.parse(kept['part']);
    expect(part?.of(2), 'primary:a (1).bin.part');
    expect(part?.of(1), isNull);
    // Kept by a version before this, or not what we wrote.
    for (final bad in [null, 'a.part', <Object>[], [1], ['1', 'a'], [1, ''], [-1, 'a'], [1, 'a', 2]]) {
      expect(TransferPart.parse(bad), isNull, reason: '$bad');
    }
  });

  test("reads the transfer's entry in the conversation", () {
    for (final c in of('entries')) {
      expect(_entry(parseTransferEntry(c['value'] as String)), c['entry'], reason: c['value'] as String);
    }
    expect(parseTransferEntry(null), isNull);
  });

  test('serves only bytes of the files that were offered', () {
    for (final c in of('gets')) {
      final f = TransferFrame('get', i: c['i'] as int, o: c['o'] as int);
      expect(validTransferGet(_files(c['sizes'] as List), f), c['ok'], reason: '$c');
    }
  });

  test('counts progress over all the files', () {
    for (final c in of('done')) {
      expect(overallDone(_files(c['sizes'] as List), c['index'] as int, c['position'] as int), c['done']);
    }
  });

  test('counts the file bytes inside sealed records', () {
    for (final c in of('plain')) {
      expect(transferPlainLength(c['sealed'] as int), c['plain'], reason: '$c');
    }
  });

  test('holds a transfer to the lower of the two speed limits', () {
    for (final c in of('rates')) {
      expect(effectiveTransferRate(c['mine'] as int, c['theirs'] as int), c['rate'], reason: '$c');
    }
    for (final c in of('pace')) {
      expect(transferPaceDelay(c['bytes'] as int, c['rate'] as int), c['ms'], reason: '$c');
    }
    final ts = File('../app/src/lib/transferProtocol.ts').readAsStringSync();
    final choices = RegExp(r'RATE_CHOICES = \[([^\]]+)\]').firstMatch(ts)!.group(1)!;
    expect([for (final c in choices.split(',')) c.split('*').map((p) => int.parse(p.trim())).reduce((a, b) => a * b)], kTransferRateChoices);
  });

  test('tells the time left', () {
    for (final c in of('timeLeft')) {
      expect(transferTimeLeft(c['remaining'] as int, (c['rate'] as num).toDouble()), c['text'], reason: '$c');
    }
  });

  test('keeps the address finders and drops the relays', () {
    for (final c in of('ice')) {
      final out = directIceServers((c['servers'] as List).cast<Map<String, dynamic>>());
      expect([for (final s in out) ...(s['urls'] as List)], c['urls']);
      expect(jsonEncode(out), isNot(matches(RegExp('credential|username|turn'))));
    }
  });

  test("accepts only a lone data channel as a transfer's connection", () {
    for (final c in of('sdp')) {
      expect(validDataSdp(c['sdp'] as String), c['data'], reason: c['name'] as String);
      expect(validSdp(c['sdp'] as String), c['call'], reason: '${c['name']} (as a call)');
    }
  });

  test('knows a relay candidate', () {
    for (final c in of('relay')) {
      expect(isRelayCandidate(c['candidate'] as String), c['relay'], reason: c['candidate'] as String);
    }
  });

  test('keeps the numbers of the desktop app', () {
    final ts = File('../app/src/lib/transferProtocol.ts').readAsStringSync();
    int number(String name) {
      final m = RegExp('export const $name = ([0-9_ *]+);').firstMatch(ts)!;
      return m.group(1)!.replaceAll('_', '').split('*').map((p) => int.parse(p.trim())).reduce((a, b) => a * b);
    }

    expect(number('CHUNK'), kTransferChunk);
    expect(number('RECORD_OVERHEAD'), kTransferRecordOverhead);
    expect(ts, contains('EMPTY_FINGERPRINT = "$kTransferEmptyFingerprint"'));
    expect(number('WRITE_BLOCK'), kTransferWriteBlock);
    expect(number('ACK_EVERY'), kTransferAckEvery);
    expect(number('WINDOW'), kTransferWindow);
    expect(number('BUFFER_HIGH'), kTransferBufferHigh);
    expect(number('BUFFER_LOW'), kTransferBufferLow);
    expect(number('CONNECT_TIMEOUT_MS'), kTransferConnectTimeout.inMilliseconds);
    expect(number('RETRY_FIRST_MS'), kTransferRetryFirst.inMilliseconds);
    expect(number('RETRY_EVERY_MS'), kTransferRetryEvery.inMilliseconds);
    expect(number('DISCONNECT_GRACE_MS'), kTransferDisconnectGrace.inMilliseconds);
    expect(number('MAX_FILES'), kTransferMaxFiles);
  });
}
