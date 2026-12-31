// Last step of the setup, where the server offers it: our phone number, so that friends find us.
// Settings, Account opens it too (features/settings/phone_page.dart).
// Optional. The number is confirmed by sending the server a code from it through a messenger
// (state/phone_confirm.dart): the number first, then the code, then the wait until it arrives.

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:url_launcher/url_launcher.dart';

import '../../l10n/i18n.dart';
import '../../state/actions.dart' show errorText;
import '../../state/phone_confirm.dart';
import '../../theme/app_theme.dart';
import '../../util/format.dart' show formatTime;
import '../../util/phone_countries.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/ui.dart';

Future<bool> _openOutside(Uri uri) => launchUrl(uri, mode: LaunchMode.externalApplication);

class PhoneStep extends StatefulWidget {
  const PhoneStep({super.key, required this.ourNumber, required this.onDone, this.onConfirmed, this.closeLabel, this.openUrl = _openOutside});

  /// Where the code is sent (E.164).
  final String ourNumber;

  /// Skipped, or done after the confirmation.
  final VoidCallback onDone;

  /// The server just confirmed the number.
  final VoidCallback? onConfirmed;

  /// On the buttons that call [onDone], outside the setup; null: "Skip" and "Start".
  final String? closeLabel;
  final Future<bool> Function(Uri uri) openUrl;

  @override
  State<PhoneStep> createState() => PhoneStepState();
}

class PhoneStepState extends State<PhoneStep> {
  final _number = TextEditingController();
  PhoneCountry? _picked;
  bool _busy = false;
  String? _error;

  /// The number being confirmed and its code; null while the number is typed.
  String? _phone;
  PhoneConfirmCode? _code;

  /// The messenger was opened with the code.
  bool _sent = false;
  bool _copied = false;
  bool _told = false;
  Timer? _expiry;
  Timer? _copiedTimer;

  /// Asks how the code is doing while it is awaited: nobody tells us of one that did not count.
  Timer? _poll;
  late final AppLifecycleListener _lifecycle;

  @override
  void initState() {
    super.initState();
    phoneConfirm.status.addListener(_statusChanged);
    // Back from the messenger: the code may have arrived meanwhile.
    _lifecycle = AppLifecycleListener(onResume: () {
      if (_code != null && _status != PhoneConfirmStatus.confirmed) _refresh();
    });
  }

  @override
  void dispose() {
    phoneConfirm.status.removeListener(_statusChanged);
    _lifecycle.dispose();
    _expiry?.cancel();
    _copiedTimer?.cancel();
    _poll?.cancel();
    _number.dispose();
    super.dispose();
  }

  PhoneCountry get _country =>
      _picked ?? defaultPhoneCountry(region: WidgetsBinding.instance.platformDispatcher.locale.countryCode, lang: L10n.of(context));

  /// Null while no code was asked for. A code past its time counts as expired even when nobody
  /// says so.
  PhoneConfirmStatus? get _status {
    final code = _code;
    if (code == null) return null;
    final s = phoneConfirm.status.value;
    if (s == PhoneConfirmStatus.confirmed || s == PhoneConfirmStatus.expired) return s;
    return DateTime.now().millisecondsSinceEpoch >= code.expiresAt ? PhoneConfirmStatus.expired : s ?? PhoneConfirmStatus.pending;
  }

  void _refresh() => unawaited(phoneConfirm.refresh().catchError((Object e) => debugPrint('phone confirmation: $e')));

  void _startPolling() {
    _poll?.cancel();
    _poll = Timer.periodic(const Duration(seconds: 5), (timer) {
      final s = _status;
      if (s == null || s == PhoneConfirmStatus.confirmed || s == PhoneConfirmStatus.expired) return timer.cancel();
      final app = WidgetsBinding.instance.lifecycleState;
      if (app == null || app == AppLifecycleState.resumed) _refresh();
    });
  }

  void _statusChanged() {
    if (!mounted) return;
    if (_status == PhoneConfirmStatus.confirmed && !_told) {
      _told = true;
      _expiry?.cancel();
      widget.onConfirmed?.call();
    }
    setState(() {});
  }

  /// Back inside the step; false when there is nothing here to go back to.
  bool goBack() {
    // A confirmed number is not taken back here (Settings, Account removes it).
    if (_status == PhoneConfirmStatus.confirmed) return true;
    // The answer is on its way.
    if (_busy) return true;
    if (_code == null) return false;
    _cancel();
    setState(() {
      _code = null;
      _phone = null;
      _error = null;
    });
    return true;
  }

  void _cancel() {
    _expiry?.cancel();
    _poll?.cancel();
    unawaited(phoneConfirm.cancel().catchError((Object e) => debugPrint('phone confirmation: $e')));
  }

  void _skip() {
    if (_code != null) _cancel();
    widget.onDone();
  }

  Future<void> _start() async {
    final phone = _phone ?? phoneE164(_country, _number.text);
    if (phone == null || _busy) return;
    FocusScope.of(context).unfocus();
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final code = await phoneConfirm.start(phone);
      if (!mounted) return;
      _expiry?.cancel();
      _poll?.cancel();
      final left = code.expiresAt - DateTime.now().millisecondsSinceEpoch;
      _expiry = Timer(Duration(milliseconds: left < 0 ? 0 : left), () {
        if (mounted) setState(() {});
      });
      setState(() {
        _phone = phone;
        _code = code;
        _sent = false;
        _copied = false;
      });
      _statusChanged();
    } catch (e) {
      if (mounted) setState(() => _error = errorText(e));
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _send() async {
    final code = _code;
    if (code == null) return;
    // It says what sending it does, for whoever was sent someone else's.
    final message = context.t('mobile.phoneStep.message', args: {'code': code.code});
    var opened = false;
    try {
      opened = await widget.openUrl(sendCodeLink(widget.ourNumber, message));
    } catch (e) {
      debugPrint('cannot open the messenger: $e');
    }
    if (!mounted) return;
    // Nothing opened: the message is ready to be pasted by hand.
    if (!opened) await _copy(message);
    if (!mounted) return;
    setState(() => _sent = true);
    _startPolling();
  }

  Future<void> _copy(String text) async {
    await Clipboard.setData(ClipboardData(text: text));
    if (!mounted) return;
    setState(() => _copied = true);
    _copiedTimer?.cancel();
    _copiedTimer = Timer(const Duration(milliseconds: 1600), () {
      if (mounted) setState(() => _copied = false);
    });
  }

  @override
  Widget build(BuildContext context) => _code == null ? _entry(context) : _confirm(context, _code!);

  Widget _entry(BuildContext context) {
    final t = context.tk;
    final country = _country;
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Align(alignment: AlignmentDirectional.centerStart, child: SoftBadge(context.t('mobile.phoneStep.recommended'))),
      const SizedBox(height: 8),
      Text(context.t('mobile.phoneStep.title'), style: ts(27, weight: 700, color: t.ink, letterSpacing: -0.54)),
      const SizedBox(height: 6),
      Text(context.t('mobile.phoneStep.lead'), style: ts(14.5, color: t.muted, height: 1.5)),
      const SizedBox(height: 20),
      FieldLabel(context.t('settings.account.phoneNumber')),
      const SizedBox(height: 8),
      Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
        Semantics(
          button: true,
          label: '${context.t('mobile.phoneStep.country')}: ${country.label}, +${country.dial}',
          excludeSemantics: true,
          child: Container(
            key: const ValueKey('phone-country'),
            constraints: const BoxConstraints(minHeight: 52),
            decoration: BoxDecoration(color: t.pane, borderRadius: t.inputRadius(50), border: Border.all(color: t.line, width: 1.5)),
            child: Tap(
              radius: t.inputRadius(50),
              onTap: _busy
                  ? null
                  : () async {
                      final c = await pickPhoneCountry(context, current: country);
                      if (c != null && mounted) setState(() => _picked = c);
                    },
              padding: const EdgeInsets.fromLTRB(14, 13, 10, 13),
              child: Row(mainAxisSize: MainAxisSize.min, children: [
                Text('${country.iso} +${country.dial}', textDirection: TextDirection.ltr, style: ts(15, color: t.ink)),
                const SizedBox(width: 6),
                RotatedBox(quarterTurns: 1, child: AppIcon('chevron', size: 15, color: t.muted)),
              ]),
            ),
          ),
        ),
        const SizedBox(width: 8),
        Expanded(
          child: AppField(
            key: const ValueKey('phone-number'),
            controller: _number,
            hint: country.iso == 'RO' ? '712 345 678' : null,
            large: true,
            enabled: !_busy,
            keyboardType: TextInputType.phone,
            maxLength: 24,
            onChanged: (_) => setState(() => _error = null),
            onSubmitted: (_) => _start(),
          ),
        ),
      ]),
      const SizedBox(height: 6),
      Text(_error ?? context.t('mobile.phoneStep.hint'), style: ts(12.5, color: _error != null ? t.danger : t.muted, height: 1.45)),
      const SizedBox(height: 18),
      NoticeBox(icon: 'users', title: context.t('mobile.phoneStep.whyTitle'), text: context.t('mobile.phoneStep.why')),
      const SizedBox(height: 20),
      Btn(label: context.t('setup.continue'), busy: _busy, onPressed: phoneE164(country, _number.text) == null ? null : _start),
      const SizedBox(height: 14),
      _skipLink(context),
    ]);
  }

  Widget _skipLink(BuildContext context) => Center(child: LinkBtn(key: const ValueKey('phone-skip'), label: widget.closeLabel ?? context.t('setup.skip'), onPressed: _busy ? null : _skip));

  Widget _confirm(BuildContext context, PhoneConfirmCode code) {
    final t = context.tk;
    final status = _status;
    final done = status == PhoneConfirmStatus.confirmed;
    final expired = status == PhoneConfirmStatus.expired;
    final problem = switch (status) {
      PhoneConfirmStatus.otherNumber => 'mobile.phoneStep.otherNumber',
      PhoneConfirmStatus.noNumber => 'mobile.phoneStep.noNumber',
      _ => null,
    };
    // The number stays in one piece and left to right inside the sentence, in any language.
    final phone = '\u2066${formatPhone(_phone!).replaceAll(' ', '\u00a0')}\u2069';
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      if (!done) ...[BackLink(onPressed: goBack), const SizedBox(height: 18)],
      Wrap(spacing: 10, runSpacing: 6, crossAxisAlignment: WrapCrossAlignment.center, children: [
        Text(context.t('mobile.phoneStep.confirmTitle'), style: ts(27, weight: 700, color: t.ink, letterSpacing: -0.54)),
        SoftBadge(context.t('mobile.phoneStep.experimental'), tone: 'warn'),
      ]),
      const SizedBox(height: 6),
      Text(context.t('mobile.phoneStep.sendLead', args: {'phone': phone}), style: ts(14.5, color: t.muted, height: 1.5)),
      const SizedBox(height: 14),
      NoticeBox(tone: 'warn', icon: 'alert', title: context.t('mobile.phoneStep.expTitle'), text: context.t('mobile.phoneStep.expBody')),
      const SizedBox(height: 18),
      Container(
        padding: const EdgeInsets.symmetric(horizontal: 18, vertical: 16),
        decoration: BoxDecoration(color: t.pane, borderRadius: BorderRadius.circular(t.rCard), border: Border.all(color: t.line)),
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Eyebrow(context.t('mobile.phoneStep.yourCode')),
          const SizedBox(height: 8),
          Wrap(spacing: 12, runSpacing: 10, alignment: WrapAlignment.spaceBetween, crossAxisAlignment: WrapCrossAlignment.center, children: [
            Text(code.code,
                key: const ValueKey('phone-code'),
                textDirection: TextDirection.ltr,
                style: ts(24, weight: 600, color: expired ? t.faint : t.ink, mono: true, letterSpacing: 2)),
            if (!done && !expired)
              ChipBtn(label: context.t(_copied ? 'common.copied' : 'mobile.phoneStep.copyCode'), icon: _copied ? 'check' : 'copy', onPressed: () => _copy(code.code)),
          ]),
          const SizedBox(height: 14),
          Divider(height: 1, thickness: 1, color: t.line),
          const SizedBox(height: 12),
          Wrap(spacing: 12, runSpacing: 4, alignment: WrapAlignment.spaceBetween, children: [
            Text(context.t('mobile.phoneStep.sendTo'), style: ts(13, color: t.muted)),
            Text(formatPhone(widget.ourNumber), textDirection: TextDirection.ltr, style: ts(13, weight: 600, color: t.ink, mono: true)),
          ]),
          const SizedBox(height: 6),
          Text(context.t('mobile.phoneStep.codeHint', args: {'time': formatTime(code.expiresAt, context.lang)}), style: ts(12.5, color: t.muted, height: 1.45)),
          if (!done) ...[
            const SizedBox(height: 6),
            Text(context.t('mobile.phoneStep.codeWarning'), style: ts(12.5, weight: 650, color: t.danger, height: 1.45)),
          ],
        ]),
      ),
      const SizedBox(height: 18),
      if (done) ...[
        _StatusBox(
          lead: Container(
            width: 28,
            height: 28,
            decoration: BoxDecoration(color: t.accent, shape: BoxShape.circle),
            child: Center(child: AppIcon('check', size: 15, strokeWidth: 2.6, color: t.onAccent)),
          ),
          title: context.t('mobile.phoneStep.doneTitle'),
          text: context.t('mobile.phoneStep.doneBody'),
        ),
        const SizedBox(height: 18),
        Btn(label: widget.closeLabel ?? context.t('setup.start'), onPressed: widget.onDone),
      ] else ...[
        if (expired) ...[
          NoticeBox(tone: 'danger', icon: 'clock', text: context.t('mobile.phoneStep.expired')),
          const SizedBox(height: 18),
        ] else if (problem != null) ...[
          Semantics(liveRegion: true, child: NoticeBox(tone: 'danger', icon: 'alert', text: context.t(problem))),
          const SizedBox(height: 18),
        ] else if (_sent) ...[
          _StatusBox(
            lead: SizedBox.square(dimension: 18, child: CircularProgressIndicator(strokeWidth: 2.5, color: t.accentText)),
            title: context.t('mobile.phoneStep.waitTitle'),
            text: context.t('mobile.phoneStep.waitBody'),
          ),
          const SizedBox(height: 18),
        ],
        if (_error != null) ...[Text(_error!, style: ts(13, color: t.danger, height: 1.45)), const SizedBox(height: 12)],
        if (expired)
          Btn(label: context.t('link.newCode'), icon: 'refresh', busy: _busy, onPressed: _start)
        else ...[
          Btn(label: context.t(_sent ? 'mobile.phoneStep.sendAgain' : 'mobile.phoneStep.sendVia'), icon: 'chat', onPressed: _busy ? null : _send),
          const SizedBox(height: 12),
          Text(context.t('mobile.phoneStep.sendHint'), textAlign: TextAlign.center, style: ts(12.5, color: t.muted, height: 1.45)),
          // Sent and nothing came: another code can be asked for without waiting for this one to end.
          if (_sent || problem != null) ...[
            const SizedBox(height: 10),
            Center(child: LinkBtn(label: context.t('link.newCode'), onPressed: _busy ? null : _start)),
          ],
        ],
        const SizedBox(height: 14),
        _skipLink(context),
      ],
    ]);
  }
}

/// How the confirmation is doing: a sign, a title and a line under it, on the soft accent color.
class _StatusBox extends StatelessWidget {
  const _StatusBox({required this.lead, required this.title, required this.text});
  final Widget lead;
  final String title;
  final String text;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return Semantics(
      container: true,
      liveRegion: true,
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 12),
        decoration: BoxDecoration(color: t.accentSoft, borderRadius: BorderRadius.circular(t.rCard)),
        child: Row(children: [
          lead,
          const SizedBox(width: 10),
          Expanded(
            child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
              Text(title, style: ts(13.5, weight: 700, color: t.accentText)),
              const SizedBox(height: 2),
              Text(text, style: ts(12.5, color: t.accentText, height: 1.45)),
            ]),
          ),
        ]),
      ),
    );
  }
}

/// The list of countries with their calling codes, with a search field; null when closed.
Future<PhoneCountry?> pickPhoneCountry(BuildContext context, {required PhoneCountry current}) => showModalBottomSheet<PhoneCountry>(
      context: context,
      useSafeArea: true,
      isScrollControlled: true,
      builder: (_) => _CountrySheet(current: current),
    );

class _CountrySheet extends StatefulWidget {
  const _CountrySheet({required this.current});
  final PhoneCountry current;

  @override
  State<_CountrySheet> createState() => _CountrySheetState();
}

class _CountrySheetState extends State<_CountrySheet> {
  final _search = TextEditingController();

  @override
  void dispose() {
    _search.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final mq = MediaQuery.of(context);
    final found = [for (final c in kPhoneCountries) if (c.matches(_search.text)) c];
    return Padding(
      padding: EdgeInsets.only(bottom: mq.viewInsets.bottom),
      child: SizedBox(
        height: mq.size.height * .8,
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          const SizedBox(height: 10),
          Center(child: Container(width: 40, height: 4, decoration: BoxDecoration(color: t.line, borderRadius: BorderRadius.circular(2)))),
          Padding(
            padding: const EdgeInsets.fromLTRB(20, 14, 20, 12),
            child: Semantics(header: true, child: Text(context.t('mobile.phoneStep.country'), style: ts(18, weight: 700, color: t.ink))),
          ),
          Padding(
            padding: const EdgeInsets.fromLTRB(20, 0, 20, 8),
            child: AppField(key: const ValueKey('country-search'), controller: _search, hint: context.t('mobile.search'), sunk: true, onChanged: (_) => setState(() {})),
          ),
          Expanded(
            child: ListView.builder(
              padding: EdgeInsets.only(bottom: mq.padding.bottom + 8),
              itemCount: found.length,
              itemBuilder: (context, i) {
                final c = found[i];
                return Tap(
                  onTap: () => Navigator.of(context).pop(c),
                  padding: const EdgeInsets.symmetric(horizontal: 20, vertical: 12),
                  child: Row(children: [
                    SizedBox(width: 34, child: Text(c.iso, style: ts(13, weight: 600, color: t.muted, mono: true))),
                    Expanded(
                      child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                        Text(c.label, style: ts(15, weight: 550, color: t.ink)),
                        if (c.native != null) Text(c.name, style: ts(12.5, color: t.muted)),
                      ]),
                    ),
                    const SizedBox(width: 12),
                    Text('+${c.dial}', textDirection: TextDirection.ltr, style: ts(14, color: t.muted, mono: true)),
                    SizedBox(width: 26, child: c.iso == widget.current.iso ? Align(alignment: AlignmentDirectional.centerEnd, child: AppIcon('check', size: 16, color: t.accentText)) : null),
                  ]),
                );
              },
            ),
          ),
        ]),
      ),
    );
  }
}
