// Virtual assistant, display only (docs: ChatApp Asistent AI.dc.html, "Ce vede clientul"). The
// assistant runs on the desktop where it was configured; the phone shows its labelled replies,
// its introduction, the "I want to talk to a person" chip when someone else's assistant answers
// us, and the state pill in the chat list. Nothing here configures or runs it.

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../state/actions.dart';
import '../../state/store.dart';
import '../../theme/app_theme.dart';
import '../../util/format.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/ui.dart';

/// "✦ Virtual assistant" above the first bubble of a run of assistant replies.
class AssistantLabel extends StatelessWidget {
  const AssistantLabel({super.key});

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return Padding(
      key: const ValueKey('assistant-label'),
      padding: const EdgeInsets.fromLTRB(4, 0, 4, 3),
      child: Row(mainAxisSize: MainAxisSize.min, children: [
        AppIcon('spark', size: 12, color: t.aiInk),
        const SizedBox(width: 4),
        Text(context.t('mobile.assistant.label'), style: ts(11, weight: 700, color: t.aiInk)),
      ]),
    );
  }
}

/// Centered note of the assistant (its introduction, the owner-side events): no bubble.
class AssistantNote extends StatelessWidget {
  const AssistantNote({super.key, required this.text, required this.bg, required this.fg, this.icon});
  final String text;
  final Color bg;
  final Color fg;
  final String? icon;

  @override
  Widget build(BuildContext context) {
    final label = Text(text, textAlign: TextAlign.center, style: ts(12, color: fg, height: 1.4));
    return Padding(
      padding: const EdgeInsets.only(top: 6, bottom: 10),
      child: Center(
        child: Container(
          constraints: const BoxConstraints(maxWidth: 300),
          padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
          decoration: BoxDecoration(color: bg, borderRadius: BorderRadius.circular(12)),
          child: icon == null
              ? label
              : Row(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.start, children: [
                  Padding(padding: const EdgeInsets.only(top: 1.5), child: AppIcon(icon!, size: 13, color: fg)),
                  const SizedBox(width: 6),
                  Flexible(child: label),
                ]),
        ),
      ),
    );
  }
}

/// The assistant's introduction ("notice"), shown in place of its body: incoming in the system
/// colors, built from the sender's name in our language; outgoing (our own assistant) a short line.
class AssistantNoticeNote extends ConsumerWidget {
  const AssistantNoticeNote({super.key, required this.m});
  final Message m;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final t = context.tk;
    if (m.outgoing) return AssistantNote(text: context.t('mobile.assistant.noticeOwn'), bg: t.aiSoft, fg: t.aiInk);
    final title = ref.watch(storeProvider.select((s) => s.conversations[m.conversationId]?.title));
    final name = m.senderName.isNotEmpty ? m.senderName : (title ?? '');
    return AssistantNote(text: context.t('mobile.assistant.noticePeer', args: {'name': isolate(name)}), bg: t.sysBg, fg: t.sysFg);
  }
}

/// The owner-side events of our assistant (local to the desktop that runs it; shown if they
/// ever reach this device), or null for any other event.
Widget? assistantEventNote(BuildContext context, SystemEvent s) {
  final t = context.tk;
  String tr(String key, [Map<String, Object?>? args]) => context.t('mobile.assistant.$key', args: args);
  switch (s.type) {
    case 'assistant_started':
      final text = switch (s.value) { 'off_hours' => tr('startedOffHours'), 'late' => tr('startedLate'), _ => tr('started') };
      return AssistantNote(icon: 'spark', text: text, bg: t.aiSoft, fg: t.aiInk);
    case 'assistant_escalated':
      final reason = s.value?.trim() ?? '';
      return AssistantNote(
        icon: 'hand',
        text: reason.isEmpty ? tr('escalatedNoReason') : tr('escalated', {'reason': reason}),
        bg: t.warnSoft,
        fg: t.warnInk,
      );
    case 'assistant_taken_over':
      return AssistantNote(icon: 'user', text: tr('takenOver'), bg: t.sunk, fg: t.ink);
    case 'assistant_handed_back':
      return AssistantNote(icon: 'spark', text: tr('handedBack'), bg: t.aiSoft, fg: t.aiInk);
  }
  return null;
}

/// Chat list: our assistant's state in a conversation ("ai" | "escalated" | "human").
class AssistantModePill extends StatelessWidget {
  const AssistantModePill({super.key, required this.mode});
  final String mode;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final (label, icon, bg, fg) = switch (mode) {
      'escalated' => ('pillEscalated', 'hand', t.warnSoft, t.warnInk),
      'human' => ('pillHuman', 'user', t.accentSoft, t.accentText),
      _ => ('pillAi', 'spark', t.aiSoft, t.aiInk),
    };
    return Container(
      key: ValueKey('assistant-pill-$mode'),
      padding: const EdgeInsets.symmetric(horizontal: 7, vertical: 3),
      decoration: BoxDecoration(color: bg, borderRadius: BorderRadius.circular(6)),
      child: Row(mainAxisSize: MainAxisSize.min, children: [
        AppIcon(icon, size: 12, color: fg),
        const SizedBox(width: 4),
        Text(context.t('mobile.assistant.$label'), style: ts(11, weight: 700, color: fg)),
      ]),
    );
  }
}

/// Whether we already asked for a person and no person has written since: from the newest
/// loaded message back, our "wants human" message comes before any incoming human message
/// (the assistant's own replies in between do not count).
bool askedForHuman(List<String> ids, Map<String, Message> messages) {
  for (final id in ids.reversed) {
    final m = messages[id];
    if (m == null || m.kind == 'system' || m.deleted) continue;
    if (m.outgoing && m.wantsHuman) return true;
    if (!m.outgoing && m.assistant == null) return false;
  }
  return false;
}

/// "I want to talk to a person", above the composer while the peer's assistant answers us: sends
/// that text as an ordinary message marked `wants_human`.
class AssistantHumanChip extends ConsumerStatefulWidget {
  const AssistantHumanChip({super.key, required this.conv});
  final Conversation conv;

  @override
  ConsumerState<AssistantHumanChip> createState() => _AssistantHumanChipState();
}

class _AssistantHumanChipState extends ConsumerState<AssistantHumanChip> {
  bool _busy = false;

  Future<void> _ask() async {
    setState(() => _busy = true);
    await sendMessage(conversationId: widget.conv.id, text: context.t('mobile.assistant.askHuman'), wantsHuman: true);
    if (mounted) setState(() => _busy = false);
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final cm = ref.watch(storeProvider.select((s) => s.convMessages[widget.conv.id]));
    final messages = ref.watch(storeProvider.select((s) => s.messages));
    if (cm != null && askedForHuman(cm.ids, messages)) return const SizedBox.shrink();
    return Padding(
      padding: const EdgeInsets.fromLTRB(12, 8, 12, 0),
      child: Align(
        alignment: AlignmentDirectional.centerStart,
        child: Material(
          color: t.sunk,
          borderRadius: BorderRadius.circular(999),
          child: InkWell(
            key: const ValueKey('assistant-human-chip'),
            borderRadius: BorderRadius.circular(999),
            onTap: _busy ? null : () => unawaited(_ask()),
            child: Container(
              height: 32,
              padding: const EdgeInsets.symmetric(horizontal: 12),
              child: Row(mainAxisSize: MainAxisSize.min, children: [
                AppIcon('user', size: 14, color: t.ink),
                const SizedBox(width: 6),
                Text(context.t('mobile.assistant.askHuman'), style: ts(13, weight: 600, color: t.ink)),
              ]),
            ),
          ),
        ),
      ),
    );
  }
}
