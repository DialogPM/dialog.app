// The disk side of direct file transfers, on the phone's native side (channel "dialog/transfers").
// Android: android/app/src/main/kotlin/pm/dialog/chat/TransferFiles.kt, and TransferService.kt,
// the foreground service that keeps a transfer going in the background. iOS:
// ios/Runner/TransferFiles.swift; there a transfer runs while the app is open (the screen is
// kept awake) and goes on from what is on disk when the app is opened again.
//
// Files can be far larger than the app's storage, so nothing is copied: a file to send is read
// in place, and a received file is written straight into the folder the user chose. Neither a
// path reaches Dart: sources, folders and open files are named by tokens.
//
// Nor do a file's bytes reach Dart in the clear: the native side hands out and takes sealed
// records, made and opened with the transfer's key, and keeps each file's fingerprint.
//
// What the pickers give lasts across restarts (a lasting grant on Android, a bookmark on iOS);
// the addresses (`uri`) are kept by the
// core, in the account's encrypted database, to pick a transfer up again after a restart.

import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

class TransferSource {
  const TransferSource(this.id, this.name, this.size, this.uri);
  final String id;
  final String name;
  final int size;

  /// Where the system keeps the file (a content address), to find it again after a restart.
  final String uri;

  static TransferSource of(Map<Object?, Object?> e) => TransferSource('${e['id']}', '${e['name']}', (e['size'] as num).toInt(), '${e['uri']}');
}

class TransferFiles {
  TransferFiles._();

  static const _channel = MethodChannel('dialog/transfers');

  /// Direct transfers need the native side above.
  static bool get supported => !kIsWeb && (Platform.isAndroid || Platform.isIOS);

  /// The system file picker; the files stay where they are.
  static Future<List<TransferSource>> pickSources() async {
    final list = await _channel.invokeMethod<List<Object?>>('pickSources') ?? const [];
    return [for (final e in list.whereType<Map>()) TransferSource.of(e)];
  }

  /// The files of an offer made before a restart, as sources again; null if one of them is
  /// gone or is no longer the size that was offered.
  static Future<List<TransferSource>?> restoreSources(List<Map<String, Object>> kept) async {
    final list = await _channel.invokeMethod<List<Object?>>('restoreSources', {'sources': kept});
    return list == null ? null : [for (final e in list.whereType<Map>()) TransferSource.of(e)];
  }

  /// Forgets sources (the transfer is over) and gives up the grants on their files.
  static Future<void> forget(List<String> ids) => _channel.invokeMethod<void>('forget', {'ids': ids});

  /// Gets a source ready to be sent from [offset]; returns the fingerprint of what comes
  /// before (long for a large part: the file is read up to there).
  static Future<String> sealBegin(String id, {required String key, required String transfer, required int index, required int offset}) async {
    final r = await _channel.invokeMethod<Map<Object?, Object?>>('sealBegin', {'id': id, 'key': key, 'transfer': transfer, 'index': index, 'offset': offset});
    return '${r!['hash']}';
  }

  /// The next sealed records of a source (whole records, the file's last one short); empty at
  /// the end of the file.
  static Future<Uint8List> sealNext(String id) async => await _channel.invokeMethod<Uint8List>('sealNext', {'id': id}) ?? Uint8List(0);

  /// The source was read to its end: the fingerprint of the file and the bytes read.
  static Future<({String hash, int size})> sealEnd(String id) async {
    final r = await _channel.invokeMethod<Map<Object?, Object?>>('sealEnd', {'id': id});
    return (hash: '${r!['hash']}', size: (r['size'] as num).toInt());
  }

  /// The system folder picker; the folder's token and address, or null when nothing was chosen.
  static Future<({String token, String uri})?> pickFolder() async {
    final r = await _channel.invokeMethod<Map<Object?, Object?>>('pickFolder');
    return r == null ? null : (token: '${r['token']}', uri: '${r['uri']}');
  }

  /// The folder chosen before a restart, as a token again; null if it is gone.
  static Future<String?> restoreFolder(String uri) => _channel.invokeMethod<String>('restoreFolder', {'uri': uri});

  /// Forgets a folder (the transfer is over) and gives up the grant on it.
  static Future<void> forgetFolder(String folder) => _channel.invokeMethod<void>('forgetFolder', {'folder': folder});

  /// Opens the `.part` to receive a file into: [made], the one an earlier `begin` made for it
  /// (its `part`), else a new one under a free name (`<name>.part`, `<name> (1).part`...). One
  /// that is there and is not [made] is never opened. `offset` is what an interrupted transfer
  /// left there and `hash` its fingerprint.
  static Future<({String file, int offset, String hash, String part})> begin(String folder, String name, int size, {required String? made, required String key, required String transfer, required int index}) async {
    final r = await _channel.invokeMethod<Map<Object?, Object?>>('begin', {'folder': folder, 'name': name, 'size': size, 'made': made, 'key': key, 'transfer': transfer, 'index': index});
    return (file: '${r!['file']}', offset: (r['offset'] as num).toInt(), hash: '${r['hash']}', part: '${r['part']}');
  }

  /// Opens the sealed records in [bytes] and appends them; returns the bytes of the file
  /// written so far. Fails ("... record ...") on anything that is not the file's next record.
  static Future<int> write(String file, Uint8List bytes) async =>
      ((await _channel.invokeMethod<Object>('write', {'file': file, 'bytes': bytes})) as num).toInt();

  /// What is on disk is not the beginning of the sender's file: the file starts over.
  static Future<void> restart(String file) => _channel.invokeMethod<void>('restart', {'file': file});

  /// The file is whole: it gets its name (returned; numbered when taken), if its fingerprint
  /// is [hash], the sender's. Otherwise it is removed and this fails ("fingerprint ...").
  static Future<String> finish(String file, String hash) async => await _channel.invokeMethod<String>('finish', {'file': file, 'hash': hash}) ?? '';

  /// Stops writing a file. Its `.part` stays, to be continued, unless [discard].
  static Future<void> close(String file, {required bool discard}) =>
      _channel.invokeMethod<void>('close', {'file': file, 'discard': discard});

  /// Android: the ongoing notification that keeps a transfer running in the background. iOS:
  /// keeps the screen awake.
  static Future<void> startService({required String title, required String channelName}) async {
    if (!supported) return;
    try {
      await _channel.invokeMethod<void>('startService', {'title': title, 'channelName': channelName});
    } catch (e) {
      debugPrint('transfer service: $e');
    }
  }

  static Future<void> stopService() async {
    if (!supported) return;
    try {
      await _channel.invokeMethod<void>('stopService');
    } catch (e) {
      debugPrint('transfer service: $e');
    }
  }
}
