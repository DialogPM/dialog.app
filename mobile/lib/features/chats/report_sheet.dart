// "Report and block" bottom sheet: why, a comment and, only when ticked, the last messages of the
// conversation (the core reads and sends them; the operator can then read them). Port of
// app/src/features/chats/ReportDialog.tsx.

import 'package:flutter/material.dart';

import '../../l10n/i18n.dart';
import '../../theme/app_theme.dart';
import '../../widgets/ui.dart';

/// The reasons the server takes (server-rs/src/api/security.rs REPORT_REASONS).
const kReportReasons = ['spam', 'abuse', 'harassment', 'illegal', 'other'];

/// Longest comment the server takes, in Unicode characters.
const kReportCommentMax = 500;

typedef ReportChoice = ({String reason, String? comment, bool includeMessages});

/// Asks what to report; null when dismissed.
Future<ReportChoice?> showReportSheet(BuildContext context) => showModalBottomSheet<ReportChoice>(
      context: context,
      useSafeArea: true,
      isScrollControlled: true,
      builder: (_) => const ReportSheet(),
    );

class ReportSheet extends StatefulWidget {
  const ReportSheet({super.key});

  @override
  State<ReportSheet> createState() => _ReportSheetState();
}

class _ReportSheetState extends State<ReportSheet> {
  final _comment = TextEditingController();
  String _reason = kReportReasons.first;
  bool _withMessages = false;

  @override
  void dispose() {
    _comment.dispose();
    super.dispose();
  }

  void _send() {
    // The field counts what looks like one character (an emoji may be several for the server).
    final comment = String.fromCharCodes(_comment.text.trim().runes.take(kReportCommentMax));
    Navigator.of(context).pop((reason: _reason, comment: comment.isEmpty ? null : comment, includeMessages: _withMessages));
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final mq = MediaQuery.of(context);
    return Padding(
      // The comment field stays above the keyboard.
      padding: EdgeInsets.only(bottom: mq.viewInsets.bottom),
      child: SafeArea(
        top: false,
        child: ConstrainedBox(
          constraints: BoxConstraints(maxHeight: mq.size.height * .85),
          child: SingleChildScrollView(
            padding: const EdgeInsets.fromLTRB(20, 10, 20, 16),
            child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, mainAxisSize: MainAxisSize.min, children: [
              Center(
                child: Container(
                  width: 40,
                  height: 4,
                  margin: const EdgeInsets.only(bottom: 16),
                  decoration: BoxDecoration(color: t.line, borderRadius: BorderRadius.circular(2)),
                ),
              ),
              Semantics(header: true, child: Text(context.t('security.reportTitle'), style: ts(18, weight: 700, color: t.ink))),
              const SizedBox(height: 8),
              Text(context.t('security.reportBody'), style: ts(14, color: t.muted, height: 1.45)),
              const SizedBox(height: 16),
              FieldLabel(context.t('security.reportReason')),
              const SizedBox(height: 4),
              for (final r in kReportReasons)
                Semantics(
                  inMutuallyExclusiveGroup: true,
                  checked: _reason == r,
                  child: Tap(
                    key: ValueKey('report-reason-$r'),
                    onTap: () => setState(() => _reason = r),
                    radius: BorderRadius.circular(10),
                    padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 11),
                    child: Row(children: [
                      RadioDot(on: _reason == r),
                      const SizedBox(width: 12),
                      Expanded(child: Text(context.t('security.reportReasons.$r'), style: ts(14.5, weight: 550, color: t.ink))),
                    ]),
                  ),
                ),
              const SizedBox(height: 12),
              AppField(controller: _comment, label: context.t('security.reportComment'), maxLength: kReportCommentMax, maxLines: 4),
              const SizedBox(height: 14),
              Semantics(
                checked: _withMessages,
                child: GestureDetector(
                  key: const ValueKey('report-messages'),
                  behavior: HitTestBehavior.opaque,
                  onTap: () => setState(() => _withMessages = !_withMessages),
                  child: Padding(
                    padding: const EdgeInsets.symmetric(vertical: 4),
                    child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
                      CheckBox(on: _withMessages),
                      const SizedBox(width: 12),
                      Expanded(
                        child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                          Text(context.t('security.reportMessages'), style: ts(14, color: t.ink)),
                          const SizedBox(height: 2),
                          Text(context.t('security.reportMessagesHint'), style: ts(12, color: t.muted, height: 1.35)),
                        ]),
                      ),
                    ]),
                  ),
                ),
              ),
              const SizedBox(height: 18),
              Row(children: [
                Expanded(
                  child: Btn(label: context.t('common.cancel'), kind: BtnKind.secondary, height: 48, onPressed: () => Navigator.of(context).pop()),
                ),
                const SizedBox(width: 10),
                Expanded(
                  child: Btn(
                    key: const ValueKey('report-send'),
                    label: context.t('security.reportConfirm'),
                    kind: BtnKind.danger,
                    height: 48,
                    onPressed: _send,
                  ),
                ),
              ]),
            ]),
          ),
        ),
      ),
    );
  }
}
