// Local backups (features/settings/backups_card.dart, services/backup_folder.dart) and
// attachments asked of our other devices: what the app reads from the core.

import 'package:flutter_test/flutter_test.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/l10n/strings.g.dart';
import 'package:chatapp/services/backup_folder.dart';

void main() {
  test('backup settings are read with the core defaults', () {
    final s = LocalBackupSettings.fromJson({});
    expect((s.folder, s.schedule, s.keep, s.includeMedia, s.purgeOnEmergency), (null, 'off', 2, true, false));
    final full = LocalBackupSettings.fromJson({
      'folder': '/x',
      'schedule': 'weekly',
      'keep': 3,
      'include_media': false,
      'purge_on_emergency': true,
      'platform_folder': 'content://tree/1',
      'last_backup_at': 5,
      'last_size': 9,
      'last_error': 'backup_folder_invalid',
    });
    expect((full.schedule, full.keep, full.includeMedia, full.purgeOnEmergency, full.platformFolder), ('weekly', 3, false, true, 'content://tree/1'));
    expect((full.lastBackupAt, full.lastSize, full.lastError), (5, 9, 'backup_folder_invalid'));
  });

  test('the backups of one account share the start of their names', () {
    expect(backupPrefix('dialog-backup-0a1b2c3d-20261217-101500.dlgbackup'), 'dialog-backup-0a1b2c3d-');
    expect(backupPrefix('other.dlgbackup'), '');
  });

  test('an attachment says when it was asked of our other devices', () {
    final a = Attachment.fromJson({'id': 'm-0', 'download_state': 'pending', 'backfill': 'requested'});
    expect(a.backfill, 'requested');
    expect(Attachment.fromJson({'id': 'm-0'}).backfill, isNull);
  });

  test('every language has the backup and backfill strings', () {
    for (final lang in kStrings.keys) {
      for (final key in ['backups.title', 'backups.restore', 'backups.errCorrupt', 'message.backfillAsk', 'message.backfillUnavailable']) {
        expect(kStrings[lang]![key], isNotNull, reason: '$lang $key');
      }
    }
  });
}
