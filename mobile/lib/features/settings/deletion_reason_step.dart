// First step of deleting the account: why. The server keeps the answer without the account. Port
// of app/src/features/settings/DeletionReasonStep.tsx.

import 'package:flutter/material.dart';

import '../../l10n/i18n.dart';
import '../../theme/app_theme.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/ui.dart';

/// The reasons the server takes (server-rs/src/api/deletion_reasons.rs REASONS), as shown.
const kDeletionReasons = [
  'not_using',
  'contacts_not_here',
  'missing_feature',
  'problems',
  'too_complicated',
  'privacy',
  'second_account',
  'notifications',
  'other',
];

/// Longest comment the server keeps, in Unicode characters.
const kDeletionCommentMax = 500;

typedef DeletionAnswer = ({String reason, String? comment});

class DeletionReasonStep extends StatefulWidget {
  const DeletionReasonStep({super.key, required this.onContinue});

  final ValueChanged<DeletionAnswer> onContinue;

  @override
  State<DeletionReasonStep> createState() => _DeletionReasonStepState();
}

class _DeletionReasonStepState extends State<DeletionReasonStep> {
  final _comment = TextEditingController();
  String? _reason;

  @override
  void dispose() {
    _comment.dispose();
    super.dispose();
  }

  /// Null until a reason is picked, with a few words when it is none of those listed.
  DeletionAnswer? get _answer {
    final reason = _reason;
    // The field counts what looks like one character (an emoji may be several for the server).
    final comment = String.fromCharCodes(_comment.text.trim().runes.take(kDeletionCommentMax));
    if (reason == null || (reason == 'other' && comment.isEmpty)) return null;
    return (reason: reason, comment: comment.isEmpty ? null : comment);
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final answer = _answer;
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      FieldLabel(context.t('settings.account.deleteWhy')),
      const SizedBox(height: 4),
      for (final r in kDeletionReasons)
        Semantics(
          inMutuallyExclusiveGroup: true,
          checked: _reason == r,
          child: Tap(
            key: ValueKey('deletion-reason-$r'),
            onTap: () => setState(() => _reason = r),
            radius: BorderRadius.circular(10),
            padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 11),
            child: Row(children: [
              RadioDot(on: _reason == r),
              const SizedBox(width: 12),
              Expanded(child: Text(context.t('settings.account.deleteReasons.$r'), style: ts(14.5, weight: 550, color: t.ink))),
            ]),
          ),
        ),
      const SizedBox(height: 12),
      AppField(
        controller: _comment,
        label: context.t('settings.account.deleteWhyMore'),
        hint: _reason == 'other' ? null : context.t('common.optional'),
        description: context.t('settings.account.deleteWhyNote'),
        maxLength: kDeletionCommentMax,
        maxLines: 4,
        onChanged: (_) => setState(() {}),
      ),
      const SizedBox(height: 18),
      DialogActions(children: [
        Btn(label: context.t('common.cancel'), kind: BtnKind.secondary, height: 42, expand: false, onPressed: () => Navigator.of(context).pop()),
        Btn(
          key: const ValueKey('deletion-continue'),
          label: context.t('common.continue'),
          height: 42,
          expand: false,
          onPressed: answer == null ? null : () => widget.onContinue(answer),
        ),
      ]),
    ]);
  }
}
