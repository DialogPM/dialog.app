// Under the conversation list: the direct file transfers running on this device, so that one is
// not forgotten once its conversation is left. A row opens the conversation at the transfer.
// The desktop draws the same (app/src/features/transfers/TransferBar.tsx).

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../app/nav.dart';
import '../../l10n/i18n.dart';
import '../../state/store.dart';
import '../../state/transfer_protocol.dart';
import '../../state/transfers.dart';
import '../../theme/app_theme.dart';
import '../../util/format.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/ui.dart';

class TransferBar extends StatelessWidget {
  const TransferBar({super.key});

  @override
  Widget build(BuildContext context) => ValueListenableBuilder<Map<String, TransferView>>(
        valueListenable: transferRuns,
        builder: (context, runs, _) {
          if (runs.isEmpty) return const SizedBox.shrink();
          final t = context.tk;
          return Container(
            decoration: BoxDecoration(border: Border(top: BorderSide(color: t.line))),
            padding: const EdgeInsets.fromLTRB(10, 8, 10, 8),
            constraints: const BoxConstraints(maxHeight: 220),
            child: SingleChildScrollView(
              child: Column(mainAxisSize: MainAxisSize.min, children: [
                for (final (i, run) in runs.values.indexed) ...[
                  if (i > 0) const SizedBox(height: 6),
                  _TransferBarRow(run: run),
                ],
              ]),
            ),
          );
        },
      );
}

class _TransferBarRow extends ConsumerWidget {
  const _TransferBarRow({required this.run});
  final TransferView run;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final t = context.tk;
    final lang = context.lang;
    final title = ref.watch(storeProvider.select((s) => s.conversations[run.conversationId]?.title ?? ''));
    final moving = run.phase == 'transferring';
    final left = moving ? transferTimeLeft(run.total - run.done, run.rate) : '';
    final status = moving
        ? [
            '${formatBytes(run.done, lang)} / ${formatBytes(run.total, lang)}',
            if (run.rate > 0) '${formatBytes(run.rate.round(), lang)}/s',
            if (left.isNotEmpty) left,
          ].join(' · ')
        : context.t('transfer.${run.phase}');
    final label = title.isEmpty ? context.t('transfer.title') : title;
    return Semantics(
      button: true,
      label: '${context.t('transfer.title')}: $label',
      child: Material(
        color: t.sysBg,
        borderRadius: BorderRadius.circular(12),
        child: InkWell(
          borderRadius: BorderRadius.circular(12),
          onTap: () => openChat(run.conversationId, highlightId: 'sys-ft-${run.id}'),
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 11, vertical: 9),
            child: Row(children: [
              Container(
                width: 32,
                height: 32,
                decoration: BoxDecoration(color: t.accentSoft, shape: BoxShape.circle),
                // Sending: the arrow points up.
                child: Center(child: RotatedBox(quarterTurns: run.outgoing ? 2 : 0, child: AppIcon('download', size: 16, color: t.accentText))),
              ),
              const SizedBox(width: 11),
              Expanded(
                child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                  Text(label, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(13.5, weight: 650, color: t.ink)),
                  const SizedBox(height: 2),
                  Text(status, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(12, color: t.sysFg)),
                  const SizedBox(height: 5),
                  ClipRRect(
                    borderRadius: BorderRadius.circular(3),
                    child: LinearProgressIndicator(
                      value: run.total > 0 ? (run.done / run.total).clamp(0, 1).toDouble() : 0,
                      minHeight: 4,
                      backgroundColor: t.sunk,
                      valueColor: AlwaysStoppedAnimation(t.accent),
                    ),
                  ),
                ]),
              ),
            ]),
          ),
        ),
      ),
    );
  }
}
