// The entry of a direct file transfer in a conversation: what is offered, the answer buttons,
// the progress while it runs on this device, and how it ended. The desktop draws the same
// (app/src/features/transfers/TransferCard.tsx).

import 'dart:async';

import 'package:flutter/material.dart';

import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../services/transfer_files.dart';
import '../../state/transfer_protocol.dart';
import '../../state/transfers.dart';
import '../../theme/app_theme.dart';
import '../../util/format.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/ui.dart';

/// The one line under the file names.
String transferStatusText(TransferEntry entry, TransferView? run, String Function(String key) t, {required bool supported}) {
  switch (entry.status) {
    case 'done':
      return t(entry.fromMe ? 'transfer.sent' : 'transfer.received');
    case 'declined':
      return t('transfer.declined');
    case 'cancelled':
      return t('transfer.cancelled');
    case 'failed':
      return t('transfer.failed');
  }
  if (run == null) {
    if (entry.status == 'active') return t('transfer.interrupted');
    if (entry.fromMe) return t('transfer.waiting');
    return t(supported ? 'transfer.incoming' : 'transfer.unsupported');
  }
  return switch (run.phase) {
    'connecting' => t('transfer.connecting'),
    'reconnecting' => t('transfer.reconnecting'),
    'transferring' => t('transfer.keepOpen'),
    _ => t('transfer.waiting'),
  };
}

String _rateLabel(BuildContext context, int rate) => rate == 0 ? context.t('transfer.speedNone') : '${formatBytes(rate, context.lang)}/s';

class TransferCard extends StatelessWidget {
  const TransferCard({super.key, required this.message});
  final Message message;

  @override
  Widget build(BuildContext context) {
    final entry = parseTransferEntry(message.system?.value);
    if (entry == null) return const SizedBox.shrink();
    return ValueListenableBuilder<Map<String, TransferView>>(
      valueListenable: transferRuns,
      builder: (context, runs, _) => _card(context, entry, runs[entry.id]),
    );
  }

  Widget _card(BuildContext context, TransferEntry entry, TransferView? run) {
    final t = context.tk;
    final lang = context.lang;
    final supported = TransferFiles.supported;
    final total = entry.total;
    final moving = run != null && (run.phase == 'transferring' || run.phase == 'reconnecting');
    final left = moving ? transferTimeLeft(total - run.done, run.rate) : '';
    final conv = message.conversationId;
    final small = ts(12, color: t.sysFg);
    Widget file(String name, int size) => Row(children: [
          Expanded(child: Text(name, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(13.5, weight: 600, color: t.ink))),
          const SizedBox(width: 12),
          Text(formatBytes(size, lang), style: small),
        ]);
    Widget button(String label, BtnKind kind, Future<void> Function() onTap) =>
        Expanded(child: Btn(label: label, kind: kind, height: 40, fontSize: 14, onPressed: () => unawaited(onTap())));
    final buttons = <Widget>[
      // Accept an offer, or pick an interrupted transfer up again (from what is already on disk).
      if (supported && entry.open && !entry.fromMe && run == null)
        button(context.t(entry.status == 'active' ? 'transfer.resume' : 'transfer.accept'), BtnKind.primary, () => acceptTransfer(conv, entry)),
      if (entry.status == 'offered' && !entry.fromMe && run == null)
        button(context.t('transfer.decline'), BtnKind.soft, () => declineTransfer(conv, entry)),
      if (entry.open && (run != null || entry.fromMe || entry.status == 'active'))
        button(context.t('transfer.cancel'), BtnKind.soft, () => cancelTransfer(conv, entry)),
    ];
    return Padding(
      padding: const EdgeInsets.only(top: 10, bottom: 6),
      child: Center(
        child: Container(
          constraints: const BoxConstraints(maxWidth: 360),
          padding: const EdgeInsets.all(12),
          decoration: BoxDecoration(color: t.sysBg, borderRadius: BorderRadius.circular(14)),
          child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, mainAxisSize: MainAxisSize.min, children: [
            Row(children: [
              AppIcon('file', size: 14, color: t.sysFg),
              const SizedBox(width: 6),
              Flexible(child: Text(context.t('transfer.title').toUpperCase(), style: ts(11, weight: 750, color: t.sysFg))),
            ]),
            const SizedBox(height: 8),
            for (final f in entry.files.take(3)) file(f.name, f.size),
            if (entry.files.length > 3) file(context.t('transfer.more', args: {'count': entry.files.length - 3}), total),
            if (moving) ...[
              const SizedBox(height: 8),
              ClipRRect(
                borderRadius: BorderRadius.circular(3),
                child: LinearProgressIndicator(value: total > 0 ? (run.done / total).clamp(0.0, 1.0) : 0, minHeight: 6, backgroundColor: t.sunk, color: t.accent),
              ),
              const SizedBox(height: 6),
              Row(mainAxisAlignment: MainAxisAlignment.spaceBetween, children: [
                Text('${formatBytes(run.done, lang)} / ${formatBytes(total, lang)}', style: small),
                if (run.phase == 'transferring' && run.rate > 0)
                  Text('${formatBytes(run.rate.round(), lang)}/s${left.isEmpty ? '' : ' · $left'}', style: small),
              ]),
            ],
            const SizedBox(height: 8),
            Text(
              transferStatusText(entry, run, (k) => context.t(k), supported: supported),
              style: ts(12.5, weight: entry.status == 'done' ? 650 : 400, color: entry.status == 'done' ? t.accentText : entry.status == 'failed' ? t.danger : t.sysFg),
            ),
            if (run != null && entry.open) ...[
              const SizedBox(height: 4),
              // For every transfer of this device, in both directions; the other side has its own.
              InkWell(
                borderRadius: BorderRadius.circular(8),
                onTap: () => showActionSheet(context, title: context.t('transfer.speedLimit'), actions: [
                  for (final r in kTransferRateChoices)
                    SheetAction(label: _rateLabel(context, r), icon: r == transferLimit ? 'check' : null, onTap: () => setTransferLimit(r)),
                ]),
                child: Padding(
                  padding: const EdgeInsets.symmetric(vertical: 6),
                  child: Row(children: [
                    Expanded(child: Text(context.t('transfer.speedLimit'), style: small)),
                    Text(_rateLabel(context, transferLimit), style: ts(12.5, weight: 600, color: t.ink)),
                    const SizedBox(width: 4),
                    AppIcon('chevron', size: 14, color: t.sysFg),
                  ]),
                ),
              ),
            ],
            if (buttons.isNotEmpty) ...[
              const SizedBox(height: 10),
              Row(children: [
                for (final (i, b) in buttons.indexed) ...[if (i > 0) const SizedBox(width: 8), b],
              ]),
            ],
          ]),
        ),
      ),
    );
  }
}
