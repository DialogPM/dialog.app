// What a conference asks its people (port of app/src/features/calls/ConferenceConsent.tsx, state in
// state/group_calls.dart): whether they agree to be recorded, over the whole call screen, and the
// organiser, whether it stays out of captures as someone wishes.

import 'dart:async';

import 'package:flutter/material.dart';

import '../../l10n/i18n.dart';
import '../../state/group_calls.dart';
import '../../theme/app_theme.dart';

const _dark = Color(0xFF111418);

Widget _button(String label, VoidCallback onTap, {Key? key, bool primary = false}) => TextButton(
      key: key,
      onPressed: onTap,
      style: TextButton.styleFrom(
        backgroundColor: primary ? Colors.white : Colors.white.withValues(alpha: 0.14),
        minimumSize: const Size(0, 38),
        padding: const EdgeInsets.symmetric(horizontal: 16),
      ),
      child: Text(label, style: ts(14, weight: 650, color: primary ? _dark : Colors.white)),
    );

/// Agree or leave; without an answer the core leaves after a while.
class RecordingConsent extends StatelessWidget {
  const RecordingConsent({super.key, required this.call});
  final GroupCallUi call;

  @override
  Widget build(BuildContext context) {
    if (call.consentTo.isEmpty) return const SizedBox.shrink();
    return ColoredBox(
      key: const ValueKey('recording-consent'),
      color: Colors.black.withValues(alpha: 0.6),
      // Nothing under it is pressed meanwhile.
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: () {},
        child: SafeArea(
          child: Center(
            child: Container(
              margin: const EdgeInsets.all(20),
              constraints: const BoxConstraints(maxWidth: 420),
              padding: const EdgeInsets.all(20),
              decoration: BoxDecoration(color: const Color(0xFF141820), borderRadius: BorderRadius.circular(18)),
              child: Column(mainAxisSize: MainAxisSize.min, children: [
                Text(context.t('recording.wants', args: {'name': call.consentTo.join(', ')}), textAlign: TextAlign.center, style: ts(16, weight: 600, color: Colors.white)),
                const SizedBox(height: 18),
                Wrap(alignment: WrapAlignment.center, spacing: 10, runSpacing: 10, children: [
                  _button(context.t('groupCall.leave'), () => unawaited(leaveGroupCall())),
                  _button(context.t('recording.agree'), agreeToRecording, primary: true),
                ]),
              ]),
            ),
          ),
        ),
      ),
    );
  }
}

/// One request at a time, in the order the core gives them.
class CaptureRequest extends StatelessWidget {
  const CaptureRequest({super.key, required this.call});
  final GroupCallUi call;

  @override
  Widget build(BuildContext context) {
    if (call.captureRequests.isEmpty) return const SizedBox.shrink();
    final (account, name) = call.captureRequests.first;
    return Container(
      key: const ValueKey('capture-request'),
      margin: const EdgeInsets.fromLTRB(12, 8, 12, 0),
      padding: const EdgeInsets.fromLTRB(12, 8, 8, 8),
      decoration: BoxDecoration(color: const Color(0xE0141820), borderRadius: BorderRadius.circular(14)),
      child: Row(children: [
        Expanded(child: Text(context.t('call.noCapture.wants', args: {'name': name}), style: ts(14, weight: 600, color: Colors.white))),
        const SizedBox(width: 6),
        _button(context.t('call.decline'), () => answerCaptureRequest(account, false)),
        const SizedBox(width: 6),
        _button(context.t('call.noCapture.allow'), () => answerCaptureRequest(account, true), primary: true),
      ]),
    );
  }
}
