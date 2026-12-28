// What the two ends of a direct file transfer say to each other on the data channel, and the
// numbers both must agree on. The desktop app speaks the same (app/src/lib/transferProtocol.ts,
// where the exchange is described); the cases in test/fixtures/transfer_protocol_cases.json hold
// both to it.

import 'dart:convert';

/// Largest binary frame: one sealed record.
const kTransferChunk = 64 * 1024;
/// Bytes a record adds to the file bytes it carries (nonce and tag).
const kTransferRecordOverhead = 28;
/// Fingerprint of no bytes at all (a file asked for from its start).
const kTransferEmptyFingerprint = 'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855';
/// The receiver writes to disk once it holds this much.
const kTransferWriteBlock = 1024 * 1024;
/// The receiver acknowledges at least this often (bytes written since the last "ack").
const kTransferAckEvery = 4 * 1024 * 1024;
/// The sender stops when this far ahead of the last "ack".
const kTransferWindow = 32 * 1024 * 1024;
/// The sender lets the channel's own buffer drain below this before sending more.
const kTransferBufferHigh = 8 * 1024 * 1024;
const kTransferBufferLow = 1024 * 1024;
/// A first connection that is not up after this long is not possible between the two networks.
const kTransferConnectTimeout = Duration(seconds: 45);
/// After the connection drops the receiver asks again after this long, then at this interval.
const kTransferRetryFirst = Duration(seconds: 5);
const kTransferRetryEvery = Duration(seconds: 20);
/// A connection that says "disconnected" for this long is treated as gone.
const kTransferDisconnectGrace = Duration(seconds: 15);
const kTransferMaxFiles = 200;
/// The speed limits a person can choose, in bytes per second (0: none).
const kTransferRateChoices = [0, 1 * 1024 * 1024, 5 * 1024 * 1024, 10 * 1024 * 1024, 25 * 1024 * 1024];
const _maxText = 256;
/// Sizes stay exact in the desktop's numbers (2^53 - 1).
const _maxSafe = 9007199254740991;

class TransferFile {
  const TransferFile(this.name, this.size);
  final String name;
  final int size;
  Map<String, Object> toJson() => {'name': name, 'size': size};
}

/// The transfer's entry in the conversation (the value of its `file_transfer` system message).
class TransferEntry {
  const TransferEntry({required this.id, required this.files, required this.status, required this.fromMe, this.device});
  final String id;
  final List<TransferFile> files;

  /// "offered" | "active" | "done" | "declined" | "cancelled" | "failed"
  final String status;
  final bool fromMe;
  final int? device;

  bool get open => status == 'offered' || status == 'active';
  int get total => totalSize(files);
}

/// A text frame: `t` is "get" (i, o, h), "ack" (n), "end" (i, h), "redo" (i), "rate" (n: the
/// speed that side wants the transfer held to, in bytes per second, 0 for none), "done" or
/// "cancel". `h` is a fingerprint (SHA-256, hex): in "get", of the `o` bytes the receiver
/// already holds; in "end", of the whole file.
class TransferFrame {
  const TransferFrame(this.t, {this.i = 0, this.o = 0, this.n = 0, this.h = ''});
  final String t;
  final int i;
  final int o;
  final int n;
  final String h;

  String encode() => jsonEncode(switch (t) {
        'get' => {'t': t, 'i': i, 'o': o, 'h': h},
        'ack' => {'t': t, 'n': n},
        'end' => {'t': t, 'i': i, 'h': h},
        'redo' => {'t': t, 'i': i},
        'rate' => {'t': t, 'r': n},
        _ => {'t': t},
      });
}

bool _whole(Object? v) => v is int && v >= 0 && v <= _maxSafe;
final _fingerprint = RegExp(r'^[0-9a-f]{64}$');
bool _isFingerprint(Object? v) => v is String && _fingerprint.hasMatch(v);

/// File bytes carried by [sealed] bytes of whole records (only the last may be short).
int transferPlainLength(int sealed) => sealed - kTransferRecordOverhead * ((sealed + kTransferChunk - 1) ~/ kTransferChunk);

/// A text frame from the other side, or null if it is not one of ours.
TransferFrame? parseTransferFrame(String text) {
  if (text.length > _maxText) return null;
  Object? v;
  try {
    v = jsonDecode(text);
  } catch (_) {
    return null;
  }
  if (v is! Map) return null;
  switch (v['t']) {
    case 'get':
      return _whole(v['i']) && _whole(v['o']) && _isFingerprint(v['h']) ? TransferFrame('get', i: v['i'] as int, o: v['o'] as int, h: v['h'] as String) : null;
    case 'ack':
      return _whole(v['n']) ? TransferFrame('ack', n: v['n'] as int) : null;
    case 'end':
      return _whole(v['i']) && _isFingerprint(v['h']) ? TransferFrame('end', i: v['i'] as int, h: v['h'] as String) : null;
    case 'redo':
      return _whole(v['i']) ? TransferFrame('redo', i: v['i'] as int) : null;
    case 'rate':
      return _whole(v['r']) ? TransferFrame('rate', n: v['r'] as int) : null;
    case 'done':
      return const TransferFrame('done');
    case 'cancel':
      return const TransferFrame('cancel');
    default:
      return null;
  }
}

/// The speed a transfer is held to when the two sides ask for [mine] and [theirs] (0: no limit).
int effectiveTransferRate(int mine, int theirs) => mine > 0 && theirs > 0 ? (mine < theirs ? mine : theirs) : (mine > 0 ? mine : theirs);

/// How long (ms) sending [bytes] takes at [rate] bytes per second: the pause before sending more.
double transferPaceDelay(int bytes, int rate) => rate > 0 ? bytes / rate * 1000 : 0;

/// Whether the sender may serve this "get": a file of the offer, from a byte inside it.
bool validTransferGet(List<TransferFile> files, TransferFrame f) => f.i < files.length && f.o <= files[f.i].size;

/// The entry behind a `file_transfer` system message, or null when its value is not one.
TransferEntry? parseTransferEntry(String? value) {
  if (value == null || value.isEmpty) return null;
  Object? v;
  try {
    v = jsonDecode(value);
  } catch (_) {
    return null;
  }
  if (v is! Map) return null;
  final id = v['id'], list = v['files'], status = v['status'];
  if (id is! String || list is! List || status is! String || list.isEmpty) return null;
  final files = <TransferFile>[];
  for (final f in list) {
    if (f is! Map || f['name'] is! String || !_whole(f['size'])) return null;
    files.add(TransferFile(f['name'] as String, f['size'] as int));
  }
  final device = v['device'];
  return TransferEntry(id: id, files: files, status: status, fromMe: v['from_me'] == true, device: device is int ? device : null);
}

int totalSize(List<TransferFile> files) => files.fold(0, (n, f) => n + f.size);

/// Bytes of the whole transfer done when file [index] stands at [position].
int overallDone(List<TransferFile> files, int index, int position) {
  var n = 0;
  for (var k = 0; k < index && k < files.length; k++) {
    n += files[k].size;
  }
  return n + position;
}

/// STUN servers only: what our server offers for calls, without the relays, plus the STUN
/// service every relay of ours also answers on. A transfer goes direct or not at all.
List<Map<String, dynamic>> directIceServers(List<Map<String, dynamic>> servers) {
  final out = <String>{};
  for (final s in servers) {
    final urls = s['urls'];
    for (final u in urls is List ? urls : [urls]) {
      if (u is! String) continue;
      if (u.startsWith('stun:') || u.startsWith('stuns:')) {
        out.add(u.split('?').first);
      } else if (u.startsWith('turn:')) {
        out.add('stun:${u.substring(5).split('?').first}');
      }
    }
  }
  return out.isEmpty ? const [] : [{'urls': out.toList()}];
}

/// Time left as h:mm:ss (or m:ss), for a rate in bytes per second; "" when unknown.
String transferTimeLeft(int remaining, double rate) {
  if (!(rate > 0) || remaining < 0) return '';
  final s = (remaining / rate).ceil();
  if (s > 99 * 3600) return '';
  final h = s ~/ 3600, m = (s % 3600) ~/ 60;
  final sec = (s % 60).toString().padLeft(2, '0');
  return h > 0 ? '$h:${m.toString().padLeft(2, '0')}:$sec' : '$m:$sec';
}

/// The `.part` a transfer made for its file number [index], as the native side names it.
class TransferPart {
  const TransferPart(this.index, this.name);
  final int index;
  final String name;

  /// Its name, if it is the one of file number [i].
  String? of(int i) => i == index ? name : null;

  /// What the core keeps of it: `[index, name]`.
  List<Object> toJson() => [index, name];

  static TransferPart? parse(Object? kept) => switch (kept) {
        [final int index, final String name] when index >= 0 && name.isNotEmpty => TransferPart(index, name),
        _ => null,
      };
}
