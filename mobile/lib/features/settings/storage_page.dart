// "Storage" (Settings > Chats): how much room this account takes on this phone, by kind and by
// chat, and freeing it (crates/chat-core/src/engine/storage.rs). The messages always stay. What
// is cleared can be downloaded again, while the server has it; a file it no longer has is kept,
// unless the user asks for it in a second step that says it is gone for good.

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../app/globals.dart';
import '../../core/backend.dart';
import '../../l10n/i18n.dart';
import '../../state/actions.dart';
import '../../state/store.dart';
import '../../theme/app_theme.dart';
import '../../util/format.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/toast.dart';
import '../../widgets/ui.dart';
import '../chats/contact_picker.dart' show PickRow;

/// The label and the colour of each kind, in the core's order.
const _kinds = <String, (String, Color)>{
  'photos': ('mediaSettings.photos', Color(0xFF3B82F6)),
  'videos': ('mediaSettings.videos', Color(0xFF8B5CF6)),
  'voice': ('mediaSettings.voice', Color(0xFF14B8A6)),
  'files': ('mediaSettings.files', Color(0xFFF59E0B)),
  'recordings': ('mobile.storage.recordings', Color(0xFFEC4899)),
  'other': ('mobile.storage.other', Color(0xFF94A3B8)),
  'database': ('mobile.storage.database', Color(0xFF64748B)),
};

const _older = [('mobile.storage.week', 7), ('mobile.storage.month', 30), ('mobile.storage.months3', 90), ('mobile.storage.months6', 180)];

enum _Choice { clear, permanent }

class StoragePage extends ConsumerStatefulWidget {
  const StoragePage({super.key});

  @override
  ConsumerState<StoragePage> createState() => _StoragePageState();
}

class _StoragePageState extends ConsumerState<StoragePage> {
  StorageUsage? _usage;
  bool _busy = false;

  @override
  void initState() {
    super.initState();
    unawaited(_load());
  }

  Future<void> _load() async {
    final u = await attempt(backend.storageUsage);
    if (mounted) setState(() => _usage = u ?? _usage ?? const StorageUsage());
  }

  /// Clears what matches, after a confirmation with the amount.
  Future<void> _clear(String title, {List<String>? chats, List<String>? kinds, int? before}) async {
    if (_busy) return;
    setState(() => _busy = true);
    try {
      final would = await attempt(() => backend.storageClear(conversationIds: chats, categories: kinds, before: before, dryRun: true));
      if (would == null || !mounted) return;
      if (would.freed == 0 && would.keptPermanent == 0) {
        showToast(tr('mobile.storage.nothing'));
        return;
      }
      final choice = await _confirm(title, would);
      if (choice == null || !mounted) return;
      if (choice == _Choice.permanent) {
        final sure = await showConfirm(
          context,
          title: '${context.t('mobile.storage.permanent', args: {'size': _size(would.keptPermanent)})}?',
          body: context.t('mobile.storage.permanentBody'),
          confirmLabel: context.t('message.delete'),
        );
        if (!sure) return;
      }
      final done = await attempt(() => backend.storageClear(conversationIds: chats, categories: kinds, before: before, includePermanent: choice == _Choice.permanent));
      if (done != null) notifyOk(tr('mobile.storage.freed', args: {'size': _size(done.freed)}));
      await _load();
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<_Choice?> _confirm(String title, StorageCleared would) {
    final (freed, kept) = (would.freed, would.keptPermanent);
    return showAppDialog<_Choice>(
      context,
      title: freed > 0 ? context.t('mobile.storage.confirm', args: {'size': _size(freed)}) : title,
      builder: (ctx) {
        final t = ctx.tk;
        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          if (freed > 0) ...[
            Text(title, style: ts(14, weight: 600, color: t.ink)),
            const SizedBox(height: 6),
            Text(ctx.t('mobile.storage.confirmBody'), style: ts(14, color: t.muted, height: 1.45)),
          ],
          if (kept > 0) ...[
            if (freed > 0) const SizedBox(height: 12),
            Text(ctx.t('mobile.storage.kept', args: {'size': _size(kept)}), style: ts(14, color: t.muted, height: 1.45)),
            const SizedBox(height: 4),
            Align(
              alignment: AlignmentDirectional.centerStart,
              child: LinkBtn(
                key: const ValueKey('storage-permanent'),
                label: ctx.t('mobile.storage.permanent', args: {'size': _size(kept)}),
                color: t.danger,
                onPressed: () => Navigator.of(ctx).pop(_Choice.permanent),
              ),
            ),
          ],
          const SizedBox(height: 18),
          DialogActions(children: [
            Btn(label: ctx.t('common.cancel'), kind: BtnKind.secondary, height: 42, expand: false, onPressed: () => Navigator.of(ctx).pop()),
            if (freed > 0)
              Btn(
                key: const ValueKey('storage-clear'),
                label: ctx.t('common.clear'),
                kind: BtnKind.danger,
                height: 42,
                expand: false,
                onPressed: () => Navigator.of(ctx).pop(_Choice.clear),
              ),
          ]),
        ]);
      },
    );
  }

  Future<void> _clearOlder() async {
    (String, int)? chosen;
    await showActionSheet(context, title: context.t('mobile.storage.older'), actions: [
      for (final o in _older) SheetAction(label: context.t(o.$1), icon: 'clock', onTap: () => chosen = o),
    ]);
    final o = chosen;
    if (o == null || !mounted) return;
    await _clear(context.t(o.$1), before: DateTime.now().subtract(Duration(days: o.$2)).millisecondsSinceEpoch);
  }

  String _size(int bytes) => formatBytes(bytes, currentLanguage);

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final u = _usage;
    final convs = ref.watch(storeProvider.select((s) => s.conversations));
    Widget label(String text) => Padding(
          padding: const EdgeInsets.fromLTRB(4, 20, 4, 8),
          child: Text(text, style: ts(13, weight: 600, color: t.muted)),
        );
    return PaneScaffold(
      header: PaneHeader(title: context.t('mobile.storage.title')),
      body: u == null
          ? const Spinner()
          : ListView(padding: const EdgeInsets.fromLTRB(18, 20, 18, 28), children: [
              Text(_size(u.total), style: ts(28, weight: 700, color: t.ink)),
              const SizedBox(height: 12),
              _Bar(usage: u),
              const SizedBox(height: 16),
              ListCard(children: [for (final c in u.categories) _kindRow(context, c)]),
              const SizedBox(height: 16),
              ListCard(children: [
                ListRow(
                  key: const ValueKey('storage-cache'),
                  icon: 'eraser',
                  title: context.t('mobile.storage.clearCache'),
                  sub: _size(u.clearable),
                  onTap: _busy ? null : () => _clear(context.t('mobile.storage.clearCache')),
                ),
                ListRow(icon: 'clock', title: context.t('mobile.storage.older'), onTap: _busy ? null : _clearOlder),
              ]),
              if (u.conversations.isNotEmpty) label(context.t('mobile.storage.chats')),
              if (u.conversations.isNotEmpty)
                ListCard(children: [
                  for (final c in u.conversations)
                    PickRow(
                      key: ValueKey('storage-chat-${c.conversationId}'),
                      leading: Avatar(
                        name: convs[c.conversationId]?.title ?? '—',
                        path: convs[c.conversationId]?.avatarPath,
                        seed: c.conversationId,
                        size: 40,
                        group: convs[c.conversationId]?.isGroup ?? false,
                      ),
                      title: convs[c.conversationId]?.title ?? '—',
                      sub: [
                        for (final k in c.categories)
                          if (_kinds[k.category] case final kind?) '${context.t(kind.$1)} ${_size(k.size)}',
                      ].join(' · '),
                      trailing: Text(_size(c.size), style: ts(14, weight: 600, color: t.muted)),
                      onTap: _busy ? null : () => _clear(convs[c.conversationId]?.title ?? '—', chats: [c.conversationId]),
                    ),
                ]),
            ]),
    );
  }

  /// A kind with its colour and size; tapping one that can be cleared asks to clear it.
  Widget _kindRow(BuildContext context, StorageCategory c) {
    final t = context.tk;
    final (key, color) = _kinds[c.category] ?? _kinds['other']!;
    final can = c.clearable + c.permanent > 0;
    return ListRow(
      key: ValueKey('storage-kind-${c.category}'),
      iconWidget: Container(width: 12, height: 12, decoration: BoxDecoration(color: color, shape: BoxShape.circle)),
      title: context.t(key),
      trailing: Text(_size(c.size), style: ts(14, color: t.muted)),
      chevron: can,
      onTap: can && !_busy ? () => _clear(context.t(key), kinds: [c.category]) : null,
    );
  }
}

/// The kinds side by side, each as wide as its part of the total (the rows below say the same).
class _Bar extends StatelessWidget {
  const _Bar({required this.usage});
  final StorageUsage usage;

  @override
  Widget build(BuildContext context) => ExcludeSemantics(
        child: ClipRRect(
          borderRadius: BorderRadius.circular(6),
          child: Container(
            height: 12,
            color: context.tk.sunk,
            child: Row(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
              for (final c in usage.categories)
                // In thousandths; at least a sliver for what is there.
                if (c.size > 0 && usage.total > 0)
                  Expanded(
                    flex: (c.size * 1000 ~/ usage.total).clamp(4, 1000),
                    child: ColoredBox(color: (_kinds[c.category] ?? _kinds['other']!).$2),
                  ),
            ]),
          ),
        ),
      );
}
