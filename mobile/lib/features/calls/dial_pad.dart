// The dial pad of "Start a call" (calls_page.dart, StartCallPage; port of
// app/src/features/calls/DialPad.tsx): an account number is dialed with the keys or pasted (a long
// press on the number), and once its 16 digits are there it is looked up with the same directory
// lookup as the chat list search (backend.findAccount), so dialing reveals no more than searching
// for the number. A call goes only to an account that was found, and never to ourselves or to
// someone we blocked.

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../app/globals.dart';
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../state/store.dart';
import '../../theme/app_theme.dart';
import '../../util/dial_pad.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/official_badge.dart';
import '../../widgets/ui.dart';

/// Where the lookup of the dialed number is.
enum _Lookup { none, loading, found, notFound, error }

class DialPad extends ConsumerStatefulWidget {
  const DialPad({super.key, required this.onCall, this.lookupDelay = const Duration(milliseconds: 400)});

  /// Opens the direct chat with the account and starts the call in it.
  final Future<void> Function(String accountId, bool video) onCall;

  /// Typing pauses this long before a complete number is looked up.
  final Duration lookupDelay;

  @override
  ConsumerState<DialPad> createState() => _DialPadState();
}

class _DialPadState extends ConsumerState<DialPad> {
  String _digits = '';
  _Lookup _state = _Lookup.none;
  FoundAccount? _found;
  Timer? _debounce;
  bool _busy = false;

  @override
  void dispose() {
    _debounce?.cancel();
    super.dispose();
  }

  void _set(String digits) {
    if (digits == _digits) return;
    setState(() {
      _digits = digits;
      _found = null;
      // Only a whole number that can exist is looked up, never a part of one: the lookup
      // budget is spent once per number dialed.
      _state = canExist(digits) ? _Lookup.loading : isCompleteNumber(digits) ? _Lookup.notFound : _Lookup.none;
    });
    _debounce?.cancel();
    if (_state != _Lookup.loading) return;
    _debounce = Timer(widget.lookupDelay, () async {
      final asked = digits;
      try {
        final f = await backend.findAccount(asked);
        if (!mounted || _digits != asked) return;
        setState(() {
          _found = f;
          _state = f == null ? _Lookup.notFound : _Lookup.found;
        });
      } catch (_) {
        if (mounted && _digits == asked) setState(() => _state = _Lookup.error);
      }
    });
  }

  void _press(String d) {
    unawaited(HapticFeedback.selectionClick());
    _set(pressDigit(_digits, d));
  }

  void _back() {
    if (_digits.isEmpty) return;
    unawaited(HapticFeedback.selectionClick());
    _set(_digits.substring(0, _digits.length - 1));
  }

  void _clear() {
    if (_digits.isEmpty) return;
    unawaited(HapticFeedback.mediumImpact());
    _set('');
  }

  Future<void> _paste() async {
    final data = await Clipboard.getData(Clipboard.kTextPlain);
    final next = pasteNumber(_digits, data?.text ?? '');
    if (next == null || !mounted) return;
    unawaited(HapticFeedback.selectionClick());
    _set(next);
  }

  Future<void> _call(bool video, bool blocked) async {
    final f = _found;
    if (f == null || f.isMe || blocked || _busy) return;
    setState(() => _busy = true);
    try {
      await widget.onCall(f.accountId, video);
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final found = _state == _Lookup.found ? _found : null;
    final blocked = ref.watch(storeProvider.select((s) => found != null && (s.contacts[found.accountId]?.blocked ?? false)));
    final myName = ref.watch(storeProvider.select((s) => s.profile?.name));
    final callable = found != null && !found.isMe && !blocked && !_busy;

    // The keys get smaller on short screens, so the call buttons stay in view.
    return LayoutBuilder(builder: (context, box) {
      final key = box.maxHeight.isFinite && box.maxHeight < 600 ? 60.0 : 72.0;
      final gapX = key * .4;
      final gapY = key * .18;
      Widget row(List<Widget> cells) => Row(mainAxisSize: MainAxisSize.min, children: [
            for (var i = 0; i < cells.length; i++) ...[if (i > 0) SizedBox(width: gapX), SizedBox.square(dimension: key, child: cells[i])],
          ]);
      Widget digit(String d) => _Key(
            key: ValueKey('dial-$d'),
            label: d,
            onTap: () => _press(d),
            child: Text(d, style: ts(key * .4, weight: 500, color: t.ink)),
          );

      return SingleChildScrollView(
        padding: const EdgeInsets.fromLTRB(16, 18, 16, 24),
        child: Directionality(
          // Digits and keys stay left to right in every language.
          textDirection: TextDirection.ltr,
          child: Column(children: [
            Semantics(
              label: context.t('dialPad.number'),
              value: _digits.isEmpty ? null : formatDialed(_digits),
              hint: context.t('mobile.paste'),
              child: GestureDetector(
                key: const ValueKey('dial-number'),
                behavior: HitTestBehavior.opaque,
                onLongPress: () => unawaited(_paste()),
                child: SizedBox(
                  height: 46,
                  width: double.infinity,
                  child: FittedBox(
                    fit: BoxFit.scaleDown,
                    child: Text(
                      _digits.isEmpty ? '•••• •••• •••• ••••' : formatDialed(_digits),
                      key: const ValueKey('dial-digits'),
                      style: ts(28, weight: 600, mono: true, color: _digits.isEmpty ? t.faint : t.ink),
                    ),
                  ),
                ),
              ),
            ),
            const SizedBox(height: 8),
            SizedBox(
              height: 80,
              child: Center(
                child: Directionality(
                  textDirection: Directionality.of(context),
                  child: _result(context, found, blocked, myName),
                ),
              ),
            ),
            const SizedBox(height: 10),
            for (final r in const [
              ['1', '2', '3'],
              ['4', '5', '6'],
              ['7', '8', '9'],
            ]) ...[
              row([for (final d in r) digit(d)]),
              SizedBox(height: gapY),
            ],
            row([
              const SizedBox(),
              digit('0'),
              _digits.isEmpty
                  ? const SizedBox()
                  : _Key(
                      key: const ValueKey('dial-delete'),
                      label: context.t('dialPad.delete'),
                      onTap: _back,
                      onLongPress: _clear,
                      filled: false,
                      child: AppIcon('backspace', size: key * .36, color: t.muted),
                    ),
            ]),
            SizedBox(height: gapY + 10),
            row([
              _CallButton(
                key: const ValueKey('dial-video'),
                icon: 'video',
                label: context.t('call.startVideo'),
                onTap: callable ? () => unawaited(_call(true, blocked)) : null,
                bg: t.accentSoft,
                fg: t.accentText,
                size: key * .84,
              ),
              _CallButton(
                key: const ValueKey('dial-voice'),
                icon: 'phone',
                label: context.t('call.start'),
                onTap: callable ? () => unawaited(_call(false, blocked)) : null,
                bg: t.accent,
                fg: t.onAccent,
                size: key,
                busy: _busy,
              ),
              const SizedBox(),
            ]),
          ]),
        ),
      );
    });
  }

  Widget _result(BuildContext context, FoundAccount? found, bool blocked, String? myName) {
    final t = context.tk;
    Widget card(Widget lead, String title, {String? sub, Widget? trailing, Widget? badge}) => Container(
          key: const ValueKey('dial-result'),
          padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
          decoration: BoxDecoration(color: t.sunk, borderRadius: BorderRadius.circular(14)),
          child: Row(children: [
            lead,
            const SizedBox(width: 12),
            Expanded(
              child: Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.start, children: [
                Row(children: [
                  Flexible(child: Text(title, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(15, weight: 650, color: t.ink))),
                  ?badge,
                ]),
                if (sub != null) Text(sub, maxLines: 2, overflow: TextOverflow.ellipsis, style: ts(13, color: t.muted)),
              ]),
            ),
            if (trailing != null) ...[const SizedBox(width: 8), trailing],
          ]),
        );
    Widget icon(Widget child) => Container(
          width: 44,
          height: 44,
          decoration: BoxDecoration(color: t.accentSoft, shape: BoxShape.circle),
          child: Center(child: child),
        );
    switch (_state) {
      case _Lookup.none:
        return Text(
          _digits.isEmpty ? context.t('dialPad.placeholder') : context.t('dialPad.count', args: {'n': _digits.length, 'total': kNumberDigits}),
          key: const ValueKey('dial-hint'),
          textAlign: TextAlign.center,
          style: ts(13.5, color: t.muted),
        );
      case _Lookup.loading:
        return card(
          icon(SizedBox.square(dimension: 18, child: CircularProgressIndicator(strokeWidth: 2, color: t.accentText))),
          context.t('lookup.searching'),
        );
      case _Lookup.notFound:
        return card(icon(AppIcon('search', size: 19, color: t.accentText)), context.t('lookup.notFound'), sub: context.t('lookup.notFoundNumber'));
      case _Lookup.error:
        return card(icon(AppIcon('alert', size: 19, color: t.accentText)), context.t('lookup.error'));
      case _Lookup.found:
        final f = found!;
        final name = f.isMe ? (myName?.isNotEmpty ?? false ? myName! : formatDialed(f.number)) : f.displayName;
        final sub = f.isMe
            ? context.t('dialPad.self')
            : blocked
                ? context.t('dialPad.blocked')
                : f.username != null && f.displayName != '@${f.username}'
                    ? '@${f.username}'
                    : null;
        return card(
          Avatar(name: name, path: f.avatarPath, seed: f.isMe ? 'me' : f.accountId),
          name,
          sub: sub,
          badge: OfficialBadge(f.official),
          trailing: f.isMe ? SoftBadge(context.t('lookup.isMe'), tone: 'muted') : blocked ? SoftBadge(context.t('chat.block.blocked'), tone: 'danger') : null,
        );
    }
  }
}

/// A round key of the pad.
class _Key extends StatelessWidget {
  const _Key({super.key, required this.label, required this.onTap, required this.child, this.onLongPress, this.filled = true});

  final String label;
  final VoidCallback onTap;
  final VoidCallback? onLongPress;
  final Widget child;
  final bool filled;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return Semantics(
      button: true,
      label: label,
      excludeSemantics: true,
      child: Material(
        color: filled ? t.sunk : Colors.transparent,
        shape: const CircleBorder(),
        clipBehavior: Clip.antiAlias,
        child: InkWell(
          onTap: onTap,
          onLongPress: onLongPress,
          splashColor: t.accentSoft,
          highlightColor: t.accentSoft.withValues(alpha: .6),
          child: Center(child: child),
        ),
      ),
    );
  }
}

/// The voice and video call buttons: dimmed and inert until a callable account is found.
class _CallButton extends StatelessWidget {
  const _CallButton({super.key, required this.icon, required this.label, required this.onTap, required this.bg, required this.fg, required this.size, this.busy = false});

  final String icon;
  final String label;
  final VoidCallback? onTap;
  final Color bg;
  final Color fg;
  final double size;
  final bool busy;

  @override
  Widget build(BuildContext context) {
    return Center(
      child: Tooltip(
        message: label,
        child: Semantics(
          button: true,
          enabled: onTap != null,
          label: label,
          excludeSemantics: true,
          child: Opacity(
            opacity: onTap == null ? .4 : 1,
            child: SizedBox.square(
              dimension: size,
              child: Material(
                color: bg,
                shape: const CircleBorder(),
                clipBehavior: Clip.antiAlias,
                child: InkWell(
                  onTap: onTap,
                  child: Center(
                    child: busy
                        ? SizedBox.square(dimension: 20, child: CircularProgressIndicator(strokeWidth: 2.2, color: fg))
                        : AppIcon(icon, size: size * .34, color: fg),
                  ),
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }
}
