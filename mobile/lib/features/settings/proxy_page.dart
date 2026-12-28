// The user's own SOCKS5 proxy (chat-core proxy.rs): one setting for this phone, in Settings and,
// because it may be needed to log in at all, on the start screen.

import 'dart:async';

import 'package:flutter/material.dart';

import '../../app/globals.dart';
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../state/actions.dart';
import '../../state/proxy.dart';
import '../../theme/app_theme.dart';
import '../../widgets/ui.dart';

class ProxyPage extends StatefulWidget {
  const ProxyPage({super.key, this.serverUrl, this.onSaved, this.read});

  /// The server the test looks for (default: the one of the open account).
  final String? serverUrl;
  final VoidCallback? onSaved;

  /// Reads the setting (tests).
  final Future<ProxySettings> Function()? read;

  @override
  State<ProxyPage> createState() => _ProxyPageState();
}

class _ProxyPageState extends State<ProxyPage> {
  final _host = TextEditingController();
  final _port = TextEditingController();
  final _username = TextEditingController();
  final _password = TextEditingController();
  ProxySettings? _saved;
  bool _enabled = false;
  bool _saving = false;
  bool _testing = false;

  /// Problems are shown once the user tried to use what they entered.
  bool _checked = false;
  String? _error;
  bool _ok = false;

  @override
  void initState() {
    super.initState();
    unawaited(_load());
  }

  @override
  void dispose() {
    _host.dispose();
    _port.dispose();
    _username.dispose();
    _password.dispose();
    super.dispose();
  }

  Future<void> _load() async {
    try {
      final s = await (widget.read ?? backend.proxyGet)();
      if (mounted) setState(() => _show(s));
    } catch (e) {
      if (mounted) setState(() => _error = errorText(e));
    }
  }

  void _show(ProxySettings s) {
    _saved = s;
    _enabled = s.enabled;
    _host.text = s.host;
    _port.text = s.port == 0 ? '' : '${s.port}';
    _username.text = s.username;
    _password.clear();
    _checked = false;
  }

  ({String? host, String? port, String? username}) get _problems =>
      proxyProblems(host: _host.text, port: _port.text, username: _username.text, password: _password.text);

  bool get _valid => _problems == (host: null, port: null, username: null);

  bool get _dirty {
    final s = _saved!;
    return s.broken ||
        _enabled != s.enabled ||
        _host.text != s.host ||
        _port.text != (s.port == 0 ? '' : '${s.port}') ||
        _username.text != s.username ||
        _password.text.isNotEmpty;
  }

  Json get _request => proxyRequest(
        enabled: _enabled,
        host: _host.text,
        port: _port.text,
        username: _username.text,
        password: _password.text,
        hasPassword: _saved!.hasPassword,
      );

  void _edited() => setState(() {
        _error = null;
        _ok = false;
      });

  Future<void> _save() async {
    setState(() => _checked = true);
    // Turned off, what is in the fields does not matter.
    if (_enabled && !_valid) return;
    setState(() {
      _saving = true;
      _error = null;
      _ok = false;
    });
    try {
      final s = await backend.proxySet(_request);
      notifyOk(tr('common.saved'));
      widget.onSaved?.call();
      if (mounted) setState(() => _show(s));
    } catch (e) {
      if (mounted) setState(() => _error = errorText(e));
    } finally {
      if (mounted) setState(() => _saving = false);
    }
  }

  Future<void> _test() async {
    setState(() => _checked = true);
    if (!_valid) return;
    setState(() {
      _testing = true;
      _error = null;
      _ok = false;
    });
    try {
      final url = widget.serverUrl;
      await backend.proxyTest(_request, serverUrl: url == null || url.isEmpty ? null : url);
      if (mounted) setState(() => _ok = true);
    } catch (e) {
      if (mounted) setState(() => _error = errorText(e));
    } finally {
      if (mounted) setState(() => _testing = false);
    }
  }

  @override
  Widget build(BuildContext context) => PaneScaffold(
        header: PaneHeader(title: context.t('settings.proxy.title')),
        body: ListView(padding: const EdgeInsets.fromLTRB(18, 20, 18, 28), children: [
          Center(
            child: ConstrainedBox(
              constraints: const BoxConstraints(maxWidth: 620),
              child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, spacing: 16, children: _content(context)),
            ),
          ),
        ]),
      );

  List<Widget> _content(BuildContext context) {
    final t = context.tk;
    final saved = _saved;
    final error = _error == null ? null : NoticeBox(tone: 'danger', icon: 'alert', text: _error!);
    if (saved == null) return [error ?? const Center(child: Spinner())];
    final p = _checked ? _problems : (host: null, port: null, username: null);
    String? text(String? key) => key == null ? null : context.t(key);
    final busy = _saving || _testing;
    return [
      if (saved.broken) NoticeBox(tone: 'danger', icon: 'alert', text: context.t('proxy.broken')),
      ListCard(children: [
        ToggleRow(
          label: context.t('proxy.enable'),
          sub: context.t('proxy.lead'),
          on: _enabled,
          onToggle: () {
            _enabled = !_enabled;
            _edited();
          },
        ),
      ]),
      if (_enabled) ...[
        AppField(controller: _host, label: context.t('proxy.host'), mono: true, keyboardType: TextInputType.url, error: text(p.host), onChanged: (_) => _edited()),
        AppField(controller: _port, label: context.t('proxy.port'), hint: '1080', mono: true, keyboardType: TextInputType.number, error: text(p.port), onChanged: (_) => _edited()),
        AppField(controller: _username, label: context.t('proxy.username'), mono: true, error: text(p.username), onChanged: (_) => _edited()),
        AppField(
          controller: _password,
          label: context.t('proxy.password'),
          hint: saved.hasPassword ? context.t('proxy.passwordKept') : null,
          description: context.t('proxy.passwordHint'),
          password: true,
          onChanged: (_) => _edited(),
        ),
      ],
      Text(context.t('mobile.proxyNotCovered'), style: ts(12.5, color: t.muted, height: 1.5)),
      ?error,
      if (_ok) NoticeBox(icon: 'okcircle', text: context.t('proxy.testOk')),
      Btn(label: context.t('common.save'), busy: _saving, onPressed: _dirty && !busy ? _save : null),
      if (_enabled) Btn(label: context.t('proxy.test'), kind: BtnKind.secondary, busy: _testing, onPressed: busy ? null : _test),
    ];
  }
}
