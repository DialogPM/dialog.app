// "No captures" under the call's status: the button that asks for it, and once someone in the call
// asked, one quiet line that stays until the call ends (state/call_privacy.dart). No button while
// the server's operator has these calls turned off.

import 'package:flutter/material.dart';

import '../../l10n/i18n.dart';
import '../../state/call_privacy.dart';
import '../../state/call_settings.dart';
import '../../state/calls.dart';
import '../../state/group_calls.dart' show GroupCallUi, protectGroupCall;
import '../../theme/app_theme.dart';
import '../../widgets/app_icon.dart';

class CapturePrivacyLine extends StatelessWidget {
  const CapturePrivacyLine({super.key, required this.call, this.meCan});
  final CallState call;
  /// This phone can block captures (null: as [captureBlockable] says).
  final bool? meCan;

  @override
  Widget build(BuildContext context) {
    final line = privacyLine(call.privacy, meCan: meCan ?? captureBlockable());
    if (line == PrivacyLine.off && call.phase == CallPhase.incoming) return const SizedBox.shrink();
    return _PrivacyPill(
      text: switch (line) {
        PrivacyLine.blocked => context.t('call.noCapture.blocked'),
        PrivacyLine.peerCannot => context.t('call.noCapture.peerCannot', args: {'name': call.peerName}),
        _ => context.t('call.noCapture.button'),
      },
      onAsk: line == PrivacyLine.off ? protectCall : null,
    );
  }
}

/// The same line of a group call: who cannot, by name or how many, only for those who asked.
class GroupCapturePrivacyLine extends StatelessWidget {
  const GroupCapturePrivacyLine({super.key, required this.call, this.meCan});
  final GroupCallUi call;
  final bool? meCan;

  @override
  Widget build(BuildContext context) {
    final line = groupPrivacyLine(call.privacy, meCan: meCan ?? captureBlockable());
    final cannot = call.privacy.cannot;
    return _PrivacyPill(
      text: switch (line) {
        PrivacyLine.blocked => context.t('call.noCapture.blocked'),
        PrivacyLine.peerCannot when cannot.length == 1 =>
          context.t('call.noCapture.peerCannot', args: {'name': cannot.first.isEmpty ? context.t('common.someone') : cannot.first}),
        PrivacyLine.asking => context.t('call.noCapture.asked'),
        PrivacyLine.peerCannot => context.t('call.noCapture.devicesCannot', args: {'n': cannot.length}),
        _ => context.t('call.noCapture.button'),
      },
      onAsk: line == PrivacyLine.off ? protectGroupCall : null,
    );
  }
}

class _PrivacyPill extends StatelessWidget {
  const _PrivacyPill({required this.text, this.onAsk});
  final String text;
  /// Nobody asked yet: a button.
  final VoidCallback? onAsk;

  static const _fg = Color(0xFFF3F7F5);

  @override
  Widget build(BuildContext context) {
    final off = onAsk != null;
    final color = _fg.withValues(alpha: off ? 0.75 : 0.9);
    final pill = Container(
      padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 5),
      decoration: BoxDecoration(
        color: off ? null : Colors.white.withValues(alpha: 0.12),
        border: Border.all(color: off ? _fg.withValues(alpha: 0.25) : Colors.transparent),
        borderRadius: BorderRadius.circular(999),
      ),
      child: Row(mainAxisSize: MainAxisSize.min, children: [
        AppIcon('shield', size: 14, color: color),
        const SizedBox(width: 6),
        Flexible(child: Text(text, textAlign: TextAlign.center, style: ts(12.5, color: color))),
      ]),
    );
    if (!off) return Padding(padding: const EdgeInsets.only(top: 10), child: pill);
    return ValueListenableBuilder(
      valueListenable: callSettings,
      builder: (_, s, button) => s.rules.noCapture ? button! : const SizedBox.shrink(),
      child: Semantics(
        button: true,
        child: GestureDetector(
          key: const ValueKey('call-no-capture'),
          behavior: HitTestBehavior.opaque,
          onTap: onAsk,
          // Room for a finger around the small pill.
          child: Padding(padding: const EdgeInsets.fromLTRB(12, 10, 12, 8), child: pill),
        ),
      ),
    );
  }
}
