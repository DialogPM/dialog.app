// Settings: passkeys that open the account without the 24 words (chat-core engine/passkey.rs).
// A row of the account settings, only on phones that can use them, and the page that lists, adds
// and removes them. Entirely optional: nothing in the app asks for one.

import 'package:flutter/material.dart';

import '../../app/globals.dart';
import '../../core/backend.dart' show parseError;
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../services/passkeys.dart';
import '../../state/actions.dart';
import '../../theme/app_theme.dart';
import '../../util/format.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/ui.dart';

/// The message for a failed passkey dialog or request; null when the user closed the dialog.
String? passkeyErrorText(Object e) {
  if (e is PasskeyException) {
    return switch (e.code) {
      'cancelled' => null,
      'none' => tr('passkey.noneFound'),
      'no_prf' => tr('passkey.noPrf'),
      _ => tr('passkey.failed'),
    };
  }
  return switch (parseError(e).code) {
    'invalid_input' => tr('passkey.unknown'),
    'not_found' || 'not_supported' => tr('passkey.oldServer'),
    _ => errorText(e),
  };
}

/// The row of the account settings: "Passkey".
class PasskeysRow extends StatefulWidget {
  const PasskeysRow({super.key});

  @override
  State<PasskeysRow> createState() => _PasskeysRowState();
}

class _PasskeysRowState extends State<PasskeysRow> {
  bool _available = false;

  @override
  void initState() {
    super.initState();
    passkeysAvailable().then((v) {
      if (mounted && v) setState(() => _available = true);
    });
  }

  @override
  Widget build(BuildContext context) {
    if (!_available) return const SizedBox.shrink();
    return ListRow(
      key: const ValueKey('passkeys-row'),
      icon: 'fingerprint',
      title: context.t('passkey.title'),
      sub: context.t('passkey.rowHint'),
      onTap: () => Navigator.of(context).push(MaterialPageRoute<void>(builder: (_) => const PasskeysPage())),
    );
  }
}

class PasskeysPage extends StatefulWidget {
  const PasskeysPage({super.key});

  @override
  State<PasskeysPage> createState() => _PasskeysPageState();
}

class _PasskeysPageState extends State<PasskeysPage> {
  Passkeys? _list;
  String? _error;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    try {
      final l = await backend.passkeyList();
      if (mounted) setState(() => _list = l);
    } catch (e) {
      if (mounted) setState(() => _error = passkeyErrorText(e));
    }
  }

  Future<void> _add() async {
    final added = await showAppDialog<bool>(context, title: context.t('passkey.add'), builder: (_) => const _AddPasskeyBody());
    if (added != true) return;
    notifyOk(tr('passkey.added'));
    await _load();
  }

  Future<void> _remove(Passkey p) async {
    final ok = await showConfirm(
      context,
      title: context.t('passkey.removeTitle'),
      body: context.t('passkey.removeConfirm'),
      confirmLabel: context.t('common.remove'),
    );
    if (!ok) return;
    try {
      await backend.passkeyRemove(p.id);
    } catch (e) {
      notifyError(e);
    }
    await _load();
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final list = _list;
    Widget hint(String key) => Text(context.t(key), style: ts(13, color: t.muted, height: 1.5));
    return PaneScaffold(
      header: PaneHeader(title: context.t('passkey.title')),
      body: list == null
          ? (_error != null
              ? Padding(padding: const EdgeInsets.all(32), child: Text(_error!, textAlign: TextAlign.center, style: ts(14, color: t.danger)))
              : const Spinner())
          : ListView(padding: const EdgeInsets.fromLTRB(20, 16, 20, 24), children: [
              hint('passkey.intro'),
              const SizedBox(height: 8),
              hint('passkey.trust'),
              const SizedBox(height: 16),
              if (list.passkeys.isNotEmpty) ...[
                ListCard(children: [
                  for (final p in list.passkeys)
                    ListRow(
                      key: ValueKey('passkey-${p.id}'),
                      icon: 'fingerprint',
                      title: switch (p.platform) { 'ios' => 'iOS', 'macos' => 'macOS', 'android' => 'Android', _ => p.platform },
                      sub: context.t('passkey.addedOn', args: {'date': formatDate(p.createdAt, context.lang)}),
                      chevron: false,
                      trailing: IconBtn('trash', size: 38, iconSize: 18, color: t.danger, tooltip: context.t('common.remove'), onPressed: () => _remove(p)),
                    ),
                ]),
                const SizedBox(height: 16),
              ],
              if (!list.available)
                NoticeBox(icon: 'info', text: context.t('passkey.seedPassphrase'))
              else ...[
                Text(
                  context.t('passkey.limit', args: {'n': list.passkeys.length, 'max': list.max}),
                  key: const ValueKey('passkey-limit'),
                  style: ts(13, weight: 600, color: t.muted),
                ),
                const SizedBox(height: 10),
                Btn(
                  key: const ValueKey('passkey-add'),
                  label: context.t('passkey.add'),
                  icon: 'plus',
                  kind: BtnKind.secondary,
                  onPressed: list.full ? null : _add,
                ),
              ],
            ]),
    );
  }
}

/// Asks for the account password, then shows the system's dialog; pops with true once added.
class _AddPasskeyBody extends StatefulWidget {
  const _AddPasskeyBody();

  @override
  State<_AddPasskeyBody> createState() => _AddPasskeyBodyState();
}

class _AddPasskeyBodyState extends State<_AddPasskeyBody> {
  final _password = TextEditingController();
  bool _busy = false;
  String? _passwordError;
  String? _error;

  @override
  void dispose() {
    _password.dispose();
    super.dispose();
  }

  Future<void> _submit() async {
    final password = _password.text;
    if (_busy || password.isEmpty) return;
    setState(() {
      _busy = true;
      _passwordError = null;
      _error = null;
    });
    String? wrong;
    String? error;
    try {
      // Before the dialog: a wrong password must not leave a passkey nobody can use behind.
      if (!await backend.verifyPassword(password)) {
        wrong = tr('lock.wrongPassword');
      } else {
        final created = await createPasskey(await backend.passkeyCreateOptions());
        await backend.passkeyAdd(password: password, created: created, platform: passkeyPlatform);
        if (mounted) Navigator.of(context).pop(true);
        return;
      }
    } catch (e) {
      switch (e is PasskeyException ? '' : parseError(e).code) {
        case 'invalid_password':
          wrong = tr('lock.wrongPassword');
        case 'invalid_input':
          error = tr('passkey.failed');
        default:
          error = passkeyErrorText(e);
      }
    }
    if (!mounted) return;
    setState(() {
      _busy = false;
      _passwordError = wrong;
      _error = error;
    });
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Text(context.t('passkey.addAsk'), style: ts(13.5, color: t.muted, height: 1.45)),
      const SizedBox(height: 14),
      AppField(
        controller: _password,
        label: context.t('password.label'),
        password: true,
        autofocus: true,
        error: _passwordError,
        onChanged: (_) => setState(() {}),
        onSubmitted: (_) => _submit(),
      ),
      if (_error != null) ...[const SizedBox(height: 12), Text(_error!, style: ts(13, color: t.danger, height: 1.45))],
      const SizedBox(height: 18),
      DialogActions(children: [
        Btn(label: context.t('common.cancel'), kind: BtnKind.secondary, height: 42, expand: false, onPressed: () => Navigator.of(context).pop()),
        Btn(label: context.t('common.continue'), height: 42, expand: false, busy: _busy, onPressed: _password.text.isEmpty ? null : _submit),
      ]),
    ]);
  }
}
