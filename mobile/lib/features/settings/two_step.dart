// Settings: two-step verification with an authenticator app (TOTP). A row of the account
// settings showing whether it is on, and the page that turns it on (the key as a QR code and
// as text, confirmed with a code) or off (with a current code). Entirely optional: nothing in
// the app asks for it. Same as the desktop app (app/src/features/settings/TwoStepCard.tsx).

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../app/globals.dart';
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../services/security.dart';
import '../../state/actions.dart';
import '../../state/store.dart';
import '../../theme/app_theme.dart';
import '../../widgets/qr.dart';
import '../../widgets/ui.dart';

/// The key in groups of four characters, easier to type into the authenticator app.
String groupTotpSecret(String secret) => secret.replaceAllMapped(RegExp(r'.{4}(?=.)'), (m) => '${m.group(0)} ');

/// The row of the account settings: "Two-step verification", on or off.
class TwoStepRow extends ConsumerStatefulWidget {
  const TwoStepRow({super.key});

  @override
  ConsumerState<TwoStepRow> createState() => _TwoStepRowState();
}

class _TwoStepRowState extends ConsumerState<TwoStepRow> {
  bool _busy = false;

  Future<void> _open(bool enabled) async {
    TotpSetup? setup;
    if (!enabled) {
      // The key is asked for before the page opens, so a failure stays on the settings page.
      setState(() => _busy = true);
      setup = await attempt(() => backend.totpSetup());
      if (!mounted) return;
      setState(() => _busy = false);
      if (setup == null) return;
    }
    await Navigator.of(context).push(MaterialPageRoute<void>(builder: (_) => TwoStepPage(setup: setup)));
  }

  @override
  Widget build(BuildContext context) {
    final enabled = ref.watch(storeProvider.select((s) => s.details?.totpEnabled ?? false));
    return ListRow(
      key: const ValueKey('two-step-row'),
      icon: 'shield',
      title: context.t('totp.title'),
      sub: context.t(enabled ? 'totp.on' : 'totp.off'),
      onTap: _busy ? null : () => _open(enabled),
    );
  }
}

/// Turns two-step verification on (with [setup], the new key) or off (without).
class TwoStepPage extends StatefulWidget {
  const TwoStepPage({super.key, this.setup});
  final TotpSetup? setup;

  @override
  State<TwoStepPage> createState() => _TwoStepPageState();
}

class _TwoStepPageState extends State<TwoStepPage> {
  final _code = TextEditingController();
  // The key is on screen: no screenshots, no overlays while the page is open.
  Future<void> Function()? _release;
  bool _busy = false;
  String? _error;

  @override
  void initState() {
    super.initState();
    if (widget.setup != null) _release = holdSensitiveScreen();
  }

  @override
  void dispose() {
    _release?.call();
    _code.dispose();
    super.dispose();
  }

  Future<void> _confirm() async {
    final code = _code.text;
    if (code.length != 6 || _busy) return;
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      if (widget.setup != null) {
        await backend.totpEnable(code);
        notifyOk(tr('totp.enabled'));
      } else {
        await backend.totpDisable(code);
        notifyOk(tr('totp.disabled'));
      }
      await refreshDetails();
      if (mounted) Navigator.of(context).pop();
    } catch (e) {
      if (!mounted) return;
      _code.clear();
      setState(() {
        _busy = false;
        _error = errorText(e);
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final setup = widget.setup;
    Widget hint(String key, {double size = 13.5}) => Text(context.t(key), style: ts(size, color: t.muted, height: 1.45));
    return PaneScaffold(
      header: PaneHeader(title: context.t(setup != null ? 'totp.setupTitle' : 'totp.disableTitle')),
      body: ListView(padding: const EdgeInsets.all(16), children: [
        if (setup != null) ...[
          hint('totp.step1'),
          const SizedBox(height: 14),
          Center(child: QrCodeView(data: setup.uri, size: 190)),
          const SizedBox(height: 14),
          hint('totp.manual'),
          const SizedBox(height: 8),
          Container(
            padding: const EdgeInsets.fromLTRB(14, 10, 10, 10),
            decoration: BoxDecoration(color: t.sunk, borderRadius: BorderRadius.circular(12)),
            child: Row(children: [
              Expanded(
                child: Text(groupTotpSecret(setup.secret), key: const ValueKey('totp-secret'), style: ts(14, color: t.ink, mono: true, height: 1.4)),
              ),
              const SizedBox(width: 8),
              ChipBtn(
                label: context.t('common.copy'),
                icon: 'copy',
                tone: 'pane',
                onPressed: () async {
                  // Sensitive: not previewed by the system, cleared after a minute.
                  await copySensitive(setup.secret);
                  notifyOk(tr('common.copied'));
                },
              ),
            ]),
          ),
          const SizedBox(height: 14),
          hint('totp.step2'),
        ] else
          hint('totp.disableHint'),
        const SizedBox(height: 12),
        AppField(
          controller: _code,
          label: context.t('totp.codeLabel'),
          hint: '000000',
          large: true,
          mono: true,
          autofocus: setup == null,
          maxLength: 6,
          keyboardType: TextInputType.number,
          inputFormatters: [FilteringTextInputFormatter.digitsOnly],
          error: _error,
          onChanged: (_) => setState(() => _error = null),
          onSubmitted: (_) => _confirm(),
        ),
        const SizedBox(height: 16),
        Btn(
          label: context.t(setup != null ? 'totp.enable' : 'totp.disable'),
          kind: setup != null ? BtnKind.primary : BtnKind.danger,
          busy: _busy,
          onPressed: _code.text.length == 6 ? _confirm : null,
        ),
        const SizedBox(height: 14),
        hint('totp.recoveryNote', size: 12),
      ]),
    );
  }
}
