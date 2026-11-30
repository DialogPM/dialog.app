// Aliases: extra @names that lead to this same account (same number, same key). The owner
// puts a different one in each app or place and sees through which one a stranger found them
// (Conversation.viaAlias). The server keeps the limit (3 for ordinary accounts, none for
// official ones) and reserves a removed alias for its account for 30 days.

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../../app/globals.dart';
import '../../core/backend.dart' show parseError;
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../services/user_links.dart';
import '../../state/actions.dart';
import '../../theme/app_theme.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/toast.dart';
import '../../widgets/ui.dart';
import 'username_link.dart';

/// The message for a failed add / remove: the alias errors by code, anything else as usual.
String aliasErrorText(Object e, {int? limit}) {
  switch (parseError(e).code) {
    case 'conflict':
      return tr('mobile.alias.taken');
    case 'invalid_input':
      return tr('mobile.usernameInvalid');
    case 'alias_limit':
      return limit == null ? errorText(e) : tr('mobile.alias.limit', args: {'n': limit});
  }
  return errorText(e);
}

/// What "copy link" gives for [alias]: the same kind of link the username has. On the official
/// server the public web link (dialog.pm/@alias); elsewhere the `chatapp://u?...` link.
Future<String> aliasShareLink(String alias) async =>
    userLinksAvailable ? userLink(alias) : (await backend.getAliasLink(alias)).link;

/// The longest display name of an alias (the server's limit).
const kAliasNameMax = 64;

class AliasesPage extends StatefulWidget {
  const AliasesPage({super.key});

  @override
  State<AliasesPage> createState() => _AliasesPageState();
}

class _AliasesPageState extends State<AliasesPage> {
  AliasList? _list;
  String? _error;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    try {
      final l = await backend.listAliases();
      if (mounted) setState(() => _list = l);
    } catch (e) {
      if (mounted) setState(() => _error = errorText(e));
    }
  }

  Future<void> _copy(String alias) async {
    try {
      final link = await aliasShareLink(alias);
      if (link.isEmpty) return;
      await Clipboard.setData(ClipboardData(text: link));
      notifyOk(tr('qr.linkCopied'));
    } catch (e) {
      notifyError(e);
    }
  }

  Future<void> _remove(String alias) async {
    final ok = await showConfirm(
      context,
      title: context.t('mobile.alias.remove'),
      body: context.t('mobile.alias.removeConfirm', args: {'alias': alias}),
      confirmLabel: context.t('common.remove'),
    );
    if (!ok) return;
    try {
      final l = await backend.removeAlias(alias);
      if (mounted) setState(() => _list = l);
      notifyOk(tr('mobile.alias.removed'));
    } catch (e) {
      showToast(aliasErrorText(e, limit: _list?.limit), error: true);
    }
  }

  /// "Change name": the display name of an alias; saving it empty removes the name.
  Future<void> _rename(AliasEntry a) async {
    final v = await showTextEdit(
      context,
      title: context.t('mobile.alias.changeName'),
      label: context.t('mobile.alias.name'),
      description: context.t('mobile.alias.nameHint'),
      initial: a.name ?? '',
      maxLength: kAliasNameMax,
      allowEmpty: true,
    );
    if (v == null || v.trim() == (a.name ?? '')) return;
    try {
      final l = await backend.setAliasName(a.alias, v.trim());
      if (mounted) setState(() => _list = l);
      notifyOk(tr('common.saved'));
    } catch (e) {
      showToast(aliasErrorText(e, limit: _list?.limit), error: true);
    }
  }

  Future<void> _add() async {
    final l = await showAppDialog<AliasList>(
      context,
      title: context.t('mobile.alias.add'),
      builder: (ctx) => _AddAliasBody(limit: _list?.limit),
    );
    if (l == null) return;
    if (mounted) setState(() => _list = l);
    notifyOk(tr('mobile.alias.added'));
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final list = _list;
    return PaneScaffold(
      header: PaneHeader(title: context.t('mobile.alias.title')),
      body: list == null
          ? (_error != null
              ? Padding(padding: const EdgeInsets.all(32), child: Text(_error!, textAlign: TextAlign.center, style: ts(14, color: t.danger)))
              : const Spinner())
          : ListView(padding: const EdgeInsets.fromLTRB(20, 16, 20, 24), children: [
              Text(context.t('mobile.alias.hint'), style: ts(13, color: t.muted, height: 1.5)),
              const SizedBox(height: 8),
              Text(context.t('mobile.alias.notSeparate'), style: ts(13, color: t.muted, height: 1.5)),
              const SizedBox(height: 16),
              if (list.limit != null) ...[
                Text(
                  context.t('mobile.alias.count', args: {'count': list.aliases.length, 'limit': list.limit}),
                  key: const ValueKey('alias-count'),
                  style: ts(13, weight: 600, color: t.muted),
                ),
                const SizedBox(height: 8),
              ],
              if (list.aliases.isEmpty)
                Padding(
                  padding: const EdgeInsets.symmetric(vertical: 20),
                  child: Text(context.t('mobile.alias.empty'), textAlign: TextAlign.center, style: ts(14, color: t.muted)),
                )
              else
                ListCard(children: [
                  for (final a in list.aliases)
                    ListRow(
                      key: ValueKey('alias-${a.alias}'),
                      icon: 'user',
                      // With a display name: the name on top, "@alias" (or its link) under it.
                      title: a.name ?? '@${a.alias}',
                      sub: userLinksAvailable ? '$kUserLinkHost/@${a.alias}' : (a.name != null ? '@${a.alias}' : null),
                      chevron: false,
                      onTap: () => _copy(a.alias),
                      trailing: Row(mainAxisSize: MainAxisSize.min, children: [
                        IconBtn('edit', size: 38, iconSize: 18, tooltip: context.t('mobile.alias.changeName'), onPressed: () => _rename(a)),
                        IconBtn('copy', size: 38, iconSize: 18, tooltip: context.t('qr.copyLink'), onPressed: () => _copy(a.alias)),
                        IconBtn('trash', size: 38, iconSize: 18, color: t.danger, tooltip: context.t('mobile.alias.remove'), onPressed: () => _remove(a.alias)),
                      ]),
                    ),
                ]),
              const SizedBox(height: 16),
              if (list.full)
                Text(
                  context.t('mobile.alias.limit', args: {'n': list.limit}),
                  key: const ValueKey('alias-limit'),
                  style: ts(13, color: t.muted, height: 1.45),
                )
              else
                Btn(key: const ValueKey('alias-add'), label: context.t('mobile.alias.add'), icon: 'plus', kind: BtnKind.secondary, onPressed: _add),
            ]),
    );
  }
}

/// The "add an alias" dialog; pops with the new list.
class _AddAliasBody extends StatefulWidget {
  const _AddAliasBody({this.limit});
  final int? limit;

  @override
  State<_AddAliasBody> createState() => _AddAliasBodyState();
}

class _AddAliasBodyState extends State<_AddAliasBody> {
  final _c = TextEditingController();
  final _name = TextEditingController();
  String? _error;
  bool _busy = false;

  @override
  void dispose() {
    _c.dispose();
    _name.dispose();
    super.dispose();
  }

  String get _value => _c.text.trim().replaceFirst(RegExp('^@'), '').toLowerCase();

  Future<void> _save() async {
    final v = _value;
    if (_busy || !usernameValid(v)) return;
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final l = await backend.addAlias(v, name: _name.text.trim());
      if (mounted) Navigator.of(context).pop(l);
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _busy = false;
        _error = aliasErrorText(e, limit: widget.limit);
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final v = _value;
    final valid = usernameValid(v);
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Text(context.t('mobile.usernameInvalid'), style: ts(13, color: t.muted, height: 1.45)),
      const SizedBox(height: 14),
      Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
        Padding(
          padding: const EdgeInsets.only(top: 12, right: 8),
          child: Text('@', style: ts(17, weight: 600, color: t.muted)),
        ),
        Expanded(
          child: AppField(
            controller: _c,
            key: const ValueKey('alias-field'),
            autofocus: true,
            hint: 'name',
            maxLength: 33,
            error: _error ??
                (v.isNotEmpty && !valid ? context.t(usernameShapeValid(v) ? 'settings.username.errNumber' : 'mobile.usernameInvalid') : null),
            onChanged: (_) => setState(() => _error = null),
            onSubmitted: (_) => _save(),
            inputFormatters: [FilteringTextInputFormatter.allow(RegExp(r'[@A-Za-z0-9_.]'))],
          ),
        ),
      ]),
      const SizedBox(height: 14),
      AppField(
        key: const ValueKey('alias-name'),
        controller: _name,
        label: context.t('mobile.alias.name'),
        description: context.t('mobile.alias.nameHint'),
        maxLength: kAliasNameMax,
        onSubmitted: (_) => _save(),
      ),
      const SizedBox(height: 16),
      DialogActions(children: [

        Btn(label: context.t('common.cancel'), kind: BtnKind.secondary, height: 42, expand: false, onPressed: () => Navigator.of(context).pop()),
        Btn(label: context.t('common.add'), height: 42, expand: false, busy: _busy, onPressed: valid ? _save : null),
      ]),
    ]);
  }
}
