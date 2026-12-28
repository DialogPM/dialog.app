// Settings → Chats → Backups: encrypted backups of the account to a folder, on request or on a
// schedule, and restoring one (also offered right after signing in). The core does the work
// (crates/chat-core/src/engine/backup.rs); services/backup_folder.dart knows where the files go.

import 'dart:async';
import 'dart:io';

import 'package:flutter/material.dart';

import '../../app/globals.dart';
import '../../core/backend.dart';
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../services/backup_folder.dart';
import '../../services/files.dart';
import '../../state/actions.dart';
import '../../theme/app_theme.dart';
import '../../util/format.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/toast.dart';
import '../../widgets/ui.dart';

const _keepChoices = [1, 2, 3, 5];
const _schedules = ['off', 'daily', 'weekly'];

/// A backup error in the user's words (codes from engine/backup.rs).
String backupErrorText(Object e) {
  final code = e is CoreError ? e.message : (e is String ? e : '');
  return switch (code) {
    'backup_wrong_account' => tr('backups.errWrongAccount'),
    'backup_corrupt' || 'backup_version' => tr('backups.errCorrupt'),
    'not_a_backup' => tr('backups.errNotBackup'),
    'backup_folder_invalid' || 'backup_no_folder' => tr('backups.errFolder'),
    'backup_temporary_mode' => tr('backups.temporary'),
    _ => e is String ? e : errorText(e),
  };
}

void _showError(Object e) => showToast(backupErrorText(e), error: true);

/// Picks a backup file, says when it was made, and restores it once the user agrees, showing
/// the progress. Returns whether something was restored.
Future<bool> restoreFromBackupFile(BuildContext context) async {
  final files = await pickFiles(kind: 'backup');
  if (files.isEmpty || !context.mounted) return false;
  final path = files.first.path;
  try {
    final int createdAt;
    try {
      createdAt = await backend.localBackupInspect(path);
    } catch (e) {
      _showError(e);
      return false;
    }
    if (!context.mounted) return false;
    final ok = await showConfirm(
      context,
      title: context.t('backups.restore'),
      body: context.t('backups.restoreConfirm', args: {'date': formatDateTime(createdAt, context.lang)}),
      confirmLabel: context.t('backups.restore'),
      danger: false,
    );
    if (!ok || !context.mounted) return false;
    final done = await showAppDialog<bool>(context, title: context.t('backups.restore'), builder: (ctx) => PopScope(canPop: false, child: _RestoreProgress(path: path)));
    return done == true;
  } finally {
    discardPicked(files);
  }
}

class _RestoreProgress extends StatefulWidget {
  const _RestoreProgress({required this.path});
  final String path;

  @override
  State<_RestoreProgress> createState() => _RestoreProgressState();
}

class _RestoreProgressState extends State<_RestoreProgress> {
  double _p = 0;
  StreamSubscription<double>? _sub;

  @override
  void initState() {
    super.initState();
    _sub = backend.onLocalBackupProgress.listen((p) => mounted ? setState(() => _p = p) : null);
    unawaited(_run());
  }

  Future<void> _run() async {
    try {
      final (messages, media) = await backend.localBackupRestore(widget.path);
      notifyOk(tr('backups.restored', args: {'messages': messages, 'media': media}));
      if (mounted) Navigator.of(context).pop(true);
    } catch (e) {
      _showError(e);
      if (mounted) Navigator.of(context).pop(false);
    }
  }

  @override
  void dispose() {
    unawaited(_sub?.cancel());
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => Column(crossAxisAlignment: CrossAxisAlignment.stretch, mainAxisSize: MainAxisSize.min, children: [
        Text(context.t('backups.restoring', args: {'percent': (_p * 100).round()}), style: ts(14, color: context.tk.muted)),
        const SizedBox(height: 12),
        LinearProgressIndicator(value: _p),
      ]);
}

/// Asked once right after signing in on this phone: restore a backup before the app opens.
Future<void> offerRestoreAfterLogin(BuildContext context) async {
  final want = await showConfirm(
    context,
    title: context.t('backups.restoreOffer'),
    body: context.t('backups.restoreHint'),
    confirmLabel: context.t('backups.restore'),
    danger: false,
  );
  if (want && context.mounted) await restoreFromBackupFile(context);
}

class BackupsCard extends StatefulWidget {
  const BackupsCard({super.key});

  @override
  State<BackupsCard> createState() => _BackupsCardState();
}

class _BackupsCardState extends State<BackupsCard> {
  LocalBackupSettings? _s;
  bool _running = false;
  double? _progress;
  final _subs = <StreamSubscription<dynamic>>[];

  @override
  void initState() {
    super.initState();
    unawaited(backend.localBackupSettings().then((s) => mounted ? setState(() => _s = s) : null, onError: (_) {}));
    _subs.add(backend.onLocalBackupSettings.listen((s) => mounted ? setState(() => _s = s) : null));
    _subs.add(backend.onLocalBackupProgress.listen((p) => mounted && _running ? setState(() => _progress = p) : null));
  }

  @override
  void dispose() {
    for (final s in _subs) {
      unawaited(s.cancel());
    }
    super.dispose();
  }

  Future<void> _update({String? folder, String? schedule, int? keep, bool? includeMedia, bool? purge, String? platformFolder}) async {
    try {
      final s = await backend.localBackupSetSettings(
          folder: folder, schedule: schedule, keep: keep, includeMedia: includeMedia, purgeOnEmergency: purge, platformFolder: platformFolder);
      if (mounted) setState(() => _s = s);
    } catch (e) {
      _showError(e);
    }
  }

  /// iOS: the app's Backups folder in Files. Android: a folder picked through the system.
  Future<void> _chooseFolder() async {
    final core = await coreBackupFolder();
    if (Platform.isAndroid) {
      final picked = await pickAndroidBackupFolder();
      if (picked == null) return;
      final old = _s?.platformFolder;
      if (old != null && old != picked.uri) unawaited(forgetAndroidBackupFolder(old));
      await _update(folder: core, platformFolder: picked.uri);
    } else {
      await _update(folder: core);
    }
  }

  Future<void> _runNow() async {
    setState(() {
      _running = true;
      _progress = null;
    });
    try {
      final r = await backend.localBackupRun();
      // Android: copied into the picked folder by services/backup_folder.dart. Not there, not
      // saved: the copy in the app's own storage is not one the user can keep.
      if (await copyBackupOut(r)) {
        notifyOk(tr('backups.done', args: {'messages': r.messages, 'media': r.media}));
      } else {
        showToast(tr('backups.failed', args: {'error': tr('backups.errFolder')}), error: true);
      }
    } catch (e) {
      _showError(e);
    } finally {
      if (mounted) setState(() => _running = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final s = _s;
    if (s == null || !backupsSupported) return const SizedBox.shrink();
    final t = context.tk;
    final hint = ts(12.5, color: t.muted, height: 1.5);
    final chosen = s.folder != null && (!Platform.isAndroid || s.platformFolder != null);
    Widget label(String text) => Padding(padding: const EdgeInsets.fromLTRB(4, 16, 4, 8), child: Text(text, style: ts(13, weight: 600, color: t.muted)));
    Widget choices<T>(List<T> values, T current, String Function(T) name, void Function(T) pick, {bool enabled = true}) => Wrap(spacing: 8, runSpacing: 8, children: [
          for (final v in values)
            ChoiceChip(label: Text(name(v)), selected: v == current, onSelected: enabled ? (_) => pick(v) : null),
        ]);
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      label(context.t('backups.title')),
      ListCard(children: [
        Padding(
          padding: const EdgeInsets.all(16),
          child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            Text(context.t('backups.hint'), style: ts(13.5, color: t.muted, height: 1.5)),
            const SizedBox(height: 12),
            if (Platform.isIOS && chosen) Text(context.t('backups.iosFolder'), style: hint),
            if (Platform.isAndroid && chosen) Text(Uri.decodeComponent(s.platformFolder!.split('/').last), style: ts(13.5, color: t.ink)),
            if (!chosen) Text(context.t('backups.noFolder'), style: hint),
            const SizedBox(height: 8),
            Btn(label: context.t('backups.chooseFolder'), icon: 'file', kind: BtnKind.secondary, height: 44, onPressed: _running ? null : _chooseFolder),
            const SizedBox(height: 8),
            Btn(label: context.t('backups.now'), icon: 'download', height: 44, busy: _running, onPressed: chosen && !_running ? _runNow : null),
            if (_running && _progress != null) ...[
              const SizedBox(height: 10),
              Text(context.t('backups.running', args: {'percent': (_progress! * 100).round()}), style: hint),
              const SizedBox(height: 6),
              LinearProgressIndicator(value: _progress),
            ],
            const SizedBox(height: 10),
            Text(
              s.lastBackupAt != null
                  ? context.t('backups.last', args: {'date': formatDateTime(s.lastBackupAt!, context.lang), 'size': formatBytes(s.lastSize ?? 0, context.lang)})
                  : context.t('backups.never'),
              style: hint,
            ),
            if (s.lastError != null) Text(context.t('backups.failed', args: {'error': backupErrorText(s.lastError!)}), style: ts(12.5, color: t.danger)),
            // Android: made, but not copied into the picked folder (also a scheduled one).
            ValueListenableBuilder<bool>(
              valueListenable: backupCopyFailed,
              builder: (context, failed, _) => failed && s.lastError == null
                  ? Text(context.t('backups.failed', args: {'error': context.t('backups.errFolder')}), style: ts(12.5, color: t.danger))
                  : const SizedBox.shrink(),
            ),
          ]),
        ),
      ]),
      label(context.t('backups.auto')),
      choices<String>(_schedules, s.schedule, (v) => context.t('backups.auto_$v'), (v) => unawaited(_update(schedule: v)), enabled: chosen),
      label(context.t('backups.keep')),
      choices<int>(_keepChoices, s.keep, (v) => '$v', (v) => unawaited(_update(keep: v))),
      const SizedBox(height: 12),
      ListCard(children: [
        ToggleRow(label: context.t('backups.media'), sub: context.t('backups.mediaHint'), on: s.includeMedia, onToggle: () => _update(includeMedia: !s.includeMedia)),
        ToggleRow(label: context.t('backups.purge'), sub: context.t('backups.purgeHint'), on: s.purgeOnEmergency, onToggle: () => _update(purge: !s.purgeOnEmergency)),
      ]),
      const SizedBox(height: 12),
      ListCard(children: [
        Padding(
          padding: const EdgeInsets.all(16),
          child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            Text(context.t('backups.restoreHint'), style: hint),
            const SizedBox(height: 10),
            Btn(label: context.t('backups.restore'), icon: 'download', kind: BtnKind.secondary, height: 44, onPressed: _running ? null : () => restoreFromBackupFile(context)),
          ]),
        ),
      ]),
    ]);
  }
}
