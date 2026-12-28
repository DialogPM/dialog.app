// "Protection under pressure" (chat-core guard.rs): the emergency password, the deletion after
// wrong passwords and, for a hidden account, when it closes by itself. The settings never show
// whether an emergency password is set: whoever holds the open app must not learn it here.
// Same as the desktop app (app/src/features/settings/GuardSection.tsx).

import 'package:flutter/material.dart';

import '../../app/globals.dart';
import '../../core/backend.dart' show parseError;
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../services/security.dart';
import '../../state/actions.dart';
import '../../state/hidden_close.dart';
import '../../theme/app_theme.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/ui.dart';

String _passwordError(Object e) => parseError(e).code == 'invalid_password' ? tr('lock.wrongPassword') : errorText(e);

/// One choice of a dialog: a radio dot, its label and an optional hint.
Widget _radio(BuildContext ctx, bool on, VoidCallback tap, String label, [String? hint]) {
  final t = ctx.tk;
  return Tap(
    onTap: tap,
    radius: BorderRadius.circular(10),
    padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 10),
    child: Row(
      children: [
        RadioDot(on: on),
        const SizedBox(width: 12),
        Expanded(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(label, style: ts(14.5, weight: 550, color: t.ink)),
              if (hint != null) Text(hint, style: ts(12.5, color: t.muted)),
            ],
          ),
        ),
      ],
    ),
  );
}

Future<void> _emergencyDialog(BuildContext context) async {
  final pw = TextEditingController();
  final duress = TextEditingController();
  final repeat = TextEditingController();
  final release = holdSensitiveScreen();
  try {
    await showAppDialog<void>(
      context,
      title: context.t('guard.duress'),
      builder: (ctx) {
        String? error;
        String? duressError;
        var busy = false;
        return StatefulBuilder(
          builder: (ctx, setState) {
            Future<void> save() async {
              setState(() {
                error = null;
                duressError = null;
              });
              final problem = duress.text.length < 4
                  ? 'guard.duressShort'
                  : duress.text != repeat.text
                  ? 'guard.duressMismatch'
                  : duress.text == pw.text
                  ? 'guard.duressSame'
                  : null;
              if (problem != null) {
                setState(() => duressError = tr(problem));
                return;
              }
              setState(() => busy = true);
              try {
                await backend.guardSetDuress(password: pw.text, duress: duress.text);
                if (ctx.mounted) Navigator.of(ctx).pop();
                notifyOk(tr('guard.duressSaved'));
              } catch (e) {
                setState(() {
                  if (parseError(e).code == 'invalid_input') {
                    duressError = tr('guard.duressSame');
                  } else {
                    error = _passwordError(e);
                  }
                });
              } finally {
                if (ctx.mounted) setState(() => busy = false);
              }
            }

            Future<void> remove() async {
              setState(() {
                error = null;
                busy = true;
              });
              try {
                await backend.guardClearDuress(pw.text);
                if (ctx.mounted) Navigator.of(ctx).pop();
                notifyOk(tr('guard.duressRemoved'));
              } catch (e) {
                setState(() => error = _passwordError(e));
              } finally {
                if (ctx.mounted) setState(() => busy = false);
              }
            }

            return Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                Text(ctx.t('guard.duressLead'), style: ts(13.5, color: ctx.tk.muted, height: 1.45)),
                const SizedBox(height: 14),
                AppField(
                  controller: pw,
                  label: ctx.t('guard.accountPassword'),
                  password: true,
                  autofocus: true,
                  error: error,
                  onChanged: (_) => setState(() {}),
                ),
                const SizedBox(height: 10),
                AppField(controller: duress, label: ctx.t('guard.duressNew'), password: true, onChanged: (_) => setState(() {})),
                const SizedBox(height: 10),
                AppField(controller: repeat, label: ctx.t('guard.duressRepeat'), password: true, error: duressError, onChanged: (_) => setState(() {})),
                const SizedBox(height: 18),
                DialogActions(
                  children: [
                    Btn(
                      label: ctx.t('guard.duressRemove'),
                      kind: BtnKind.secondary,
                      height: 42,
                      expand: false,
                      onPressed: pw.text.isEmpty || busy ? null : remove,
                    ),
                    Btn(label: ctx.t('common.save'), height: 42, expand: false, busy: busy, onPressed: pw.text.isEmpty || duress.text.isEmpty ? null : save),
                  ],
                ),
              ],
            );
          },
        );
      },
    );
  } finally {
    await release();
  }
}

/// What the emergency password deletes from the account that stays open. Changing it needs
/// the account password; nothing here shows whether an emergency password is set.
Future<GuardSettings?> _duressScopeDialog(BuildContext context, GuardSettings current) async {
  final pw = TextEditingController();
  final release = holdSensitiveScreen();
  try {
    return await showAppDialog<GuardSettings>(
      context,
      title: context.t('guard.duressWhat'),
      builder: (ctx) {
        var all = current.duressAll;
        String? error;
        var busy = false;
        return StatefulBuilder(
          builder: (ctx, setState) {
            final t = ctx.tk;
            Future<void> submit() async {
              setState(() {
                busy = true;
                error = null;
              });
              try {
                final g = await backend.guardSetDuressAll(password: pw.text, all: all);
                if (ctx.mounted) Navigator.of(ctx).pop(g);
                notifyOk(tr('common.saved'));
              } catch (e) {
                setState(() => error = _passwordError(e));
              } finally {
                if (ctx.mounted) setState(() => busy = false);
              }
            }

            return Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                Text(ctx.t('guard.duressWhatLead'), style: ts(13.5, color: t.muted, height: 1.45)),
                const SizedBox(height: 8),
                _radio(ctx, !all, () => setState(() => all = false), ctx.t('guard.duressSome')),
                _radio(ctx, all, () => setState(() => all = true), ctx.t('guard.duressEverything'), ctx.t('guard.duressEverythingHint')),
                const SizedBox(height: 10),
                AppField(controller: pw, label: ctx.t('guard.accountPassword'), password: true, error: error, onChanged: (_) => setState(() {})),
                const SizedBox(height: 18),
                DialogActions(
                  children: [
                    Btn(label: ctx.t('common.cancel'), kind: BtnKind.secondary, height: 42, expand: false, onPressed: () => Navigator.of(ctx).pop()),
                    Btn(
                      label: ctx.t('common.save'),
                      kind: all ? BtnKind.danger : BtnKind.primary,
                      height: 42,
                      expand: false,
                      busy: busy,
                      onPressed: pw.text.isEmpty ? null : submit,
                    ),
                  ],
                ),
              ],
            );
          },
        );
      },
    );
  } finally {
    await release();
  }
}

Future<GuardSettings?> _attemptsDialog(BuildContext context, GuardSettings current) async {
  final pw = TextEditingController();
  final release = holdSensitiveScreen();
  try {
    return await showAppDialog<GuardSettings>(
      context,
      title: context.t('guard.attempts'),
      builder: (ctx) {
        var max = current.maxAttempts;
        var wipe = current.wipe;
        String? error;
        var busy = false;
        return StatefulBuilder(
          builder: (ctx, setState) {
            final t = ctx.tk;
            Future<void> submit() async {
              setState(() {
                busy = true;
                error = null;
              });
              try {
                final g = await backend.guardSetAttempts(password: pw.text, maxAttempts: max, wipe: wipe);
                if (ctx.mounted) Navigator.of(ctx).pop(g);
                notifyOk(tr('common.saved'));
              } catch (e) {
                setState(() => error = _passwordError(e));
              } finally {
                if (ctx.mounted) setState(() => busy = false);
              }
            }

            Widget radio(bool on, VoidCallback tap, String label, [String? hint]) => _radio(ctx, on, tap, label, hint);

            return Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                Text(ctx.t('guard.attemptsLead'), style: ts(13.5, color: t.muted, height: 1.45)),
                const SizedBox(height: 8),
                for (final n in current.options)
                  radio(max == n, () => setState(() => max = n), n == 0 ? ctx.t('guard.attemptsOff') : ctx.t('guard.attemptsN', count: n)),
                if (max > 0) ...[
                  const SizedBox(height: 8),
                  Text(ctx.t('guard.attemptsWhat'), style: ts(13, weight: 600, color: t.muted)),
                  radio(wipe == 'hidden', () => setState(() => wipe = 'hidden'), ctx.t('guard.scopeHidden'), ctx.t('guard.scopeHiddenHint')),
                  radio(wipe == 'all', () => setState(() => wipe = 'all'), ctx.t('guard.scopeAll'), ctx.t('guard.scopeAllHint')),
                ],
                const SizedBox(height: 10),
                AppField(controller: pw, label: ctx.t('guard.accountPassword'), password: true, error: error, onChanged: (_) => setState(() {})),
                const SizedBox(height: 18),
                DialogActions(
                  children: [
                    Btn(label: ctx.t('common.cancel'), kind: BtnKind.secondary, height: 42, expand: false, onPressed: () => Navigator.of(ctx).pop()),
                    Btn(
                      label: ctx.t('common.save'),
                      kind: max > 0 && wipe == 'all' ? BtnKind.danger : BtnKind.primary,
                      height: 42,
                      expand: false,
                      busy: busy,
                      onPressed: pw.text.isEmpty ? null : submit,
                    ),
                  ],
                ),
              ],
            );
          },
        );
      },
    );
  } finally {
    await release();
  }
}

Future<void> _chooseHiddenClose(BuildContext context, HiddenCloseState s) async {
  final v = await showOptions(
    context,
    title: context.t('guard.hiddenClose'),
    description: '${context.t('guard.hiddenCloseHint')} ${context.t('guard.hc.lockHint')}',
    initial: s.policy,
    options: [for (final p in s.options) (p, context.t('guard.hc.$p'))],
  );
  if (v == null) return;
  await attempt(() => setHiddenClosePolicy(v));
}

/// The "Protection under pressure" card of the privacy settings.
class GuardCard extends StatefulWidget {
  const GuardCard({super.key});

  @override
  State<GuardCard> createState() => _GuardCardState();
}

class _GuardCardState extends State<GuardCard> {
  GuardSettings? _guard;

  @override
  void initState() {
    super.initState();
    backend
        .guardGet()
        .then((g) {
          if (mounted) setState(() => _guard = g);
        })
        .catchError((Object e) => debugPrint('guard: $e'));
  }

  @override
  Widget build(BuildContext context) {
    final g = _guard;
    if (g == null) return const SizedBox.shrink();
    final attemptsSub = g.maxAttempts == 0
        ? context.t('guard.attemptsOff')
        : '${context.t('guard.attemptsN', count: g.maxAttempts)} · ${context.t(g.wipe == 'all' ? 'guard.scopeAll' : 'guard.scopeHidden')}';
    return ValueListenableBuilder<HiddenCloseState>(
      valueListenable: hiddenClose,
      builder: (context, hc, _) => Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Padding(padding: const EdgeInsets.only(left: 4, bottom: 8), child: Eyebrow(context.t('guard.title'))),
          ListCard(
            children: [
              ListRow(title: context.t('guard.duress'), sub: context.t('guard.duressHint'), onTap: () => _emergencyDialog(context)),
              ListRow(
                key: const ValueKey('guard-duress-what'),
                title: context.t('guard.duressWhat'),
                sub: context.t(g.duressAll ? 'guard.duressEverything' : 'guard.duressSome'),
                onTap: () async {
                  final saved = await _duressScopeDialog(context, g);
                  if (saved != null && mounted) setState(() => _guard = saved);
                },
              ),
              ListRow(
                title: context.t('guard.attempts'),
                sub: attemptsSub,
                onTap: () async {
                  final saved = await _attemptsDialog(context, g);
                  if (saved != null && mounted) setState(() => _guard = saved);
                },
              ),
              if (hc.hidden)
                ListRow(title: context.t('guard.hiddenClose'), sub: context.t('guard.hc.${hc.policy}'), onTap: () => _chooseHiddenClose(context, hc)),
            ],
          ),
        ],
      ),
    );
  }
}
