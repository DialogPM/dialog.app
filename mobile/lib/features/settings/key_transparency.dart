// Key transparency (docs/KEY-TRANSPARENCY.md): a banner over the home screen when the core
// detects that the server's public key log is inconsistent (event kt_alerts), and the status of
// a contact's key on the safety number page.

import 'dart:async';

import 'package:flutter/material.dart';

import '../../app/globals.dart';
import '../../app/nav.dart';
import '../../core/backend.dart' show parseError;
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../state/actions.dart';
import '../../theme/app_theme.dart';
import '../../util/format.dart';
import '../info/info_page.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/ui.dart';

/// "Security alert: the server's key log is inconsistent", with the way to [KtAlertPage].
class KtAlertBanner extends StatefulWidget {
  const KtAlertBanner({super.key});

  @override
  State<KtAlertBanner> createState() => _KtAlertBannerState();
}

class _KtAlertBannerState extends State<KtAlertBanner> {
  List<KtAlert> _alerts = const [];
  StreamSubscription<List<KtAlert>>? _sub;

  @override
  void initState() {
    super.initState();
    _sub = backend.onKtAlerts.listen((list) {
      if (mounted) setState(() => _alerts = list);
    });
    unawaited(backend.ktStatus().then((o) {
      if (mounted) setState(() => _alerts = o.alerts);
    }, onError: (_) {}));
  }

  @override
  void dispose() {
    _sub?.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    if (_alerts.isEmpty) return const SizedBox.shrink();
    final t = context.tk;
    final more = _alerts.length > 1 ? ' (+${_alerts.length - 1})' : '';
    return Container(
      color: Color.alphaBlend(t.danger.withValues(alpha: .12), t.pane),
      padding: const EdgeInsets.fromLTRB(14, 10, 14, 10),
      child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Row(children: [
          AppIcon('alert', size: 16, color: t.danger),
          const SizedBox(width: 8),
          Expanded(
            child: Text('${context.t('kt.alertTitle')}: ${context.t('kt.kind.${_alerts.last.kind}')}$more',
                style: ts(13, weight: 600, color: t.danger)),
          ),
        ]),
        const SizedBox(height: 8),
        Wrap(spacing: 8, runSpacing: 8, children: [
          ChipBtn(
            label: context.t('kt.whatToDo'),
            tone: 'pane',
            onPressed: () => Navigator.of(context).push(pageRoute<void>(const KtAlertPage(), name: 'kt_alert')),
          ),
        ]),
      ]),
    );
  }
}

/// What was detected and what the user can do about it. Nothing here makes an alert go away by
/// itself: "check again" repeats the checks (the core withdraws an alert only when the server
/// proves it wrong), and hiding is named as what it is.
class KtAlertPage extends StatefulWidget {
  const KtAlertPage({super.key});

  @override
  State<KtAlertPage> createState() => _KtAlertPageState();
}

class _KtAlertPageState extends State<KtAlertPage> {
  List<KtAlert> _alerts = const [];
  StreamSubscription<List<KtAlert>>? _sub;
  bool _busy = false;
  ({bool ok, String text})? _result;

  @override
  void initState() {
    super.initState();
    _sub = backend.onKtAlerts.listen((list) {
      if (mounted) setState(() => _alerts = list);
    });
    unawaited(backend.ktStatus().then((o) {
      if (mounted) setState(() => _alerts = o.alerts);
    }, onError: (_) {}));
  }

  @override
  void dispose() {
    _sub?.cancel();
    super.dispose();
  }

  /// The contact an alert names (never our own account).
  Contact? _contact(KtAlert a) {
    final id = a.accountId;
    if (id == null || id == appData.details?.account.accountId) return null;
    return appData.contacts[id];
  }

  Future<void> _recheck() async {
    setState(() {
      _busy = true;
      _result = null;
    });
    try {
      final o = await backend.ktCheckNow();
      if (!mounted) return;
      if (o.alerts.isEmpty) {
        notifyOk(context.t('kt.recheckCleared'));
        Navigator.of(context).maybePop();
        return;
      }
      setState(() => _result = (ok: true, text: '${context.t('kt.recheckOk', args: {'size': o.treeSize ?? 0})} ${context.t('kt.recheckStill')}'));
    } catch (e) {
      if (!mounted) return;
      // "forbidden" is the core refusing the log again; anything else (offline…) is not a verdict.
      setState(() => _result = (ok: false, text: parseError(e).code == 'forbidden' ? context.t('kt.recheckFailed') : errorText(e)));
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final list = _alerts.reversed.toList();
    Contact? named;
    for (final a in list) {
      named ??= _contact(a);
    }
    final result = _result;
    Widget heading(String key) => Padding(
          padding: const EdgeInsets.fromLTRB(2, 18, 2, 8),
          child: Text(context.t(key), style: ts(13, weight: 700, color: t.muted)),
        );
    return PaneScaffold(
      header: PaneHeader(title: context.t('kt.title')),
      body: ListView(padding: const EdgeInsets.fromLTRB(16, 4, 16, 28), children: [
        heading('kt.detailsTitle'),
        for (final a in list.take(5))
          Padding(
            padding: const EdgeInsets.only(bottom: 8),
            child: NoticeBox(
              tone: 'danger',
              icon: 'alert',
              title: '${context.t('kt.alertTitle')}: ${context.t('kt.kind.${a.kind}')}',
              text: [
                context.t('kt.detectedAt', args: {'date': formatDateTime(a.at, context.lang)}),
                if (a.oursSize != null && a.theirsSize != null)
                  context.t('kt.comparedSizes', args: {
                    'a': a.oursSize! < a.theirsSize! ? a.oursSize : a.theirsSize,
                    'b': a.oursSize! < a.theirsSize! ? a.theirsSize : a.oursSize,
                  }),
                if (_contact(a) != null) context.t('kt.contactInvolved', args: {'name': _contact(a)!.displayName}),
              ].join('\n'),
            ),
          ),
        Padding(
          padding: const EdgeInsets.fromLTRB(2, 4, 2, 0),
          child: Text(context.t('kt.explain'), style: ts(13.5, color: t.muted, height: 1.5)),
        ),
        heading('kt.stepsTitle'),
        ListCard(children: [
          ListRow(
            icon: 'refresh',
            title: context.t('kt.recheck'),
            sub: context.t('kt.recheckHint'),
            chevron: false,
            trailing: _busy ? const Spinner(size: 18, padding: 0) : null,
            onTap: _busy ? null : _recheck,
          ),
          if (result != null)
            Padding(
              padding: const EdgeInsets.all(12),
              child: NoticeBox(tone: result.ok ? 'info' : 'danger', icon: result.ok ? 'okcircle' : 'alert', text: result.text),
            ),
          ListRow(icon: 'shield', title: context.t('kt.numbers'), sub: context.t('kt.numbersHint')),
          if (named != null)
            ListRow(
              icon: 'user',
              title: context.t('kt.safetyOf', args: {'name': named.displayName}),
              onTap: () => Navigator.of(context).push(pageRoute<void>(SafetyNumberPage(accountId: named!.accountId, name: named.displayName), name: 'safety')),
            ),
          ListRow(
            icon: 'devices',
            title: context.t('kt.devices'),
            sub: context.t('kt.devicesHint'),
            onTap: () => openSettingsSection('devices'),
          ),
          ListRow(icon: 'user', title: context.t('kt.careful'), sub: context.t('kt.carefulHint')),
        ]),
        const SizedBox(height: 18),
        Text(context.t('kt.hideNote'), style: ts(12.5, color: t.muted, height: 1.45)),
        const SizedBox(height: 10),
        Align(
          alignment: AlignmentDirectional.centerStart,
          child: ChipBtn(
            label: context.t('kt.hide'),
            tone: 'danger',
            onPressed: () {
              Navigator.of(context).maybePop();
              attempt(() => backend.ktDismissAlerts());
            },
          ),
        ),
      ]),
    );
  }
}

/// "Key transparency: verified / not verified yet / ALERT" for a contact's key.
class KtContactNotice extends StatefulWidget {
  const KtContactNotice({super.key, required this.accountId});
  final String accountId;

  @override
  State<KtContactNotice> createState() => _KtContactNoticeState();
}

class _KtContactNoticeState extends State<KtContactNotice> {
  KtContactStatus? _st;

  @override
  void initState() {
    super.initState();
    unawaited(backend.ktContactStatus(widget.accountId).then((s) {
      if (mounted) setState(() => _st = s);
    }, onError: (_) {}));
  }

  @override
  Widget build(BuildContext context) {
    final st = _st;
    if (st == null || st.status == 'unavailable') return const SizedBox.shrink();
    final alert = st.status == 'alert';
    return Padding(
      padding: const EdgeInsets.only(top: 18),
      child: NoticeBox(
        tone: alert ? 'danger' : 'info',
        icon: alert ? 'alert' : (st.status == 'verified' ? 'okcircle' : 'shield'),
        title: '${context.t('kt.title')}: ${context.t('kt.status.${st.status}')}',
        text: context.t('kt.statusHint.${st.status}'),
      ),
    );
  }
}
