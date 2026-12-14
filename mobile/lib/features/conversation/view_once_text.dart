// Composes a view-once text (core: engine/view_once.rs): text alone, opened once by the
// recipient, optionally visible for a few seconds only once opened.

import 'package:flutter/material.dart';

import '../../app/globals.dart';
import '../../l10n/i18n.dart';
import '../../state/actions.dart';
import '../../theme/app_theme.dart';
import '../../widgets/ui.dart';

/// Seconds a view-once message may stay visible once opened (the core's VISIBLE_FOR_CHOICES);
/// 0: until it is closed.
const kVisibleForChoices = [0, 5, 10, 30, 60, 300];

String visibleForLabel(int seconds) => seconds == 0
    ? tr('viewOnce.untilClosed')
    : seconds < 60
        ? tr('viewOnce.seconds', args: {'n': seconds})
        : tr('viewOnce.minutes', args: {'n': seconds ~/ 60});

class ViewOnceTextPage extends StatefulWidget {
  const ViewOnceTextPage({super.key, required this.conversationId});
  final String conversationId;

  @override
  State<ViewOnceTextPage> createState() => _ViewOnceTextPageState();
}

class _ViewOnceTextPageState extends State<ViewOnceTextPage> {
  final _text = TextEditingController();
  int _visibleFor = 0;
  bool _busy = false;

  @override
  void dispose() {
    _text.dispose();
    super.dispose();
  }

  Future<void> _send() async {
    final text = _text.text.trim();
    if (text.isEmpty || _busy) return;
    setState(() => _busy = true);
    // Never a reply: the composer's quote stays for the next message.
    final m = await attempt(() => backend.sendMessage(
          conversationId: widget.conversationId,
          text: text,
          viewOnce: true,
          visibleFor: _visibleFor == 0 ? null : _visibleFor,
        ));
    if (!mounted) return;
    setState(() => _busy = false);
    if (m != null) {
      store.upsertMessage(m);
      Navigator.of(context).pop();
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final ready = _text.text.trim().isNotEmpty;
    return PaneScaffold(
      header: PaneHeader(title: tr('viewOnce.composeTitle')),
      body: ListView(padding: const EdgeInsets.all(16), children: [
        AppField(
          key: const ValueKey('view-once-text'),
          controller: _text,
          hint: tr('viewOnce.composePlaceholder'),
          autofocus: true,
          maxLines: 8,
          onChanged: (_) => setState(() {}),
        ),
        const SizedBox(height: 16),
        Text(tr('viewOnce.visibleLabel'), style: ts(13.5, weight: 650, color: t.ink)),
        const SizedBox(height: 8),
        Wrap(spacing: 8, runSpacing: 8, children: [
          for (final s in kVisibleForChoices)
            ChipBtn(
              key: ValueKey('visible-for-$s'),
              label: visibleForLabel(s),
              icon: s == _visibleFor ? 'check' : null,
              tone: s == _visibleFor ? 'accent' : 'sunk',
              onPressed: () => setState(() => _visibleFor = s),
            ),
        ]),
        const SizedBox(height: 16),
        Text(tr('viewOnce.composeHint'), style: ts(12.5, color: t.muted, height: 1.4)),
      ]),
      bottom: Container(
        padding: EdgeInsets.fromLTRB(16, 12, 16, 12 + MediaQuery.of(context).padding.bottom),
        decoration: BoxDecoration(color: t.pane, border: Border(top: BorderSide(color: t.line))),
        child: Btn(key: const ValueKey('view-once-send'), label: tr('composer.send'), icon: 'send', height: 48, busy: _busy, onPressed: ready ? _send : null),
      ),
    );
  }
}
