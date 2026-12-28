// Settings → Privacy → Calls → Auto-answer (Android only; state/auto_answer.dart). Deliberately
// plain and out of the way: one row at the end of the calls settings opens this page, and
// nothing else in the app points to it.
//
// Changes are made on a draft and saved together with the account password (the core asks for
// it on every change, also to turn the setting off). The list of chosen accounts is sent only
// when it was changed here: sent again, a suspended account (its key changed since it was
// chosen) would be confirmed with its new key, which only the user may decide ("Add again").

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../app/globals.dart';
import '../../core/backend.dart';
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../services/auto_answer_service.dart';
import '../../services/battery.dart';
import '../../services/notifications.dart';
import '../../state/actions.dart';
import '../../state/auto_answer.dart';
import '../../state/store.dart';
import '../../theme/app_theme.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/toast.dart';
import '../../widgets/ui.dart';
import '../chats/contact_picker.dart';

/// A listed account in the draft. [confirm]: a suspended one the user chose to add again.
typedef AutoAnswerEntry = ({String accountId, bool suspended, bool confirm});

/// The accounts to send for [entries]: suspended entries the user did not add again are left
/// out (sending them would confirm their new key).
List<String> autoAnswerAccountsToSend(List<AutoAnswerEntry> entries) =>
    [for (final e in entries) if (!e.suspended || e.confirm) e.accountId];

/// The account id named in a core `not_found` message (`no identity key known yet for <id>: ...`).
String? autoAnswerAccountOfError(String message, Iterable<String> ids) {
  for (final id in ids) {
    if (message.contains(id)) return id;
  }
  return null;
}

/// What Android lets the app do for auto-answer, as read from the system (re-read each time the
/// page comes back). [overlayRestricted]: "display over other apps" is greyed out as a
/// restricted setting (Android 15+, app installed from a file).
typedef AutoAnswerAccess = ({bool overlay, bool fullScreen, bool overlayRestricted});

/// A system permission auto-answer cannot work without.
enum AutoAnswerNeed { overlay, fullScreen }

/// What the top of the page shows.
enum AutoAnswerBanner {
  /// Off (or not read yet): nothing.
  none,

  /// On, and everything Android must allow is allowed.
  ready,

  /// On, but calls will only ring until the missing permissions are allowed.
  blocked,
}

/// The permissions still missing, in the order the page lists them.
List<AutoAnswerNeed> autoAnswerMissing(AutoAnswerAccess a) => [
      if (!a.overlay) AutoAnswerNeed.overlay,
      if (!a.fullScreen) AutoAnswerNeed.fullScreen,
    ];

/// The banner for the setting being [on] (the saved setting or the switch just turned on), with
/// [access] as last read ([access] null: not read yet, so nothing is claimed either way).
AutoAnswerBanner autoAnswerBanner({required bool on, required AutoAnswerAccess? access}) {
  if (!on || access == null) return AutoAnswerBanner.none;
  return autoAnswerMissing(access).isEmpty ? AutoAnswerBanner.ready : AutoAnswerBanner.blocked;
}

/// Whether to explain how to lift the restricted-setting block: only while the overlay permission
/// is missing and Android blocks its switch.
bool autoAnswerShowRestrictedSteps(AutoAnswerAccess a) => !a.overlay && a.overlayRestricted;

class AutoAnswerPage extends ConsumerStatefulWidget {
  const AutoAnswerPage({super.key});

  @override
  ConsumerState<AutoAnswerPage> createState() => _AutoAnswerPageState();
}

class _AutoAnswerPageState extends ConsumerState<AutoAnswerPage> with WidgetsBindingObserver {
  late AutoAnswerSettings _saved;
  late bool _enabled;
  late AutoAnswerWho _who;
  late bool _video;
  late List<AutoAnswerEntry> _accounts;
  bool _accountsChanged = false;
  bool _busy = false;
  /// What Android allows, read when the page opens and each time it comes back (the user may
  /// have changed it in the system settings). Null until first read. Without "display over other
  /// apps" a call is not brought to the front while the phone is in use; without full-screen
  /// notifications (Android 14+) not while it is locked: in both cases it only rings.
  AutoAnswerAccess? _access;

  @override
  void initState() {
    super.initState();
    _reset(autoAnswerSettings.value);
    autoAnswerSettings.addListener(_onSaved);
    WidgetsBinding.instance.addObserver(this);
    unawaited(_checkAccess());
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    autoAnswerSettings.removeListener(_onSaved);
    super.dispose();
  }

  // Back from the system settings: the permission may have changed there.
  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (state == AppLifecycleState.resumed) unawaited(_checkAccess());
  }

  Future<void> _checkAccess() async {
    if (!AutoAnswerService.supported) return;
    final AutoAnswerAccess a = (
      overlay: await AutoAnswerService.overlayAllowed(),
      fullScreen: await AutoAnswerService.fullScreenAllowed(),
      overlayRestricted: await AutoAnswerService.overlayRestricted(),
    );
    if (mounted && a != _access) setState(() => _access = a);
  }

  void _reset(AutoAnswerSettings s) {
    _saved = s;
    _enabled = s.enabled;
    _who = s.who;
    _video = s.video;
    _accounts = [for (final a in s.accounts) (accountId: a.accountId, suspended: a.suspended, confirm: false)];
    _accountsChanged = false;
  }

  /// Saved here or loaded after the page opened: the draft starts again from it.
  void _onSaved() {
    if (mounted) setState(() => _reset(autoAnswerSettings.value));
  }

  bool get _dirty =>
      _enabled != _saved.enabled || _who != _saved.who || _video != _saved.video || _accountsChanged;

  String _name(Map<String, Contact> people, String id) {
    final name = people[id]?.displayName ?? '';
    return name.isNotEmpty ? name : (id.length > 8 ? '${id.substring(0, 8)}…' : id);
  }

  Future<void> _addAccounts() async {
    final me = appData.details?.account.accountId ?? appData.appState?.account?.accountId;
    final picked = await Navigator.of(context).push<List<String>>(MaterialPageRoute(
      builder: (_) => _PickAccountsPage(exclude: [?me, for (final e in _accounts) e.accountId], room: AutoAnswerSettings.maxAccounts - _accounts.length),
    ));
    if (picked == null || picked.isEmpty || !mounted) return;
    setState(() {
      _accounts = [..._accounts, for (final id in picked) (accountId: id, suspended: false, confirm: false)];
      _accountsChanged = true;
    });
  }

  void _remove(String id) => setState(() {
        _accounts = _accounts.where((e) => e.accountId != id).toList();
        _accountsChanged = true;
      });

  void _addAgain(String id) => setState(() {
        _accounts = [for (final e in _accounts) e.accountId == id ? (accountId: id, suspended: true, confirm: true) : e];
        _accountsChanged = true;
      });

  /// Turning auto-answer on (or the camera): the microphone, the camera and notifications are
  /// asked first. False when one was refused.
  Future<bool> _permissions() async {
    final wantsOn = _enabled && (!_saved.enabled || (_video && !_saved.video));
    if (!wantsOn || !AutoAnswerService.supported) return true;
    final media = await AutoAnswerService.requestPermissions(video: _video);
    final notes = await Notifications.instance.requestPermission();
    if (media && notes) return true;
    showToast(tr('mobile.autoAnswer.permissions'), error: true);
    return false;
  }

  Future<void> _save() async {
    if (_busy || !_dirty) return;
    if (_accounts.length > AutoAnswerSettings.maxAccounts) {
      showToast(tr('autoAnswer.accountsLimit'), error: true);
      return;
    }
    setState(() => _busy = true);
    try {
      if (!await _permissions() || !mounted) return;
      final turnedOn = _enabled && !_saved.enabled;
      final saved = await _askPasswordAndSave();
      if (!saved || !mounted) return;
      notifyOk(tr('common.saved'));
      // What is still missing shows at the top of the page (_permissionsBanner), with a button
      // per permission, rather than in dialogs that are gone once dismissed.
      await _checkAccess();
      if (turnedOn) await _batteryHint();
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  /// Android may stop the app in the background to save battery, which would end auto-answer.
  /// The plain settings screen is opened, not the direct request.
  Future<void> _batteryHint() async {
    if (!AutoAnswerService.supported || await BatteryOptimization.isExempt() || !mounted) return;
    final ok = await showConfirm(
      context,
      title: tr('mobile.battery.row'),
      body: tr('mobile.autoAnswer.battery'),
      confirmLabel: tr('common.continue'),
      danger: false,
    );
    if (ok) await AutoAnswerService.openBatterySettings();
  }

  /// The password dialog; saves the changed fields. True when saved.
  Future<bool> _askPasswordAndSave() async {
    final pw = TextEditingController();
    final names = withChatPeers(appData.contacts, appData.conversations.values);
    final ids = _accounts.map((e) => e.accountId).toList();
    final ok = await showAppDialog<bool>(context, title: context.t('autoAnswer.title'), builder: (ctx) {
      String? error;
      var busy = false;
      return StatefulBuilder(builder: (ctx, setState) {
        Future<void> submit() async {
          if (pw.text.isEmpty || busy) return;
          setState(() {
            busy = true;
            error = null;
          });
          try {
            await saveAutoAnswer(
              password: pw.text,
              enabled: _enabled != _saved.enabled ? _enabled : null,
              who: _who != _saved.who ? _who : null,
              video: _video != _saved.video ? _video : null,
              accounts: _accountsChanged ? autoAnswerAccountsToSend(_accounts) : null,
            );
            if (ctx.mounted) Navigator.of(ctx).pop(true);
          } catch (e) {
            final err = parseError(e);
            setState(() {
              switch (err.code) {
                case 'invalid_password':
                  error = tr('lock.wrongPassword');
                case 'not_found':
                  final id = autoAnswerAccountOfError(err.message, ids);
                  // Says which person, when the core's message names one.
                  error = id == null ? tr('autoAnswer.noKey') : '${_name(names, id)}: ${tr('autoAnswer.noKey')}';
                case 'invalid_input' when ids.length > AutoAnswerSettings.maxAccounts:
                  error = tr('autoAnswer.accountsLimit');
                default:
                  error = errorText(e);
              }
            });
          } finally {
            if (ctx.mounted) setState(() => busy = false);
          }
        }

        return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Text(ctx.t('autoAnswer.passwordPrompt'), style: ts(13.5, color: ctx.tk.muted, height: 1.45)),
          const SizedBox(height: 14),
          AppField(
            controller: pw,
            label: ctx.t('password.label'),
            password: true,
            autofocus: true,
            error: error,
            onChanged: (_) => setState(() {}),
            onSubmitted: (_) => submit(),
          ),
          const SizedBox(height: 18),
          DialogActions(children: [
            Btn(label: ctx.t('common.cancel'), kind: BtnKind.secondary, height: 42, expand: false, onPressed: () => Navigator.of(ctx).pop(false)),
            Btn(label: ctx.t('common.save'), height: 42, expand: false, busy: busy, onPressed: pw.text.isEmpty ? null : submit),
          ]),
        ]);
      });
    });
    pw.dispose();
    return ok == true;
  }

  /// The state at the top of the page: ready, or blocked with what is missing and a button per
  /// permission that opens its system page.
  Widget _permissionsBanner(BuildContext context, AutoAnswerBanner banner, AutoAnswerAccess access) {
    final t = context.tk;
    if (banner == AutoAnswerBanner.ready) {
      return Container(
        padding: const EdgeInsets.all(14),
        decoration: BoxDecoration(color: t.accentSoft, borderRadius: BorderRadius.circular(14)),
        child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
          AppIcon('okcircle', size: 20, color: t.accent),
          const SizedBox(width: 10),
          Expanded(child: Text(context.t('mobile.autoAnswer.ready'), style: ts(13.5, weight: 600, color: t.ink, height: 1.45))),
        ]),
      );
    }
    Widget need(String title, String text, VoidCallback onAllow, {Widget? extra}) => Padding(
          padding: const EdgeInsets.only(top: 12),
          child: Container(
            padding: const EdgeInsets.all(12),
            decoration: BoxDecoration(color: t.pane, borderRadius: BorderRadius.circular(12), border: Border.all(color: t.line)),
            child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
              Text(title, style: ts(14, weight: 700, color: t.ink)),
              const SizedBox(height: 4),
              Text(text, style: ts(12.5, color: t.muted, height: 1.45)),
              ?extra,
              const SizedBox(height: 10),
              Align(
                alignment: AlignmentDirectional.centerStart,
                child: Btn(label: context.t('mobile.autoAnswer.allow'), height: 40, expand: false, onPressed: onAllow),
              ),
            ]),
          ),
        );
    return Container(
      padding: const EdgeInsets.all(14),
      decoration: BoxDecoration(
        color: t.danger.withValues(alpha: 0.08),
        borderRadius: BorderRadius.circular(14),
        border: Border.all(color: t.danger.withValues(alpha: 0.55), width: 1.5),
      ),
      child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
          AppIcon('alert', size: 22, color: t.danger),
          const SizedBox(width: 10),
          Expanded(child: Text(context.t('mobile.autoAnswer.blockedTitle'), style: ts(15.5, weight: 700, color: t.danger, height: 1.3))),
        ]),
        const SizedBox(height: 6),
        Text(context.t('mobile.autoAnswer.blockedBody'), style: ts(13, color: t.ink, height: 1.45)),
        for (final n in autoAnswerMissing(access))
          switch (n) {
            AutoAnswerNeed.overlay => need(
                context.t('mobile.autoAnswer.overlayTitle'),
                context.t('mobile.autoAnswer.overlayText'),
                () => unawaited(AutoAnswerService.openOverlaySettings()),
                // Android greys this switch out for an app installed from a file: the steps to
                // unblock it, with the page where that is done.
                extra: autoAnswerShowRestrictedSteps(access)
                    ? Padding(
                        padding: const EdgeInsets.only(top: 10),
                        child: Container(
                          padding: const EdgeInsets.all(10),
                          decoration: BoxDecoration(color: t.sunk, borderRadius: BorderRadius.circular(10)),
                          child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                            Text(context.t('mobile.autoAnswer.restricted'), style: ts(12.5, color: t.ink, height: 1.5)),
                            const SizedBox(height: 8),
                            Align(
                              alignment: AlignmentDirectional.centerStart,
                              child: Btn(
                                label: context.t('mobile.autoAnswer.openAppInfo'),
                                kind: BtnKind.secondary,
                                height: 38,
                                expand: false,
                                onPressed: () => unawaited(AutoAnswerService.openAppInfo()),
                              ),
                            ),
                          ]),
                        ),
                      )
                    : null,
              ),
            AutoAnswerNeed.fullScreen => need(
                context.t('mobile.autoAnswer.fullScreenTitle'),
                context.t('mobile.autoAnswer.fullScreenText'),
                () => unawaited(AutoAnswerService.openFullScreenSettings()),
              ),
          },
      ]),
    );
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final saved = ref.watch(storeProvider.select((s) => s.contacts));
    final convs = ref.watch(storeProvider.select((s) => s.conversations));
    final people = withChatPeers(saved, convs.values);
    Widget radio(AutoAnswerWho v, String label, {String? sub}) => Tap(
          onTap: _who == v ? null : () => setState(() => _who = v),
          padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 14),
          child: Row(children: [
            Expanded(
              child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                Text(label, style: ts(14.5, weight: 600, color: t.ink)),
                if (sub != null) ...[const SizedBox(height: 3), Text(sub, style: ts(12.5, color: t.muted, height: 1.4))],
              ]),
            ),
            const SizedBox(width: 12),
            RadioDot(on: _who == v),
          ]),
        );
    final full = _accounts.length >= AutoAnswerSettings.maxAccounts;
    final banner = autoAnswerBanner(on: _enabled || _saved.enabled, access: _access);
    return PaneScaffold(
      header: PaneHeader(title: context.t('autoAnswer.title')),
      body: ListView(padding: const EdgeInsets.fromLTRB(18, 20, 18, 28), children: [
        Center(
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 620),
            child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
              // First thing on the page: whether auto-answer can work at all on this phone.
              if (banner != AutoAnswerBanner.none) ...[
                _permissionsBanner(context, banner, _access!),
                const SizedBox(height: 16),
              ],
              Text(context.t('autoAnswer.hint'), style: ts(13, color: t.muted, height: 1.5)),
              const SizedBox(height: 16),
              ListCard(children: [
                ToggleRow(
                  padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 15),
                  label: context.t('autoAnswer.enable'),
                  // On but unable to work: the switch says so too, so it never reads as simply
                  // "on and working".
                  sub: banner == AutoAnswerBanner.blocked ? context.t('mobile.autoAnswer.notWorking') : null,
                  on: _enabled,
                  onToggle: () => setState(() => _enabled = !_enabled),
                ),
              ]),
              const SizedBox(height: 16),
              // Greyed while off: it only matters once auto-answer is on (still editable).
              Opacity(
                opacity: _enabled ? 1 : 0.5,
                child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                  Padding(padding: const EdgeInsets.only(left: 4, bottom: 8), child: Eyebrow(context.t('autoAnswer.who'))),
                  ListCard(children: [
                    radio(AutoAnswerWho.listed, context.t('autoAnswer.whoListed')),
                    radio(AutoAnswerWho.contacts, context.t('autoAnswer.whoContacts')),
                    radio(AutoAnswerWho.anyone, context.t('autoAnswer.whoAnyone'), sub: context.t('autoAnswer.whoAnyoneHint')),
                  ]),
                  if (_who == AutoAnswerWho.listed) ...[
                    const SizedBox(height: 16),
                    Padding(padding: const EdgeInsets.only(left: 4, bottom: 8), child: Eyebrow(context.t('autoAnswer.accounts'))),
                    ListCard(children: [
                      for (final e in _accounts)
                        ContactRow(
                          c: people[e.accountId] ??
                              Contact(accountId: e.accountId, number: '', displayName: _name(people, e.accountId), blocked: false, verified: false),
                          avatarSize: 36,
                          trailing: Row(mainAxisSize: MainAxisSize.min, children: [
                            if (e.suspended && !e.confirm) ...[
                              Btn(label: context.t('autoAnswer.addAgain'), kind: BtnKind.secondary, height: 32, expand: false, onPressed: () => _addAgain(e.accountId)),
                              const SizedBox(width: 6),
                            ],
                            IconBtn('x', size: 34, iconSize: 16, tooltip: context.t('common.remove'), onPressed: () => _remove(e.accountId)),
                          ]),
                        ),
                      for (final e in _accounts.where((e) => e.suspended && !e.confirm))
                        Padding(
                          padding: const EdgeInsets.fromLTRB(16, 4, 16, 10),
                          child: Row(children: [
                            AppIcon('alert', size: 15, color: t.muted),
                            const SizedBox(width: 8),
                            Expanded(
                              child: Text('${_name(people, e.accountId)}: ${context.t('autoAnswer.suspended')}',
                                  style: ts(12.5, color: t.muted, height: 1.4)),
                            ),
                          ]),
                        ),
                      ListRow(
                        icon: 'plus',
                        title: context.t('autoAnswer.addAccount'),
                        chevron: false,
                        onTap: full ? () => showToast(tr('autoAnswer.accountsLimit')) : _addAccounts,
                      ),
                    ]),
                    Padding(padding: const EdgeInsets.fromLTRB(4, 8, 4, 0), child: Text(context.t('autoAnswer.accountsLimit'), style: ts(12.5, color: t.muted, height: 1.5))),
                  ],
                  const SizedBox(height: 16),
                  ListCard(children: [
                    ToggleRow(
                      padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 15),
                      label: context.t('autoAnswer.video'),
                      sub: context.t('autoAnswer.videoHint'),
                      on: _video,
                      onToggle: () => setState(() => _video = !_video),
                    ),
                  ]),
                ]),
              ),
            ]),
          ),
        ),
      ]),
      bottom: Container(
        padding: EdgeInsets.fromLTRB(16, 12, 16, 12 + MediaQuery.of(context).padding.bottom),
        decoration: BoxDecoration(color: t.pane, border: Border(top: BorderSide(color: t.line))),
        child: Btn(label: context.t('common.save'), height: 48, busy: _busy, onPressed: _dirty ? () => unawaited(_save()) : null),
      ),
    );
  }
}

/// Picks people for the list (contacts and people from direct chats), at most [room] more.
class _PickAccountsPage extends StatefulWidget {
  const _PickAccountsPage({required this.exclude, required this.room});
  final List<String> exclude;
  final int room;

  @override
  State<_PickAccountsPage> createState() => _PickAccountsPageState();
}

class _PickAccountsPageState extends State<_PickAccountsPage> {
  List<String> _selected = [];

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final over = _selected.length > widget.room;
    return PaneScaffold(
      header: PaneHeader(title: context.t('autoAnswer.addAccount'), backIcon: 'x'),
      body: ContactPicker(
        selected: _selected,
        exclude: widget.exclude,
        includeChats: true,
        onChanged: (v) {
          if (v.length > widget.room && v.length > _selected.length) showToast(tr('autoAnswer.accountsLimit'));
          setState(() => _selected = v.length > widget.room ? v.take(widget.room).toList() : v);
        },
      ),
      bottom: Container(
        padding: EdgeInsets.fromLTRB(16, 12, 16, 12 + MediaQuery.of(context).padding.bottom),
        decoration: BoxDecoration(color: t.pane, border: Border(top: BorderSide(color: t.line))),
        child: Btn(
          label: '${context.t('common.add')}${_selected.isEmpty ? '' : ' (${_selected.length})'}',
          icon: 'plus',
          height: 48,
          onPressed: _selected.isEmpty || over ? null : () => Navigator.of(context).pop(_selected),
        ),
      ),
    );
  }
}
