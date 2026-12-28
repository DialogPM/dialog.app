// Where local backups (crates/chat-core/src/engine/backup.rs) go on phones.
//
// iOS: the core writes them straight into the app's Documents/Backups folder, which the Files
// app shows (UIFileSharingEnabled): the user copies or moves them from there.
// Android: the core writes each backup into a staging folder of the app; it is then copied,
// already encrypted, into the folder the user picked through the system (BackupFolder.kt), the
// older ones of the account are deleted there, and the staging copy goes.

import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:path_provider/path_provider.dart';

import '../app/globals.dart';
import '../core/models.dart';

const _channel = MethodChannel('dialog/backups');

/// Whether this platform can write backups to a folder (the browser and desktop builds of the
/// Flutter app have their own paths: the desktop app is the Tauri one).
bool get backupsSupported => Platform.isAndroid || Platform.isIOS;

/// The folder the core writes to on this phone.
Future<String> coreBackupFolder() async {
  final Directory dir;
  if (Platform.isIOS) {
    dir = Directory('${(await getApplicationDocumentsDirectory()).path}/Backups');
  } else {
    dir = Directory('${(await getTemporaryDirectory()).path}/backup-staging');
  }
  await dir.create(recursive: true);
  return dir.path;
}

/// Android: the system folder picker; the address of the folder and its name, or null.
Future<({String uri, String name})?> pickAndroidBackupFolder() async {
  final r = await _channel.invokeMethod<Map<Object?, Object?>>('pickFolder');
  final uri = r?['uri'] as String?;
  if (uri == null) return null;
  return (uri: uri, name: (r?['name'] as String?) ?? '');
}

Future<void> forgetAndroidBackupFolder(String uri) async {
  try {
    await _channel.invokeMethod<void>('forgetFolder', {'uri': uri});
  } catch (_) {}
}

/// "dialog-backup-TAG-" (TAG: the account's tag): what all backups of the account start with.
String backupPrefix(String fileName) {
  final parts = fileName.split('-');
  return parts.length >= 4 ? '${parts.take(3).join('-')}-' : '';
}

StreamSubscription<LocalBackupResult>? _sub;

/// Android: copies every new backup into the picked folder (manual or scheduled ones).
void startBackupCopier() {
  if (!Platform.isAndroid) return;
  unawaited(_sub?.cancel());
  _sub = backend.onLocalBackupDone.listen((r) => unawaited(copyBackupOut(r)));
}

/// Android: the last backup made did not reach the picked folder (it is still in the app's
/// staging folder, where the user cannot see it). Shown by the backups card until a backup
/// gets there.
final backupCopyFailed = ValueNotifier<bool>(false);

/// The copies started, by file name: a backup is copied once, whoever asks (the copier above,
/// and "Back up now", which waits for the outcome before it says "saved").
final _copies = <String, Future<bool>>{};

/// Copies one backup into the Android folder; returns false when it could not be copied.
Future<bool> copyBackupOut(LocalBackupResult r) {
  if (!Platform.isAndroid) return Future.value(true);
  if (_copies.length > 8) _copies.remove(_copies.keys.first);
  return _copies.putIfAbsent(r.fileName, () async {
    final ok = await _copyOut(r);
    backupCopyFailed.value = !ok;
    return ok;
  });
}

Future<bool> _copyOut(LocalBackupResult r) async {
  try {
    final s = await backend.localBackupSettings();
    final uri = s.platformFolder;
    if (uri == null) return false;
    await _channel.invokeMethod<bool>('copyIn', {'uri': uri, 'path': r.path, 'name': r.fileName, 'prefix': backupPrefix(r.fileName), 'keep': s.keep});
    // Only once it is in the user's folder.
    await File(r.path).delete();
    return true;
  } catch (e) {
    debugPrint('backup copy failed: $e');
    return false;
  }
}
