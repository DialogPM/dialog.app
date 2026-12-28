// Direct file transfers: files of any size from this phone straight to the peer's device.
//
// The same as on the desktop (app/src/store/transfers.ts, where the flow is described): the
// bytes go over a WebRTC data channel between the two apps and never through the server, not
// even through its relay; the core carries the signaling end-to-end encrypted and keeps the
// transfer's entry in the conversation; what travels on the channel is transfer_protocol.dart.
//
// Android only (services/transfer_files.dart). While a transfer runs a foreground service keeps
// the app alive in the background; it is started when the user sends or accepts a transfer (or
// one left open by a restart is picked up) and stopped when the last one ends, never otherwise.
//
// A transfer left open when the app was closed, or the phone restarted, goes on by itself the
// next time the account connects (`restoreTransfers`): the core keeps, in the account's
// encrypted database, which files were offered or which folder was chosen.

import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';

import 'package:flutter/foundation.dart';
import 'package:flutter_webrtc/flutter_webrtc.dart';

import '../app/globals.dart';
import '../core/models.dart';
import '../features/conversation/attachments.dart' show confirmDangerousSave;
import '../l10n/i18n.dart';
import '../services/transfer_files.dart';
import '../widgets/dialogs.dart';
import '../widgets/toast.dart';
import 'call_checks.dart';
import 'call_settings.dart';
import 'transfer_protocol.dart';

/// "waiting" | "connecting" | "transferring" | "reconnecting"
typedef TransferPhase = String;

/// What the UI shows of a transfer that is running on this device.
class TransferView {
  const TransferView({required this.id, required this.conversationId, required this.outgoing, required this.phase, required this.total, required this.done, required this.rate});
  final String id;
  final String conversationId;
  final bool outgoing;
  final TransferPhase phase;
  final int total;
  final int done;

  /// Bytes per second, smoothed.
  final double rate;
}

/// The transfers running on this device, by id.
final transferRuns = ValueNotifier<Map<String, TransferView>>(const {});

/// The speed this device wants its transfers held to, in bytes per second (0: no limit).
int get transferLimit => kTransferRateChoices.contains(prefs.transferLimit) ? prefs.transferLimit : 0;

/// Sets the speed limit of this device's transfers, running ones included.
void setTransferLimit(int limit) {
  if (!kTransferRateChoices.contains(limit)) return;
  prefsNotifier.update((p) => p.copyWith(transferLimit: limit));
  for (final r in _runs.values) {
    _send(r, TransferFrame('rate', n: limit));
  }
  // The cards show the choice.
  transferRuns.value = {...transferRuns.value};
}

class _Run {
  _Run({required this.id, required this.conversationId, required this.peer, required this.device, required this.outgoing, required this.files});
  final String id;
  final String conversationId;
  final String peer;
  int? device;
  final bool outgoing;
  final List<TransferFile> files;
  List<TransferSource> sources = const [];
  String folder = '';
  String folderUri = '';

  /// The transfer's key, asked from the core once.
  String? key;
  RTCPeerConnection? pc;
  RTCDataChannel? dc;

  /// Counts connections: work started for an older one stops when it sees a newer number.
  int epoch = 0;
  bool everConnected = false;
  bool remoteSet = false;
  final remoteIce = <RTCIceCandidate>[];
  int remoteIceCount = 0;
  final localIce = <Map<String, dynamic>>[];
  Timer? iceTimer, connectTimer, retryTimer, graceTimer;
  TransferPhase phase = 'waiting';
  // Sender.
  int acked = 0;
  Completer<void>? wake;

  /// When more may be sent, under a speed limit (ms on [clock]); 0: at once.
  double nextAt = 0;

  /// The speed the other side asked for (0: none).
  int peerLimit = 0;
  // Receiver.
  int index = 0;
  String? fileId;

  /// The `.part` this transfer made for the file it is at; only that one is ever continued,
  /// cut or removed. Kept by the core, to be known after a restart.
  TransferPart? part;

  /// The run ended and what it received is to be removed.
  bool discarded = false;
  int received = 0, written = 0, lastAck = 0;
  final pending = BytesBuilder(copy: false);
  Future<void> writes = Future.value();
  // Progress.
  int done = 0, rateDone = 0;
  double rate = 0;
  final clock = Stopwatch();
  int rateAt = -1;
}

final _runs = <String, _Run>{};

/// Partial files left by transfers that ended early, by sender, folder, name and size: the same
/// file offered again goes on from there. For as long as the app runs.
final _leftParts = <(String, String, String, int), String>{};

(String, String, String, int) _partKey(_Run r) => (r.peer, r.folderUri, r.files[r.index].name, r.files[r.index].size);
int _lastPublish = 0;
final _publishClock = Stopwatch()..start();

void _publish(_Run r, [TransferPhase? phase]) {
  if (phase != null) r.phase = phase;
  if (!_runs.containsKey(r.id)) return;
  transferRuns.value = {
    ...transferRuns.value,
    r.id: TransferView(id: r.id, conversationId: r.conversationId, outgoing: r.outgoing, phase: r.phase, total: totalSize(r.files), done: r.done, rate: r.rate),
  };
}

/// The foreground service runs exactly while a transfer does.
void _syncService() {
  if (_runs.isEmpty) {
    unawaited(TransferFiles.stopService());
  } else {
    unawaited(TransferFiles.startService(title: tr('transfer.background'), channelName: tr('transfer.title')));
  }
}

void _progress(_Run r, int done) {
  r.done = done;
  if (!r.clock.isRunning) r.clock.start();
  final now = r.clock.elapsedMilliseconds;
  if (r.rateAt < 0) {
    r.rateAt = now;
    r.rateDone = done;
  } else if (now - r.rateAt >= 1000) {
    final inst = (done - r.rateDone) * 1000 / (now - r.rateAt);
    r.rate = r.rate == 0 ? inst : r.rate * 0.7 + inst * 0.3;
    r.rateAt = now;
    r.rateDone = done;
  }
  final t = _publishClock.elapsedMilliseconds;
  if (t - _lastPublish >= 300) {
    _lastPublish = t;
    _publish(r);
  }
}

Future<void> _signal(_Run r, String kind, [Object? data]) async {
  final device = r.device;
  // Before anyone accepted, only taking back our own offer has someone to tell: every device of the peer.
  if (device == null && !(kind == 'file_cancel' && r.outgoing)) return;
  try {
    await backend.fileTransferSignal(accountId: r.peer, transferId: r.id, kind: kind, data: data, targetDevice: device);
  } catch (e) {
    debugPrint('transfer signal $kind failed: $e');
  }
}

bool _open(_Run r) => r.dc?.state == RTCDataChannelState.RTCDataChannelOpen;

void _send(_Run r, TransferFrame frame) {
  if (_open(r)) unawaited(r.dc!.send(RTCDataChannelMessage(frame.encode())).catchError((Object _) {}));
}

void _wake(_Run r) {
  final w = r.wake;
  r.wake = null;
  if (w != null && !w.isCompleted) w.complete();
}

/// Closes the connection of a run (not the run).
void _disconnect(_Run r) {
  r.epoch++;
  final pc = r.pc, dc = r.dc;
  r.pc = null;
  r.dc = null;
  r.remoteSet = false;
  r.remoteIce.clear();
  r.remoteIceCount = 0;
  r.localIce.clear();
  r.iceTimer?.cancel();
  r.graceTimer?.cancel();
  r.iceTimer = r.graceTimer = null;
  _wake(r);
  if (dc != null) {
    dc.onDataChannelState = null;
    dc.onMessage = null;
    dc.onBufferedAmountLow = null;
    unawaited(dc.close().catchError((Object _) {}));
  }
  if (pc != null) {
    pc.onIceCandidate = null;
    pc.onConnectionState = null;
    pc.onDataChannel = null;
    unawaited(pc.close().catchError((Object _) {}));
  }
}

/// Stops writing the file in progress; its `.part` stays (to continue) unless [discard].
Future<void> _closeIncoming(_Run r, bool discard) async {
  final file = r.fileId;
  r.fileId = null;
  r.pending.clear();
  try {
    await r.writes;
  } catch (_) {}
  r.writes = Future.value();
  if (file != null) {
    try {
      await TransferFiles.close(file, discard: discard);
    } catch (_) {}
    return;
  }
  // Nothing open (the connection was down when the user cancelled): what the file in turn left
  // on disk is removed all the same.
  final made = r.part?.of(r.index);
  if (!discard || r.index >= r.files.length || r.folder.isEmpty || made == null) return;
  try {
    final next = r.files[r.index];
    final begun = await TransferFiles.begin(r.folder, next.name, next.size, made: made, key: await _key(r), transfer: r.id, index: r.index);
    await TransferFiles.close(begun.file, discard: true);
  } catch (_) {
    // The folder is gone; there is nothing to remove.
  }
}

/// Ends a run for good and forgets it.
Future<void> _finish(_Run r, {bool discard = false}) async {
  if (_runs.remove(r.id) == null) return;
  r.discarded = discard;
  for (final t in [r.iceTimer, r.connectTimer, r.retryTimer, r.graceTimer]) {
    t?.cancel();
  }
  _disconnect(r);
  if (r.outgoing) {
    if (r.sources.isNotEmpty) unawaited(TransferFiles.forget([for (final s in r.sources) s.id]).catchError((Object _) {}));
  } else {
    await _closeIncoming(r, discard);
    final left = r.part?.of(r.index);
    if (!discard && left != null && r.index < r.files.length) _leftParts[_partKey(r)] = left;
    if (r.folder.isNotEmpty) unawaited(TransferFiles.forgetFolder(r.folder).catchError((Object _) {}));
  }
  transferRuns.value = {...transferRuns.value}..remove(r.id);
  _syncService();
}

Future<String> _key(_Run r) async => r.key ??= await backend.fileTransferKey(r.id);

Future<void> _setStatus(String id, String status, [int? device]) async {
  try {
    await backend.fileTransferStatus(id, status, device: device);
  } catch (e) {
    debugPrint('transfer status failed: $e');
  }
}

/// Gives up on a run: tells the peer, marks the entry, says why.
Future<void> _fail(_Run r, String? message) async {
  _send(r, const TransferFrame('cancel'));
  unawaited(_signal(r, 'file_cancel'));
  await _setStatus(r.id, 'failed');
  await _finish(r);
  if (message != null) showToast(message, error: true);
}

Future<RTCPeerConnection> _newPeerConnection(_Run r) async {
  var servers = const <Map<String, dynamic>>[];
  try {
    servers = directIceServers(await backend.getIceServers());
  } catch (e) {
    debugPrint('ICE servers unavailable: $e');
  }
  final pc = await createPeerConnection({'iceServers': servers, 'sdpSemantics': 'unified-plan', 'continualGatheringPolicy': 'gather_continually'});
  r.pc = pc;
  pc.onIceCandidate = (c) {
    final line = c.candidate;
    // Never through a relay: a transfer is direct or it is not.
    if (r.pc != pc || line == null || line.isEmpty || isRelayCandidate(line)) return;
    r.localIce.add(Map<String, dynamic>.from(c.toMap() as Map));
    r.iceTimer ??= Timer(const Duration(milliseconds: 150), () {
      r.iceTimer = null;
      if (r.pc != pc || r.localIce.isEmpty) return;
      final batch = List<Map<String, dynamic>>.of(r.localIce);
      r.localIce.clear();
      unawaited(_signal(r, 'file_ice', {'candidates': batch}));
    });
  };
  pc.onConnectionState = (state) {
    if (r.pc != pc) return;
    r.graceTimer?.cancel();
    r.graceTimer = null;
    switch (state) {
      case RTCPeerConnectionState.RTCPeerConnectionStateFailed || RTCPeerConnectionState.RTCPeerConnectionStateClosed:
        _dropped(r);
      case RTCPeerConnectionState.RTCPeerConnectionStateDisconnected:
        r.graceTimer = Timer(kTransferDisconnectGrace, () {
          if (r.pc == pc) _dropped(r);
        });
      default:
    }
  };
  return pc;
}

void _wireChannel(_Run r, RTCDataChannel dc) {
  r.dc = dc;
  dc.bufferedAmountLowThreshold = kTransferBufferLow;
  dc.onBufferedAmountLow = (_) => _wake(r);
  void opened() {
    if (r.dc != dc || r.phase == 'transferring') return;
    r.everConnected = true;
    r.connectTimer?.cancel();
    r.retryTimer?.cancel();
    r.connectTimer = r.retryTimer = null;
    r.rateAt = -1;
    r.rate = 0;
    r.nextAt = 0;
    r.peerLimit = 0;
    _publish(r, 'transferring');
    // Each side says what speed it wants; the sender keeps to the lower.
    _send(r, TransferFrame('rate', n: transferLimit));
    if (!r.outgoing) unawaited(_requestFile(r));
  }

  dc.onDataChannelState = (state) {
    if (r.dc != dc) return;
    if (state == RTCDataChannelState.RTCDataChannelOpen) opened();
    if (state == RTCDataChannelState.RTCDataChannelClosed) _dropped(r);
  };
  dc.onMessage = (m) {
    if (r.dc != dc) return;
    if (m.isBinary) {
      if (!r.outgoing) _receiveBytes(r, m.binary);
      return;
    }
    final frame = parseTransferFrame(m.text);
    if (frame?.t == 'rate') {
      r.peerLimit = frame!.n;
      return;
    }
    if (frame != null) unawaited(r.outgoing ? _senderFrame(r, frame) : _receiverFrame(r, frame));
  };
  // A channel handed over already open never reports the change.
  if (dc.state == RTCDataChannelState.RTCDataChannelOpen) opened();
}

/// The connection is gone while the transfer is not over: wait for it to be rebuilt.
void _dropped(_Run r) {
  if (!_runs.containsKey(r.id) || (r.pc == null && r.dc == null)) return;
  _disconnect(r);
  r.rate = 0;
  _publish(r, r.everConnected ? 'reconnecting' : 'connecting');
  if (r.outgoing) return;
  unawaited(_closeIncoming(r, false).then((_) => _scheduleRetry(r, kTransferRetryFirst)));
}

/// The receiver asks the sender for a new connection, again and again while the app runs.
void _scheduleRetry(_Run r, Duration delay) {
  if (!_runs.containsKey(r.id) || r.retryTimer != null) return;
  r.retryTimer = Timer(delay, () {
    r.retryTimer = null;
    if (!_runs.containsKey(r.id) || _open(r)) return;
    unawaited(_signal(r, 'file_resume'));
    _scheduleRetry(r, kTransferRetryEvery);
  });
}

/// No first connection in time.
void _armConnectTimeout(_Run r) {
  r.connectTimer?.cancel();
  r.connectTimer = Timer(kTransferConnectTimeout, () {
    r.connectTimer = null;
    if (!_runs.containsKey(r.id) || r.everConnected) return;
    // The sender never answered: its app is not open. The transfer stays accepted and starts
    // by itself when the sender is there (we go on asking).
    if (!r.outgoing && r.pc == null) {
      showToast(tr('transfer.peerOffline'));
      r.everConnected = true;
      _publish(r, 'reconnecting');
      return _scheduleRetry(r, kTransferRetryFirst);
    }
    unawaited(_fail(r, tr('transfer.noRoute')));
  });
}

// --- sender -----------------------------------------------------------------------------------

Future<void> _connectOut(_Run r) async {
  _disconnect(r);
  final epoch = r.epoch;
  _publish(r, r.everConnected ? 'reconnecting' : 'connecting');
  if (!r.everConnected) _armConnectTimeout(r);
  final pc = await _newPeerConnection(r);
  if (r.epoch != epoch) return unawaited(pc.close());
  try {
    _wireChannel(r, await pc.createDataChannel('files', RTCDataChannelInit()..ordered = true));
    // Data only. Left to itself the package also offers to receive sound and video, and such a
    // description is not one of a file transfer: the core refuses to send it.
    final offer = await pc.createOffer(const {
      'mandatory': {'OfferToReceiveAudio': false, 'OfferToReceiveVideo': false},
      'optional': <dynamic>[],
    });
    if (!validDataSdp(offer.sdp ?? '')) throw StateError('the offer is not a data-only description');
    await pc.setLocalDescription(offer);
    if (r.epoch != epoch) return;
    await _signal(r, 'file_sdp', {'type': 'offer', 'sdp': offer.sdp});
  } catch (e) {
    debugPrint('transfer: offer failed: $e');
    _dropped(r);
  }
}

/// Waits until the sender may put more on the channel (the window and the buffer allow it).
Future<bool> _waitRoom(_Run r, int epoch, int position) async {
  while (true) {
    if (r.epoch != epoch || !_open(r)) return false;
    if (position - r.acked <= kTransferWindow && (r.dc!.bufferedAmount ?? 0) <= kTransferBufferHigh) return true;
    final w = r.wake = Completer<void>();
    await w.future.timeout(const Duration(milliseconds: 250), onTimeout: () {});
    if (identical(r.wake, w)) r.wake = null;
    // The package's count of buffered bytes only moves with events: ask for the real one.
    if (r.epoch == epoch && _open(r)) {
      try {
        await r.dc!.getBufferedAmount();
      } catch (_) {}
    }
  }
}

/// Serves one file from [offset] to its end, if the receiver's [have] bytes are its beginning.
Future<void> _pump(_Run r, int index, int offset, String have) async {
  final epoch = r.epoch;
  final file = r.files[index];
  final source = r.sources[index];
  Future<void> unreadable(Object e) async {
    debugPrint('transfer: read failed: $e');
    if (r.epoch == epoch) await _fail(r, tr('transfer.readError', args: {'name': file.name}));
  }

  String before;
  try {
    // Reads the file up to [offset] for its fingerprint: long for a large part already sent.
    before = await TransferFiles.sealBegin(source.id, key: await _key(r), transfer: r.id, index: index, offset: offset);
  } catch (e) {
    return unreadable(e);
  }
  if (r.epoch != epoch) return;
  // What the receiver holds is not the beginning of this file: it starts the file over.
  if (before != have) return offset == 0 ? _fail(r, null) : _send(r, TransferFrame('redo', i: index));
  var pos = offset;
  r.acked = offset;
  if (!r.clock.isRunning) r.clock.start();
  while (true) {
    // Under a speed limit: not before the last block's share of time has passed.
    final pause = r.nextAt - r.clock.elapsedMilliseconds;
    if (pause > 0) await Future<void>.delayed(Duration(milliseconds: pause.ceil()));
    if (!await _waitRoom(r, epoch, pos)) return;
    Uint8List block;
    try {
      block = await TransferFiles.sealNext(source.id);
    } catch (e) {
      return unreadable(e);
    }
    if (r.epoch != epoch) return;
    if (block.isEmpty) break;
    for (var at = 0; at < block.length; at += kTransferChunk) {
      if (!_open(r) || r.epoch != epoch) return;
      final end = at + kTransferChunk < block.length ? at + kTransferChunk : block.length;
      try {
        await r.dc!.send(RTCDataChannelMessage.fromBinary(Uint8List.sublistView(block, at, end)));
      } catch (e) {
        debugPrint('transfer: send failed: $e');
        return;
      }
    }
    pos += transferPlainLength(block.length);
    _progress(r, overallDone(r.files, index, pos));
    final rate = effectiveTransferRate(transferLimit, r.peerLimit);
    final now = r.clock.elapsedMilliseconds.toDouble();
    r.nextAt = rate > 0 ? (now > r.nextAt ? now : r.nextAt) + transferPaceDelay(block.length, rate) : 0;
  }
  ({String hash, int size}) end;
  try {
    end = await TransferFiles.sealEnd(source.id);
  } catch (e) {
    return unreadable(e);
  }
  if (r.epoch != epoch) return;
  // Not the size that was offered: the file changed or went away since.
  if (end.size != file.size) return unreadable('size ${end.size}, offered ${file.size}');
  _send(r, TransferFrame('end', i: index, h: end.hash));
}

Future<void> _senderFrame(_Run r, TransferFrame f) async {
  switch (f.t) {
    case 'get':
      if (!validTransferGet(r.files, f)) return _fail(r, null);
      return _pump(r, f.i, f.o, f.h);
    case 'ack':
      if (f.n > r.acked) r.acked = f.n;
      _wake(r);
    case 'done':
      await _setStatus(r.id, 'done', r.device);
      return _finish(r);
    case 'cancel':
      await _setStatus(r.id, 'cancelled');
      return _finish(r);
  }
}

// --- receiver ---------------------------------------------------------------------------------

Future<void> _connectIn(_Run r, String sdp) async {
  _disconnect(r);
  final epoch = r.epoch;
  await _closeIncoming(r, false);
  final pc = await _newPeerConnection(r);
  if (r.epoch != epoch) return unawaited(pc.close());
  pc.onDataChannel = (channel) {
    if (r.pc == pc && channel.label == 'files' && r.dc == null) _wireChannel(r, channel);
  };
  try {
    await pc.setRemoteDescription(RTCSessionDescription(sdp, 'offer'));
    r.remoteSet = true;
    await _flushRemoteIce(r);
    final answer = await pc.createAnswer();
    await pc.setLocalDescription(answer);
    if (r.epoch != epoch) return;
    await _signal(r, 'file_sdp', {'type': 'answer', 'sdp': answer.sdp});
  } catch (e) {
    debugPrint('transfer: answer failed: $e');
    _dropped(r);
  }
}

/// Opens the next file (continuing its `.part`) and asks the sender for the rest of it.
Future<void> _requestFile(_Run r) async {
  final epoch = r.epoch;
  final file = r.files[r.index];
  try {
    // Reads what is already there for its fingerprint: long for a large part already received.
    final index = r.index;
    final made = r.part?.of(index) ?? _leftParts.remove(_partKey(r));
    final begun = await TransferFiles.begin(r.folder, file.name, file.size, made: made, key: await _key(r), transfer: r.id, index: index);
    final fresh = begun.part != made;
    // The connection went meanwhile: one just made holds nothing and goes, an older one stays.
    final stale = r.epoch != epoch;
    if (_runs[r.id] == r && !(stale && fresh) && r.part?.of(index) != begun.part) {
      r.part = TransferPart(index, begun.part);
      _remember(r);
    }
    if (stale) return unawaited(TransferFiles.close(begun.file, discard: fresh || r.discarded).catchError((Object _) {}));
    r.fileId = begun.file;
    r.received = r.written = r.lastAck = begun.offset;
    _progress(r, overallDone(r.files, r.index, begun.offset));
    _send(r, TransferFrame('get', i: r.index, o: begun.offset, h: begun.hash));
  } catch (e) {
    debugPrint('transfer: cannot open the file: $e');
    unawaited(_fail(r, tr('transfer.diskError')));
  }
}

/// Writes what has gathered to disk, in order, and acknowledges it now and then.
void _flush(_Run r) {
  final file = r.fileId;
  if (file == null || r.pending.isEmpty) return;
  final epoch = r.epoch;
  final block = r.pending.takeBytes();
  r.writes = r.writes.then((_) async {
    if (r.epoch != epoch || r.fileId != file) return;
    try {
      r.written = await TransferFiles.write(file, block);
    } catch (e) {
      debugPrint('transfer: write failed: $e');
      // A record that is not the next one of this file under our key: not what was sent.
      final tampered = '$e'.contains('record');
      if (_runs.containsKey(r.id)) unawaited(_fail(r, tr(tampered ? 'transfer.corrupt' : 'transfer.diskError')));
      return;
    }
    _progress(r, overallDone(r.files, r.index, r.written));
    if (r.written - r.lastAck >= kTransferAckEvery) {
      r.lastAck = r.written;
      _send(r, TransferFrame('ack', n: r.written));
    }
  });
}

void _receiveBytes(_Run r, Uint8List bytes) {
  if (r.fileId == null || r.index >= r.files.length) return;
  // One sealed record per frame.
  if (bytes.length <= kTransferRecordOverhead || bytes.length > kTransferChunk) return unawaited(_fail(r, null));
  r.received += bytes.length - kTransferRecordOverhead;
  // More than the offer announced is not this file.
  if (r.received > r.files[r.index].size) return unawaited(_fail(r, null));
  r.pending.add(bytes);
  if (r.pending.length >= kTransferWriteBlock) _flush(r);
}

Future<void> _receiverFrame(_Run r, TransferFrame f) async {
  switch (f.t) {
    case 'end':
      final fileId = r.fileId;
      if (f.i != r.index || fileId == null) return;
      final epoch = r.epoch;
      final file = r.files[r.index];
      _flush(r);
      await r.writes;
      if (r.epoch != epoch || !_runs.containsKey(r.id)) return;
      if (r.written != file.size) return _fail(r, null);
      try {
        await TransferFiles.finish(fileId, f.h);
      } catch (e) {
        debugPrint('transfer: cannot finish the file: $e');
        // Another fingerprint than the sender's: the file was removed.
        final changed = '$e'.contains('fingerprint');
        if (changed) r.fileId = r.part = null;
        return _fail(r, tr(changed ? 'transfer.corrupt' : 'transfer.diskError'));
      }
      r.fileId = r.part = null;
      r.index++;
      if (r.index < r.files.length) return _requestFile(r);
      _send(r, const TransferFrame('done'));
      unawaited(_signal(r, 'file_done'));
      await _setStatus(r.id, 'done', r.device);
      return _finish(r);
    case 'redo':
      // What we hold is not the beginning of the sender's file: this file starts over.
      final fileId = r.fileId;
      if (f.i != r.index || fileId == null) return;
      final epoch = r.epoch;
      r.pending.clear();
      try {
        await r.writes;
      } catch (_) {}
      if (r.epoch != epoch || r.fileId != fileId) return;
      try {
        await TransferFiles.restart(fileId);
      } catch (e) {
        debugPrint('transfer: cannot start the file over: $e');
        return _fail(r, tr('transfer.diskError'));
      }
      r.received = r.written = r.lastAck = 0;
      _progress(r, overallDone(r.files, r.index, 0));
      return _send(r, TransferFrame('get', i: r.index, o: 0, h: kTransferEmptyFingerprint));
    case 'cancel':
      // The sender stopped: what is on disk stays, to be continued if it is offered again.
      await _setStatus(r.id, 'cancelled');
      return _finish(r);
  }
}

// --- signals ----------------------------------------------------------------------------------

Future<void> _flushRemoteIce(_Run r) async {
  final pc = r.pc;
  if (pc == null || !r.remoteSet) return;
  final list = List<RTCIceCandidate>.of(r.remoteIce);
  r.remoteIce.clear();
  for (final c in list) {
    try {
      await pc.addCandidate(c);
    } catch (e) {
      debugPrint('transfer: bad ICE candidate: $e');
    }
  }
}

String? _peerOf(String conversationId) => store.data.conversations[conversationId]?.peerAccountId;

Future<void> handleTransferSignal(Json ev) async {
  final kind = '${ev['kind']}', id = '${ev['transfer_id']}', account = '${ev['account_id']}';
  final device = (ev['device_id'] as num?)?.toInt();
  final data = ev['data'];
  if (kind == 'file_offer') {
    final conv = '${ev['conversation_id']}';
    if (store.data.activeId != conv) {
      showToast(tr('transfer.offerToast', args: {'name': store.data.conversations[conv]?.title ?? ''}));
    }
    return;
  }
  // A signal that comes while the transfers of before a restart are being picked up waits.
  await _restoring;
  final r = _runs[id];
  if (r == null) {
    // Accepted, but the files are no longer at hand (they changed or went away since).
    if ((kind == 'file_accept' || kind == 'file_resume') && device != null && TransferFiles.supported) {
      try {
        await backend.fileTransferSignal(accountId: account, transferId: id, kind: 'file_cancel', targetDevice: device);
      } catch (_) {}
      await _setStatus(id, 'cancelled');
    }
    return;
  }
  if (account != r.peer || (r.device != null && device != r.device)) return;
  switch (kind) {
    case 'file_accept' || 'file_resume':
      if (!r.outgoing) return;
      r.device = device;
      await _setStatus(r.id, 'active', r.device);
      return _connectOut(r);
    case 'file_decline' || 'file_done' || 'file_cancel':
      // The core already moved the entry.
      return _finish(r);
    case 'file_sdp':
      if (data is! Map) return;
      final type = data['type'], sdp = data['sdp'];
      if (sdp is! String || !validDataSdp(sdp)) return;
      if (type == 'offer' && !r.outgoing) return _connectIn(r, sdp);
      final pc = r.pc;
      if (type == 'answer' && r.outgoing && pc != null && !r.remoteSet) {
        try {
          await pc.setRemoteDescription(RTCSessionDescription(sdp, 'answer'));
          r.remoteSet = true;
          await _flushRemoteIce(r);
        } catch (e) {
          debugPrint('transfer: bad answer: $e');
          _dropped(r);
        }
      }
    case 'file_ice':
      final list = data is Map && data['candidates'] is List ? data['candidates'] as List : const [];
      for (final raw in list) {
        final c = cleanCandidate(raw);
        if (c == null || isRelayCandidate(c.candidate) || r.remoteIceCount >= maxRemoteIce) continue;
        r.remoteIceCount++;
        r.remoteIce.add(RTCIceCandidate(c.candidate, c.sdpMid, c.sdpMLineIndex));
      }
      return _flushRemoteIce(r);
  }
}

// --- what the user does -----------------------------------------------------------------------

/// Says once what a direct transfer means (the peer sees our IP address; keep the app open).
Future<bool> _notice() async {
  if (prefs.transferNoticeSeen) return true;
  final context = navigatorKey.currentContext;
  if (context == null) return false;
  final ok = await showConfirm(context, title: tr('transfer.noticeTitle'), body: tr('transfer.noticeBody'), confirmLabel: tr('transfer.noticeOk'), danger: false);
  if (ok) prefsNotifier.update((p) => p.copyWith(transferNoticeSeen: true));
  return ok;
}

/// Before a transfer opens a direct connection. Usually the one-time notice; with relay-only
/// calls on, the user hides their IP address, so every transfer asks for their yes right here
/// (the core wants it as `direct_ok`) and the setting stays as it is. `null`: the user said no.
Future<bool?> _agreed() async {
  if (!ownRelayOnly()) return await _notice() ? false : null;
  final context = navigatorKey.currentContext;
  if (context == null) return null;
  final ok = await showConfirm(context, title: tr('transfer.noticeTitle'), body: tr('transfer.relayAsk'), confirmLabel: tr('transfer.noticeOk'), danger: false);
  return ok ? true : null;
}

void _refused(Object e) {
  debugPrint('transfer: refused: $e');
  showToast(tr('transfer.failed'), error: true);
}

/// Picks files and offers them to the peer of a direct conversation.
Future<void> offerFiles(String conversationId) async {
  final peer = _peerOf(conversationId);
  if (!TransferFiles.supported || peer == null) return;
  final directOk = await _agreed();
  if (directOk == null) return;
  var sources = const <TransferSource>[];
  try {
    sources = await TransferFiles.pickSources();
    if (sources.isEmpty) return;
    if (sources.length > kTransferMaxFiles) {
      unawaited(TransferFiles.forget([for (final s in sources) s.id]));
      return showToast(tr('transfer.tooMany', args: {'max': kTransferMaxFiles}), error: true);
    }
    final files = [for (final s in sources) TransferFile(s.name, s.size)];
    final id = await backend.fileTransferOffer(conversationId, [for (final f in files) f.toJson()], directOk: directOk);
    final r = _Run(id: id, conversationId: conversationId, peer: peer, device: null, outgoing: true, files: files)..sources = sources;
    _runs[id] = r;
    _publish(r, 'waiting');
    _syncService();
    _remember(r);
  } catch (e) {
    if (sources.isNotEmpty) unawaited(TransferFiles.forget([for (final s in sources) s.id]).catchError((Object _) {}));
    _refused(e);
  }
}

/// Accepts an offer (or continues an interrupted transfer): asks for a folder, then for the files.
Future<void> acceptTransfer(String conversationId, TransferEntry entry) async {
  final peer = _peerOf(conversationId);
  final device = entry.device;
  if (!TransferFiles.supported || peer == null || device == null || _runs.containsKey(entry.id)) return;
  // Programs and the like are asked about here, before any byte is written, as for attachments.
  if (!await confirmDangerousSave([for (final f in entry.files) (f.name, '')])) return;
  final directOk = await _agreed();
  if (directOk == null) return;
  ({String token, String uri})? folder;
  try {
    folder = await TransferFiles.pickFolder();
  } catch (e) {
    debugPrint('transfer: folder picker failed: $e');
  }
  if (folder == null || _runs.containsKey(entry.id)) return;
  try {
    await backend.fileTransferSignal(accountId: peer, transferId: entry.id, kind: 'file_accept', targetDevice: device, directOk: directOk);
  } catch (e) {
    return _refused(e);
  }
  final r = _Run(id: entry.id, conversationId: conversationId, peer: peer, device: device, outgoing: false, files: entry.files)
    ..folder = folder.token
    ..folderUri = folder.uri;
  _runs[r.id] = r;
  _publish(r, 'connecting');
  _syncService();
  _remember(r);
  await _setStatus(r.id, 'active', device);
  _armConnectTimeout(r);
}

Future<void> declineTransfer(String conversationId, TransferEntry entry) async {
  final peer = _peerOf(conversationId);
  final device = entry.device;
  if (peer == null || device == null) return;
  try {
    await backend.fileTransferSignal(accountId: peer, transferId: entry.id, kind: 'file_decline', targetDevice: device);
  } catch (_) {}
  await _setStatus(entry.id, 'declined');
}

/// Stops a transfer from this side, running or not. What was received so far is removed.
Future<void> cancelTransfer(String conversationId, TransferEntry entry) async {
  final r = _runs[entry.id];
  if (r != null) {
    _send(r, const TransferFrame('cancel'));
    // The run ends here and now: a connection that drops while the peer is told must not be
    // taken for an interruption (which keeps the partial file).
    final ended = _finish(r, discard: true);
    await _signal(r, 'file_cancel');
    await _setStatus(r.id, 'cancelled');
    return ended;
  }
  final peer = _peerOf(conversationId);
  final device = entry.device;
  if (peer != null && (device != null || entry.fromMe)) {
    try {
      await backend.fileTransferSignal(accountId: peer, transferId: entry.id, kind: 'file_cancel', targetDevice: device);
    } catch (_) {}
  }
  await _setStatus(entry.id, 'cancelled');
}

// --- going on after a restart -----------------------------------------------------------------

/// Has the core keep what this side needs to go on with the transfer after a restart.
void _remember(_Run r) {
  final local = r.outgoing
      ? {
          'sources': [
            for (final s in r.sources) {'uri': s.uri, 'name': s.name, 'size': s.size},
          ],
        }
      : {'folder': r.folderUri, 'part': ?r.part?.toJson()};
  unawaited(backend.fileTransferLocalSet(r.id, jsonEncode(local)).catchError((Object e) => debugPrint('transfer: cannot be kept for a restart: $e')));
}

Future<void> _restoring = Future.value();

/// Picks up the transfers that were open when the app was last closed (or the phone was
/// restarted): a sender is ready again for its receiver, a receiver asks for the rest. Called
/// whenever the account connects; transfers already running are left alone.
Future<void> restoreTransfers() {
  if (!TransferFiles.supported) return Future.value();
  return _restoring = _restoring.then((_) async {
    List<Json> list;
    try {
      list = await backend.fileTransfersResumable();
    } catch (e) {
      // No account is open yet.
      return debugPrint('transfer: nothing to pick up: $e');
    }
    for (final item in list) {
      try {
        await _restore(item);
      } catch (e) {
        debugPrint('transfer: cannot pick one up: $e');
      }
    }
    _syncService();
  });
}

Future<void> _restore(Json item) async {
  final entry = parseTransferEntry(jsonEncode(item['entry']));
  final local = jsonDecode('${item['local']}');
  if (entry == null || local is! Map || _runs.containsKey(entry.id)) return;
  final conv = '${item['conversation_id']}', peer = '${item['account_id']}';
  if (entry.fromMe) {
    final kept = local['sources'];
    final sources = kept is List ? await TransferFiles.restoreSources([for (final s in kept.whereType<Map>()) Map<String, Object>.from(s)]) : null;
    if (sources == null || sources.length != entry.files.length) {
      // A file changed or is gone: the transfer cannot go on.
      final device = entry.device;
      if (device != null) {
        try {
          await backend.fileTransferSignal(accountId: peer, transferId: entry.id, kind: 'file_cancel', targetDevice: device);
        } catch (_) {}
      }
      await _setStatus(entry.id, 'failed');
      return showToast(tr('transfer.readError', args: {'name': entry.files.first.name}), error: true);
    }
    final r = _Run(id: entry.id, conversationId: conv, peer: peer, device: entry.device, outgoing: true, files: entry.files)
      ..sources = sources
      // Started before: from here on a connection is waited for without a limit.
      ..everConnected = entry.status == 'active';
    _runs[r.id] = r;
    _publish(r, entry.status == 'active' ? 'reconnecting' : 'waiting');
  } else if (entry.status == 'active' && entry.device != null && local['folder'] is String) {
    final uri = local['folder'] as String;
    final folder = await TransferFiles.restoreFolder(uri);
    if (folder == null) return;
    final r = _Run(id: entry.id, conversationId: conv, peer: peer, device: entry.device, outgoing: false, files: entry.files)
      ..folder = folder
      ..folderUri = uri
      ..part = TransferPart.parse(local['part'])
      ..everConnected = true;
    _runs[r.id] = r;
    _publish(r, 'reconnecting');
    unawaited(_signal(r, 'file_resume'));
    _scheduleRetry(r, kTransferRetryEvery);
  }
}
