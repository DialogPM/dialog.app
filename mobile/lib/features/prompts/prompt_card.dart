// A structured request inside a message: a question with options that the recipient answers
// with buttons (an AI agent asking for a permission or a choice). The core:
// crates/chat-core/src/engine/prompts.rs. Requests are sent by programs with the agent SDK;
// the app shows them and answers them. An answer is final.

import 'dart:async';
import 'package:flutter/material.dart';
import '../../app/globals.dart';
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../state/actions.dart';
import '../../theme/app_theme.dart';
import '../../util/format.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/ui.dart';

/// What a button says: the sender's label, or our words for an unlabeled approve / deny.
String promptOptionLabel(PromptOption o) {
  if (o.label.isNotEmpty) return o.label;
  if (o.id == 'approve') return tr('prompt.approve');
  if (o.id == 'deny') return tr('prompt.deny');
  if (o.id == 'always') return tr('prompt.always');
  return o.id;
}

/// One line for the chat list and notifications: "Request: Deploy to production?".
String promptPreview(String? question) {
  final q = (question ?? '').replaceAll(RegExp(r'\s+'), ' ').trim();
  return q.isEmpty ? tr('prompt.label') : '${tr('prompt.label')}: $q';
}

class PromptCard extends StatefulWidget {
  const PromptCard({super.key, required this.message, required this.fg, required this.meta, this.enabled = true});
  final Message message;

  /// Text colors of the bubble the card sits in.
  final Color fg, meta;
  final bool enabled;

  @override
  State<PromptCard> createState() => _PromptCardState();
}

class _PromptCardState extends State<PromptCard> {
  final _picked = <String>[];
  final _text = TextEditingController();
  bool _busy = false;
  Timer? _deadline;

  Prompt get _p => widget.message.prompt!;

  @override
  void initState() {
    super.initState();
    _text.addListener(() => setState(() {}));
    _armDeadline();
  }

  @override
  void didUpdateWidget(PromptCard old) {
    super.didUpdateWidget(old);
    _armDeadline();
  }

  /// Rebuilds when the deadline passes, so an open card closes by itself.
  void _armDeadline() {
    _deadline?.cancel();
    final at = _p.expiresAt;
    if (_p.state != 'open' || at == null) return;
    final left = at - DateTime.now().millisecondsSinceEpoch;
    if (left <= 0) return;
    _deadline = Timer(Duration(milliseconds: left + 50), () {
      if (mounted) setState(() {});
    });
  }

  @override
  void dispose() {
    _deadline?.cancel();
    _text.dispose();
    super.dispose();
  }

  Future<void> _send(List<String> options) async {
    if (_busy) return;
    final note = _p.allowText ? _text.text.trim() : '';
    if (options.isEmpty && note.isEmpty) return;
    setState(() => _busy = true);
    try {
      final m = await backend.promptAnswer(widget.message.id, options, note.isEmpty ? null : note);
      store.upsertMessage(m);
    } catch (e) {
      notifyError(e);
    }
    if (mounted) setState(() => _busy = false);
  }

  void _toggle(String id) {
    setState(() {
      if (_p.kind == 'multi') {
        _picked.contains(id) ? _picked.remove(id) : _picked.add(id);
      } else {
        final was = _picked.contains(id);
        _picked.clear();
        if (!was) _picked.add(id);
      }
    });
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final lang = context.lang;
    final p = _p;
    final m = widget.message;
    final now = DateTime.now().millisecondsSinceEpoch;
    final state = p.stateAt(now);
    final canAnswer = state == 'open' && !m.outgoing && widget.enabled;
    final chosen = state == 'answered' ? (p.answer?.options ?? const <String>[]) : _picked;
    final closed = state == 'expired' || state == 'cancelled';

    final at = p.expiresAt;
    final expiry = state == 'open' && at != null
        ? tr('prompt.expires', args: {
            'when': DateUtils.isSameDay(DateTime.fromMillisecondsSinceEpoch(at), DateTime.fromMillisecondsSinceEpoch(now)) ? formatTime(at, lang) : formatDateTime(at, lang),
          })
        : null;
    final status = switch (state) {
      'answered' => tr(m.outgoing ? 'prompt.state.answered' : 'prompt.state.youAnswered'),
      'cancelled' => tr('prompt.state.cancelled'),
      'expired' => tr('prompt.state.expired'),
      _ => m.outgoing ? tr('prompt.state.waiting') : null,
    };
    final sendable = _picked.isNotEmpty || (p.allowText && _text.text.trim().isNotEmpty);

    Widget note(String placeholder) => TextField(
          key: const ValueKey('prompt-text'),
          enableIMEPersonalizedLearning: imePersonalizedLearning,
          controller: _text,
          enabled: !_busy,
          minLines: 1,
          maxLines: 4,
          maxLength: 1000,
          style: ts(14.5, color: t.ink),
          decoration: InputDecoration(
            hintText: placeholder,
            counterText: '',
            isDense: true,
            filled: true,
            fillColor: t.pane,
            contentPadding: const EdgeInsets.symmetric(horizontal: 10, vertical: 9),
            border: OutlineInputBorder(borderRadius: BorderRadius.circular(10), borderSide: BorderSide(color: t.line)),
            enabledBorder: OutlineInputBorder(borderRadius: BorderRadius.circular(10), borderSide: BorderSide(color: t.line)),
          ),
        );

    Widget confirmButton(PromptOption o) {
      final approve = o.id == 'approve';
      // "Always approve": allow, and stop asking for this kind of action.
      final always = o.id == 'always';
      final on = chosen.contains(o.id);
      final live = canAnswer;
      final bg = live
          ? (approve ? t.accent : always ? t.accentSoft : t.sunk)
          : (on && (approve || always) ? t.accentSoft : t.sunk);
      final color = live
          ? (approve ? t.onAccent : always ? t.accentText : t.danger)
          : (on ? (approve || always ? t.accentText : t.danger) : t.ink);
      final icon = always ? 'checks' : (approve || !live ? 'check' : 'x');
      return Expanded(
        child: Opacity(
          opacity: !live && state != 'open' && !on ? .45 : (_busy ? .6 : 1),
          child: Tap(
            key: ValueKey('prompt-option-${o.id}'),
            onTap: live && !_busy ? () => unawaited(_send([o.id])) : null,
            color: bg,
            radius: BorderRadius.circular(10),
            child: SizedBox(
              height: 42,
              child: Row(mainAxisAlignment: MainAxisAlignment.center, children: [
                if (live || on) ...[AppIcon(icon, size: 15, color: color), const SizedBox(width: 6)],
                Flexible(child: Text(promptOptionLabel(o), maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(14.5, weight: 650, color: color))),
              ]),
            ),
          ),
        ),
      );
    }

    Widget option(PromptOption o) {
      final on = chosen.contains(o.id);
      return Padding(
        padding: const EdgeInsets.only(bottom: 6),
        child: Opacity(
          opacity: state != 'open' && !on ? .45 : 1,
          child: Tap(
            key: ValueKey('prompt-option-${o.id}'),
            onTap: canAnswer && !_busy ? () => _toggle(o.id) : null,
            color: on ? t.accentSoft : t.sunk,
            radius: BorderRadius.circular(10),
            child: Container(
              constraints: const BoxConstraints(minHeight: 42),
              padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
              decoration: BoxDecoration(borderRadius: BorderRadius.circular(10), border: Border.all(color: on ? t.accent : Colors.transparent, width: 1.5)),
              child: Row(children: [
                Container(
                  width: 19,
                  height: 19,
                  decoration: BoxDecoration(
                    color: on ? t.accent : Colors.transparent,
                    border: Border.all(color: on ? t.accent : t.faint, width: 1.5),
                    borderRadius: BorderRadius.circular(p.kind == 'multi' ? 5 : 10),
                  ),
                  child: on ? Center(child: AppIcon('check', size: 12, color: t.onAccent)) : null,
                ),
                const SizedBox(width: 10),
                Expanded(child: Text(promptOptionLabel(o), style: ts(14.5, color: t.ink))),
              ]),
            ),
          ),
        ),
      );
    }

    return Padding(
      padding: const EdgeInsets.fromLTRB(2, 2, 2, 4),
      child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, mainAxisSize: MainAxisSize.min, children: [
        Row(children: [
          AppIcon('info', size: 14, color: m.outgoing ? widget.meta : t.accentText),
          const SizedBox(width: 6),
          Text(tr('prompt.label').toUpperCase(), style: ts(11, weight: 750, color: m.outgoing ? widget.meta : t.accentText, letterSpacing: .6)),
          const Spacer(),
          if (status != null)
            Container(
              key: const ValueKey('prompt-status'),
              padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 2),
              decoration: BoxDecoration(color: closed ? t.sunk : t.accentSoft, borderRadius: BorderRadius.circular(999)),
              child: Text(status, style: ts(11, weight: 650, color: closed ? t.muted : t.accentText)),
            ),
        ]),
        const SizedBox(height: 8),
        Opacity(opacity: closed ? .7 : 1, child: Text(p.text, style: ts(15.5, weight: 600, color: widget.fg, height: 1.38))),
        const SizedBox(height: 10),
        if (p.kind == 'confirm') ...[
          if (canAnswer && p.allowText) ...[note(tr('prompt.notePlaceholder')), const SizedBox(height: 8)],
          _confirmRows(p.options, confirmButton),
        ] else ...[
          for (final o in p.options) option(o),
          if (canAnswer) ...[
            if (p.allowText) ...[note(tr(p.kind == 'text' ? 'prompt.textPlaceholder' : 'prompt.notePlaceholder')), const SizedBox(height: 8)],
            Opacity(
              opacity: sendable && !_busy ? 1 : .5,
              child: Tap(
                key: const ValueKey('prompt-send'),
                onTap: sendable && !_busy ? () => unawaited(_send(List.of(_picked))) : null,
                color: t.accent,
                radius: BorderRadius.circular(10),
                child: SizedBox(height: 42, child: Center(child: Text(tr('prompt.send'), style: ts(14.5, weight: 650, color: t.onAccent)))),
              ),
            ),
          ],
        ],
        if (state == 'answered' && (p.answer?.text?.isNotEmpty ?? false)) ...[
          const SizedBox(height: 6),
          Container(
            key: const ValueKey('prompt-answer-text'),
            padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
            decoration: BoxDecoration(color: t.sunk, borderRadius: BorderRadius.circular(10), border: Border(left: BorderSide(color: t.accent, width: 3))),
            child: Text(p.answer!.text!, style: ts(14.5, color: t.ink, height: 1.38)),
          ),
        ],
        if (canAnswer || expiry != null) ...[
          const SizedBox(height: 7),
          Text([if (canAnswer) tr('prompt.final'), ?expiry].join(' · '), style: ts(11.5, color: widget.meta)),
        ],
      ]),
    );
  }
}

/// The buttons of a confirm request. Two (approve, deny) share a row. With "Always approve"
/// they go in the order approve, always, deny: approve and always on one row and deny under
/// them, or all three stacked when the bubble is too narrow for two labels side by side.
Widget _confirmRows(List<PromptOption> options, Widget Function(PromptOption o) button) {
  Widget row(List<PromptOption> list) => Row(children: [
        for (var i = 0; i < list.length; i++) ...[if (i > 0) const SizedBox(width: 8), button(list[i])],
      ]);
  if (!options.any((o) => o.id == 'always')) return row(options);
  const order = ['approve', 'always', 'deny'];
  final sorted = [...options]..sort((a, b) => order.indexOf(a.id).compareTo(order.indexOf(b.id)));
  return LayoutBuilder(builder: (context, c) {
    final stacked = c.maxWidth < 250;
    final rows = stacked ? [for (final o in sorted) [o]] : [sorted.where((o) => o.id != 'deny').toList(), sorted.where((o) => o.id == 'deny').toList()];
    return Column(mainAxisSize: MainAxisSize.min, children: [
      for (var i = 0; i < rows.length; i++)
        if (rows[i].isNotEmpty) ...[if (i > 0) const SizedBox(height: 8), row(rows[i])],
    ]);
  });
}
