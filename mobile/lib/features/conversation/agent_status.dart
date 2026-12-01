// An AI agent at work in a direct conversation: while its typing indication carries a status
// ("Bash: npm test"), the last row of the message list (where its next message will come, and
// where people's "typing…" bubble shows) is a small spinner with the status in small muted type
// and a quiet Stop at the end. Discreet on purpose, like a terminal agent's status line: no
// bubble, no background, nothing over the composer. Stop sends `agent_stop` through the core;
// the agent gets a stop event through the SDK. Typing without a status (people) is unchanged.

import 'dart:async';

import 'package:flutter/material.dart';

import '../../app/globals.dart';
import '../../l10n/i18n.dart';
import '../../state/actions.dart';
import '../../state/store.dart';
import '../../theme/app_theme.dart';
import '../../widgets/ui.dart';

/// How long Stop stays busy when the agent keeps sending its status.
const _stopWait = Duration(seconds: 5);

/// Fixed height of the row, so a changing status never makes the list jump.
const double kAgentStatusHeight = 40;

/// The latest working status among [typing] entries, null when nobody reports one.
String? agentStatusOf(Map<String, TypingEntry>? typing) {
  TypingEntry? best;
  for (final e in (typing ?? const <String, TypingEntry>{}).values) {
    if (e.status != null && (best == null || e.at > best.at)) best = e;
  }
  return best?.status;
}

class AgentStatusRow extends StatefulWidget {
  const AgentStatusRow({super.key, required this.conversationId, required this.status});
  final String conversationId;

  /// "" = working without details.
  final String status;

  @override
  State<AgentStatusRow> createState() => _AgentStatusRowState();
}

class _AgentStatusRowState extends State<AgentStatusRow> {
  // The row goes away when the agent stops working; a later one starts with Stop ready.
  bool _stopping = false;
  Timer? _stopTimer;

  @override
  void dispose() {
    _stopTimer?.cancel();
    super.dispose();
  }

  Future<void> _stop() async {
    if (_stopping) return;
    setState(() => _stopping = true);
    _stopTimer?.cancel();
    _stopTimer = Timer(_stopWait, () {
      if (mounted) setState(() => _stopping = false);
    });
    try {
      await backend.agentStop(widget.conversationId);
    } catch (e) {
      notifyError(e);
      _stopTimer?.cancel();
      if (mounted) setState(() => _stopping = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final text = widget.status.isEmpty ? context.t('agent.working') : widget.status;
    return SizedBox(
      key: const ValueKey('agent-status'),
      height: kAgentStatusHeight,
      child: Row(children: [
        Padding(
          padding: const EdgeInsets.only(left: 4),
          child: SizedBox.square(dimension: 13, child: CircularProgressIndicator(strokeWidth: 1.8, color: t.accent)),
        ),
        const SizedBox(width: 9),
        Expanded(
          child: Semantics(
            liveRegion: true,
            child: Text(text, key: const ValueKey('agent-status-text'), maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(12.5, color: t.muted)),
          ),
        ),
        const SizedBox(width: 4),
        Tap(
          key: const ValueKey('agent-stop'),
          semanticLabel: context.t('agent.stop'),
          onTap: _stopping ? null : () => unawaited(_stop()),
          radius: BorderRadius.circular(8),
          child: SizedBox(
            height: kAgentStatusHeight,
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 10),
              child: Center(
                child: Text(
                  context.t('agent.stop'),
                  style: ts(12.5, weight: 600, color: _stopping ? t.faint : t.muted),
                ),
              ),
            ),
          ),
        ),
      ]),
    );
  }
}
