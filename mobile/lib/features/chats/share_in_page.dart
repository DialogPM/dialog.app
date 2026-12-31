// The chat picker of "Share to Dialog" (services/share_in.dart): what was shared, the chats to
// send it to (locked chats are not offered), and Send. Files go on to the same screen as files picked in a chat (caption, HD,
// view once); a text can be changed here.

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../app/nav.dart';
import '../../l10n/i18n.dart';
import '../../services/files.dart';
import '../../state/actions.dart';
import '../../state/store.dart';
import '../../theme/app_theme.dart';
import '../../util/format.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/official_badge.dart';
import '../../widgets/ui.dart';
import '../conversation/send_media.dart';
import 'chat_list.dart';
import 'contact_picker.dart';

class ShareInPage extends ConsumerStatefulWidget {
  const ShareInPage({super.key, this.text, this.files = const []});
  final String? text;
  final List<PickedFile> files;

  @override
  ConsumerState<ShareInPage> createState() => _ShareInPageState();
}

class _ShareInPageState extends ConsumerState<ShareInPage> {
  final _query = TextEditingController();
  late final _text = TextEditingController(text: widget.text ?? '');
  final _targets = <String>[];
  bool _busy = false;

  /// The files went on to the send screen, which removes them when done.
  bool _handedOver = false;

  @override
  void dispose() {
    _query.dispose();
    _text.dispose();
    if (!_handedOver) discardPicked(widget.files);
    super.dispose();
  }

  Future<void> _next() async {
    final targets = [..._targets];
    void done() {
      if (targets.length == 1) openChat(targets.first);
    }

    if (widget.files.isNotEmpty) {
      _handedOver = true;
      // In place of this page: leaving the send screen drops the share.
      unawaited(Navigator.of(context).pushReplacement(MaterialPageRoute<void>(
        builder: (_) => SendMediaPage(
          conversationId: targets.first,
          alsoTo: targets.sublist(1),
          files: widget.files,
          media: widget.files.every((f) => f.isImage || f.isVideo),
          caption: widget.text,
          onSent: done,
        ),
      )));
      return;
    }
    final text = _text.text.trim();
    if (text.isEmpty) return;
    setState(() => _busy = true);
    var all = true;
    for (final id in targets) {
      if (await sendMessage(conversationId: id, text: text) == null) {
        all = false;
      } else {
        _targets.remove(id); // Trying again does not send it twice.
      }
    }
    if (!mounted) return;
    setState(() => _busy = false);
    if (!all) return;
    Navigator.of(context).pop();
    done();
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final q = _query.text.trim().toLowerCase();
    final list = ref
        .watch(storeProvider.select((s) => s.conversations))
        .values
        .where((c) => !c.left && !c.blocked && !c.callLink && !c.isRequest && !c.locked && (q.isEmpty || c.title.toLowerCase().contains(q)))
        .toList()
      ..sort((a, b) => b.sortTime.compareTo(a.sortTime));
    final contacts = ref.watch(storeProvider.select((s) => s.contacts));
    final files = widget.files;
    return PaneScaffold(
      header: PaneHeader(title: context.t('mobile.shareIn.title'), backIcon: 'x'),
      body: Column(children: [
        if (files.isEmpty)
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 12, 16, 0),
            child: AppField(key: const ValueKey('share-text'), controller: _text, maxLines: 4, onChanged: (_) => setState(() {})),
          )
        else
          Padding(
            padding: const EdgeInsets.fromLTRB(18, 14, 18, 0),
            child: Row(children: [
              AppIcon(files.every((f) => f.isImage || f.isVideo) ? 'image' : 'file', size: 18, color: t.muted),
              const SizedBox(width: 10),
              Expanded(
                child: Text(
                  files.length == 1 ? files.first.name : '${files.first.name} +${files.length - 1}',
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: ts(14, color: t.ink),
                ),
              ),
              Text(formatBytes(files.fold(0, (n, f) => n + (f.size ?? 0)), context.lang), style: ts(12.5, color: t.muted)),
            ]),
          ),
        Padding(
          padding: const EdgeInsets.fromLTRB(16, 12, 16, 8),
          child: SearchBox(controller: _query, hint: context.t('chats.search'), onChanged: (_) => setState(() {})),
        ),
        Expanded(
          child: ListView.builder(
            itemCount: list.length,
            itemBuilder: (_, i) {
              final c = list[i];
              final on = _targets.contains(c.id);
              return PickRow(
                leading: Avatar(name: c.title, path: c.avatarPath, seed: c.id, size: 40, group: c.isGroup),
                title: c.title,
                titleTrailing: OfficialBadge(conversationOfficial(c, contacts), size: 15),
                onTap: _busy ? null : () => setState(() => on ? _targets.remove(c.id) : _targets.add(c.id)),
                trailing: CheckBox(on: on, round: true),
              );
            },
          ),
        ),
      ]),
      bottom: Container(
        padding: EdgeInsets.fromLTRB(16, 12, 16, 12 + MediaQuery.of(context).padding.bottom),
        decoration: BoxDecoration(color: t.pane, border: Border(top: BorderSide(color: t.line))),
        child: Btn(
          label: '${context.t(files.isEmpty ? 'composer.send' : 'common.next')}${_targets.isEmpty ? '' : ' (${_targets.length})'}',
          icon: 'send',
          height: 48,
          busy: _busy,
          onPressed: _targets.isEmpty || (files.isEmpty && _text.text.trim().isEmpty) ? null : _next,
        ),
      ),
    );
  }
}
