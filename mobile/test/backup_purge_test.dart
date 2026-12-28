// The emergency password deletes the backups in the folder the user picked on Android
// (services/backup_purge.dart): what the core's event asks for, and the call made for it.

import 'package:chatapp/core/backend.dart';
import 'package:chatapp/services/backup_purge.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  test('a purge event names the folder and the start of the file names', () {
    final e = CoreEvent.tryParse('{"event":"local_backup_purge","payload":{"platform_folder":"content://tree/1","prefix":"dialog-backup-0a1b2c3d-"}}')!;
    final r = backupPurgeRequest(e)!;
    expect((r.uri, r.prefix), ('content://tree/1', 'dialog-backup-0a1b2c3d-'));
  });

  test('anything else is not acted on', () {
    CoreEvent ev(String name, Map<String, Object?> payload) => CoreEvent(name, payload);
    expect(backupPurgeRequest(ev('local_backup_done', {'platform_folder': 'content://tree/1', 'prefix': 'dialog-backup-0a1b2c3d-'})), isNull);
    expect(backupPurgeRequest(ev(backupPurgeEvent, {'prefix': 'dialog-backup-0a1b2c3d-'})), isNull);
    expect(backupPurgeRequest(ev(backupPurgeEvent, {'platform_folder': '', 'prefix': 'dialog-backup-0a1b2c3d-'})), isNull);
    // Never a prefix that could match other files.
    for (final prefix in ['', 'dialog-backup-', 'dialog-backup-0a1b2c3-', 'dialog-backup-0A1B2C3D-', 'other-0a1b2c3d-', 'dialog-backup-0a1b2c3d-x']) {
      expect(backupPurgeRequest(ev(backupPurgeEvent, {'platform_folder': 'content://tree/1', 'prefix': prefix})), isNull, reason: prefix);
    }
  });

  test('the folder is asked to delete every backup of the account', () async {
    const channel = MethodChannel('dialog/backups-test');
    final calls = <MethodCall>[];
    var left = 0;
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger.setMockMethodCallHandler(channel, (call) async {
      calls.add(call);
      if (left < 0) throw PlatformException(code: 'io');
      return left;
    });
    expect(await purgeBackupFolder('content://tree/1', 'dialog-backup-0a1b2c3d-', channel: channel), isTrue);
    expect(calls.single.method, 'deleteAll');
    expect(calls.single.arguments, {'uri': 'content://tree/1', 'prefix': 'dialog-backup-0a1b2c3d-'});
    // Something could not be deleted, or the folder cannot be reached: said, not thrown.
    left = 2;
    expect(await purgeBackupFolder('content://tree/1', 'dialog-backup-0a1b2c3d-', channel: channel), isFalse);
    left = -1;
    expect(await purgeBackupFolder('content://tree/1', 'dialog-backup-0a1b2c3d-', channel: channel), isFalse);
  });
}
