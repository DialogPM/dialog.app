// The emergency password and the wipe after wrong passwords also delete local backups, for
// the accounts whose user chose so (crates/chat-core/src/engine/backup.rs, profiles.rs).
//
// The core deletes what it can reach: on iOS the Backups folder itself, on Android only the
// app's staging folder. The copies the user sees on Android are in the folder picked through
// the system, which only the app can reach: the core names it in a `local_backup_purge` event
// (the address of the folder and the start of the account's file names) and this deletes them
// there (BackupFolder.kt "deleteAll": the finished backups and the copies cut short).
//
// The event comes for every account concerned, open or not, also while the app shows the
// start screen or the app lock: the listener is started with the event bridge, before the core.
// Nothing is kept of a purge that could not be done (the folder's grant was withdrawn, the
// storage is gone): a note of it on disk would say that the emergency password was used.

import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

import '../app/globals.dart';
import '../core/backend.dart' show CoreEvent;

const _channel = MethodChannel('dialog/backups');

/// The core's event: backups the app must delete itself.
const backupPurgeEvent = 'local_backup_purge';

final _prefix = RegExp(r'^dialog-backup-[0-9a-f]{8}-$');

/// What a purge event asks for, or null when it is not one this app acts on: the address of
/// the folder and "dialog-backup-TAG-" (never anything but this app's backup files).
({String uri, String prefix})? backupPurgeRequest(CoreEvent e) {
  if (e.name != backupPurgeEvent) return null;
  final uri = e.json['platform_folder'];
  final prefix = e.json['prefix'];
  if (uri is! String || uri.isEmpty || prefix is! String || !_prefix.hasMatch(prefix)) return null;
  return (uri: uri, prefix: prefix);
}

StreamSubscription<CoreEvent>? _sub;

/// Android: deletes the backups in the picked folder when the core says so.
void startBackupPurger() {
  if (!Platform.isAndroid) return;
  unawaited(_sub?.cancel());
  _sub = backend.events.listen((e) {
    final r = backupPurgeRequest(e);
    if (r != null) unawaited(purgeBackupFolder(r.uri, r.prefix));
  });
}

/// Deletes every backup of one account in the Android folder. A copy that was being written
/// there at that moment is finished first (the same worker does both, one after the other)
/// and then deleted with the rest. Returns false when something could not be deleted.
Future<bool> purgeBackupFolder(String uri, String prefix, {MethodChannel channel = _channel}) async {
  try {
    final left = await channel.invokeMethod<int>('deleteAll', {'uri': uri, 'prefix': prefix});
    return (left ?? 0) == 0;
  } catch (e) {
    debugPrint('backup purge failed: $e');
    return false;
  }
}
