// A poll inside a message: the question, its options with their votes, and buttons to vote.
// The core: crates/chat-core/src/engine/polls.rs. Each person has one current vote (changed or
// withdrawn while the poll is open), only the author closes it, and votes are seen by
// everyone in the chat (there are no anonymous polls).

import 'dart:async';
import 'package:flutter/material.dart';
import '../../app/globals.dart';
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../state/actions.dart';
import '../../theme/app_theme.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/ui.dart';

/// One line for the chat list and notifications: "Poll: Where do we eat?".
String pollPreview(String? question) {
  final q = (question ?? '').replaceAll(RegExp(r'\s+'), ' ').trim();
  return q.isEmpty ? tr('poll.label') : tr('poll.preview', args: {'question': q});
}

/// Share of the voters who chose each option, in whole percent (0 when nobody voted).
List<int> pollPercents(Poll p) => [for (final o in p.options) p.voters > 0 ? (o.votes * 100 / p.voters).round() : 0];

/// The next choice after a tap: one option at a time, or a set for a multiple-choice poll.
List<String> toggleChoice(List<String> current, String id, {required bool multi, required List<String> order}) {
  if (!multi) return current.length == 1 && current.first == id ? <String>[] : [id];
  final next = current.contains(id) ? current.where((x) => x != id).toList() : [...current, id];
  next.sort((a, b) => order.indexOf(a).compareTo(order.indexOf(b)));
  return next;
}

class PollCard extends StatefulWidget {
  const PollCard({super.key, required this.message, required this.fg, required this.meta, this.enabled = true, this.canVote = true});
  final Message message;

  /// Text colors of the bubble the card sits in.
  final Color fg, meta;

  /// False while selecting messages.
  final bool enabled;

  /// False where we cannot write (left the group, or only admins write there).
  final bool canVote;

  @override
  State<PollCard> createState() => _PollCardState();
}

class _PollCardState extends State<PollCard> {
  /// A multiple-choice vote being put together (sent with the Vote button).
  List<String>? _draft;
  bool _busy = false;

  Poll get _p => widget.message.poll!;

  Future<void> _vote(List<String> options) async {
    if (_busy) return;
    setState(() => _busy = true);
    try {
      store.upsertMessage(await backend.pollVote(widget.message.id, options));
    } catch (e) {
      notifyError(e);
    }
    if (mounted) {
      setState(() {
        _busy = false;
        _draft = null;
      });
    }
  }

  Future<void> _close() async {
    final ok = await showConfirm(context, title: tr('poll.close'), body: tr('poll.closeConfirm'), confirmLabel: tr('poll.close'), danger: false);
    if (!ok) return;
    final m = await attempt(() => backend.pollClose(widget.message.id));
    if (m != null) store.upsertMessage(m);
  }

  void _showVoters(PollOption o) {
    if (o.voters.isEmpty) return;
    unawaited(showAppDialog<void>(context, title: o.label, builder: (ctx) {
      final t = ctx.tk;
      return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        for (final v in o.voters)
          Padding(
            padding: const EdgeInsets.symmetric(vertical: 6),
            child: Text(v.name == 'You' ? tr('common.you') : v.name, style: ts(14.5, color: t.ink)),
          ),
      ]);
    }));
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final p = _p;
    final m = widget.message;
    final open = !p.closed && widget.canVote && widget.enabled && !m.deleted;
    final chosen = _draft ?? p.myChoice;
    final percents = pollPercents(p);
    final order = [for (final o in p.options) o.id];
    final draftChanged = _draft != null && _draft!.join(',') != p.myChoice.join(',');
    final accent = m.outgoing ? widget.fg : t.accent;
    final status = p.closed ? tr('poll.closed') : tr(p.multi ? 'poll.multiHint' : 'poll.singleHint');

    Widget option(int i) {
      final o = p.options[i];
      final on = chosen.contains(o.id);
      return Padding(
        padding: const EdgeInsets.only(bottom: 8),
        child: Tap(
          key: ValueKey('poll-option-${o.id}'),
          onTap: open && !_busy
              ? () {
                  final next = toggleChoice(_draft ?? p.myChoice, o.id, multi: p.multi, order: order);
                  if (p.multi) {
                    setState(() => _draft = next);
                  } else {
                    unawaited(_vote(next));
                  }
                }
              : null,
          onLongPress: o.votes > 0 ? () => _showVoters(o) : null,
          radius: BorderRadius.circular(8),
          padding: const EdgeInsets.symmetric(vertical: 4, horizontal: 2),
          child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            Row(children: [
              Container(
                width: 19,
                height: 19,
                decoration: BoxDecoration(
                  color: on ? accent : Colors.transparent,
                  border: Border.all(color: on ? accent : widget.meta, width: 1.5),
                  borderRadius: BorderRadius.circular(p.multi ? 5 : 10),
                ),
                child: on ? Center(child: AppIcon('check', size: 12, color: m.outgoing ? t.accent : t.onAccent)) : null,
              ),
              const SizedBox(width: 10),
              Expanded(child: Text(o.label, style: ts(14.5, color: widget.fg))),
              const SizedBox(width: 8),
              Text('${o.votes}', style: ts(12.5, color: widget.meta)),
            ]),
            const SizedBox(height: 5),
            Padding(
              padding: const EdgeInsets.only(left: 29),
              child: ClipRRect(
                borderRadius: BorderRadius.circular(999),
                child: LinearProgressIndicator(
                  value: percents[i] / 100,
                  minHeight: 6,
                  backgroundColor: widget.meta.withValues(alpha: .2),
                  valueColor: AlwaysStoppedAnimation(accent),
                ),
              ),
            ),
          ]),
        ),
      );
    }

    Widget link(String key, String label, VoidCallback? onTap) => Tap(
          key: ValueKey(key),
          onTap: onTap,
          radius: BorderRadius.circular(6),
          padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 4),
          child: Text(label, style: ts(13, weight: 650, color: m.outgoing ? widget.fg : t.accentText)),
        );

    return Padding(
      padding: const EdgeInsets.fromLTRB(2, 2, 2, 4),
      child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, mainAxisSize: MainAxisSize.min, children: [
        Row(children: [
          AppIcon('chat', size: 14, color: m.outgoing ? widget.meta : t.accentText),
          const SizedBox(width: 6),
          Text(tr('poll.label').toUpperCase(), style: ts(11, weight: 750, color: m.outgoing ? widget.meta : t.accentText, letterSpacing: .6)),
          const Spacer(),
          Container(
            key: const ValueKey('poll-status'),
            padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 2),
            decoration: BoxDecoration(color: p.closed ? t.sunk : t.accentSoft, borderRadius: BorderRadius.circular(999)),
            child: Text(status, style: ts(11, weight: 650, color: p.closed ? t.muted : t.accentText)),
          ),
        ]),
        const SizedBox(height: 8),
        Text(p.question, style: ts(15.5, weight: 600, color: widget.fg, height: 1.38)),
        const SizedBox(height: 10),
        for (var i = 0; i < p.options.length; i++) option(i),
        Wrap(crossAxisAlignment: WrapCrossAlignment.center, spacing: 10, children: [
          Text(tr('poll.voted', args: {'count': '${p.voters}'}), style: ts(12.5, color: widget.meta)),
          if (open && p.multi && draftChanged) link('poll-send', tr('poll.vote'), _busy ? null : () => unawaited(_vote(_draft ?? const []))),
          if (open && !draftChanged && p.myChoice.isNotEmpty) link('poll-withdraw', tr('poll.withdraw'), _busy ? null : () => unawaited(_vote(const []))),
          if (!p.closed && p.mine && widget.enabled) link('poll-close', tr('poll.close'), () => unawaited(_close())),
        ]),
      ]),
    );
  }
}
