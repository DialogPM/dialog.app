// Composes a poll: a question, 2-12 options, one or several answers.

import 'package:flutter/material.dart';

import '../../app/globals.dart';
import '../../l10n/i18n.dart';
import '../../state/actions.dart';
import '../../theme/app_theme.dart';
import '../../widgets/ui.dart';

const kMinPollOptions = 2;
const kMaxPollOptions = 12;

/// The question and options a poll may be sent with (trimmed, empty options dropped); null
/// while it is not a poll yet.
({String question, List<String> options})? pollDraft(String question, List<String> options) {
  final q = question.trim();
  final opts = [for (final o in options) if (o.trim().isNotEmpty) o.trim()];
  if (q.isEmpty || opts.length < kMinPollOptions || opts.length > kMaxPollOptions) return null;
  return (question: q, options: opts);
}

class CreatePollPage extends StatefulWidget {
  const CreatePollPage({super.key, required this.conversationId});
  final String conversationId;

  @override
  State<CreatePollPage> createState() => _CreatePollPageState();
}

class _CreatePollPageState extends State<CreatePollPage> {
  final _question = TextEditingController();
  final _options = [TextEditingController(), TextEditingController()];
  bool _multi = false;
  bool _busy = false;
  bool _silent = false;

  @override
  void dispose() {
    _question.dispose();
    for (final c in _options) {
      c.dispose();
    }
    super.dispose();
  }

  void _changed(int i) {
    // A new empty field appears once the last one is filled, up to the limit.
    if (i == _options.length - 1 && _options[i].text.trim().isNotEmpty && _options.length < kMaxPollOptions) {
      _options.add(TextEditingController());
    }
    setState(() {});
  }

  Future<void> _send() async {
    final d = pollDraft(_question.text, [for (final c in _options) c.text]);
    if (d == null || _busy) return;
    setState(() => _busy = true);
    final replyTo = appData.composing[widget.conversationId]?.replyTo?.id;
    final m = await attempt(() => backend.pollSend(widget.conversationId, d.question, d.options, multi: _multi, replyTo: replyTo, silent: _silent));
    if (!mounted) return;
    setState(() => _busy = false);
    if (m != null) {
      store.setComposing(widget.conversationId, replyTo: null);
      store.upsertMessage(m);
      Navigator.of(context).pop();
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final ready = pollDraft(_question.text, [for (final c in _options) c.text]) != null;
    return PaneScaffold(
      header: PaneHeader(title: tr('poll.createTitle')),
      body: ListView(padding: const EdgeInsets.all(16), children: [
        AppField(
          key: const ValueKey('poll-question'),
          controller: _question,
          label: tr('poll.question'),
          hint: tr('poll.questionPlaceholder'),
          autofocus: true,
          maxLength: 300,
          onChanged: (_) => setState(() {}),
        ),
        const SizedBox(height: 16),
        Text(tr('poll.options'), style: ts(13.5, weight: 650, color: t.ink)),
        const SizedBox(height: 8),
        for (var i = 0; i < _options.length; i++)
          Padding(
            padding: const EdgeInsets.only(bottom: 8),
            child: Row(children: [
              Expanded(
                child: AppField(
                  key: ValueKey('poll-option-$i'),
                  controller: _options[i],
                  hint: tr('poll.option', args: {'n': '${i + 1}'}),
                  maxLength: 100,
                  onChanged: (_) => _changed(i),
                ),
              ),
              if (_options.length > kMinPollOptions)
                IconBtn('x', size: 40, iconSize: 18, color: t.muted, tooltip: tr('poll.removeOption'), onPressed: () => setState(() => _options.removeAt(i).dispose())),
            ]),
          ),
        ToggleRow(label: tr('poll.multi'), on: _multi, onToggle: () => setState(() => _multi = !_multi), padding: const EdgeInsets.symmetric(vertical: 12)),
        ToggleRow(label: tr('mobile.silent.send'), on: _silent, onToggle: () => setState(() => _silent = !_silent), padding: const EdgeInsets.symmetric(vertical: 12)),
        Text(tr('poll.visibleHint'), style: ts(12.5, color: t.muted, height: 1.4)),
      ]),
      bottom: Container(
        padding: EdgeInsets.fromLTRB(16, 12, 16, 12 + MediaQuery.of(context).padding.bottom),
        decoration: BoxDecoration(color: t.pane, border: Border(top: BorderSide(color: t.line))),
        child: Btn(key: const ValueKey('poll-send-new'), label: tr('poll.send'), icon: 'send', height: 48, busy: _busy, onPressed: ready ? () => _send() : null),
      ),
    );
  }
}
