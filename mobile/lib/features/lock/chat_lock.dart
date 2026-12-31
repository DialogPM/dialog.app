// The screen in the place of a locked chat, and asking to unlock before something is done with one
// (state/chat_lock.dart). Unlocks like the app lock (lock_screen.dart): the account password, or
// biometrics when the user turned them on for this account.

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:local_auth/local_auth.dart';

import '../../app/globals.dart';
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../services/security.dart';
import '../../state/actions.dart';
import '../../state/chat_lock.dart';
import '../../state/profiles.dart' show appLockOpened;
import '../../state/store.dart';
import '../../theme/app_theme.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/ui.dart';

/// Asks to unlock when one of these chats is hidden; true when they may be used.
Future<bool> askUnlockChat(BuildContext context, Iterable<Conversation?> chats) async {
  final hidden = chats.where(isChatHidden).toList();
  if (hidden.isEmpty) return true;
  final ok = await Navigator.of(context).push(MaterialPageRoute<bool>(
    builder: (ctx) => ChatLockPage(
      title: hidden.length == 1 ? hidden.first!.title : ctx.t('chatLock.locked'),
      onUnlocked: () => Navigator.of(ctx).pop(true),
    ),
  ));
  return ok ?? false;
}

/// A page of a chat: while the chat is locked, the lock in its place until it is unlocked. The
/// page itself is built only then, so that nothing of the chat is loaded or marked read before.
class ChatLockScope extends ConsumerStatefulWidget {
  const ChatLockScope({super.key, required this.conversationId, required this.child, this.onEnter, this.onAbandon});
  final String conversationId;
  final Widget child;

  /// Called when the chat was unlocked here.
  final VoidCallback? onEnter;

  /// Called when the page closes without the chat having been unlocked.
  final VoidCallback? onAbandon;

  @override
  ConsumerState<ChatLockScope> createState() => _ChatLockScopeState();
}

class _ChatLockScopeState extends ConsumerState<ChatLockScope> {
  late bool _entered = !isChatHidden(appData.conversations[widget.conversationId]);
  Future<void> Function()? _release;

  @override
  void initState() {
    super.initState();
    chatPageOpened(widget.conversationId);
    _protect(appData.conversations[widget.conversationId]?.locked ?? false);
  }

  @override
  void dispose() {
    chatPageClosed(widget.conversationId);
    _protect(false);
    if (!_entered) widget.onAbandon?.call();
    super.dispose();
  }

  /// A locked chat never shows in the app switcher or in screenshots.
  void _protect(bool on) {
    if (on) {
      _release ??= holdScreenSecurity();
    } else {
      unawaited(_release?.call());
      _release = null;
    }
  }

  void _enter() {
    widget.onEnter?.call();
    setState(() => _entered = true);
  }

  @override
  Widget build(BuildContext context) {
    ref.listen(storeProvider.select((s) => s.conversations[widget.conversationId]?.locked ?? false), (_, locked) {
      _protect(locked);
      // Locked while on screen (here or on another device): open until it is left.
      if (locked && _entered) keepChatOpen(widget.conversationId);
      // Unlocked for good on another device.
      if (!locked && !_entered) _enter();
    });
    if (_entered) return widget.child;
    return ChatLockPage(
      title: appData.conversations[widget.conversationId]?.title ?? '',
      onUnlocked: () {
        keepChatOpen(widget.conversationId);
        _enter();
      },
    );
  }
}

class ChatLockPage extends StatefulWidget {
  const ChatLockPage({super.key, required this.title, required this.onUnlocked, this.onBack});
  final String title;
  final VoidCallback onUnlocked;

  /// Instead of closing this page.
  final VoidCallback? onBack;

  @override
  State<ChatLockPage> createState() => _ChatLockPageState();
}

class _ChatLockPageState extends State<ChatLockPage> {
  final _password = TextEditingController();
  final _focus = FocusNode();
  final _auth = LocalAuthentication();
  AppLifecycleListener? _resume;
  bool _busy = false;
  String? _error;
  bool _biometrics = false;

  @override
  void initState() {
    super.initState();
    if (!isMobilePlatform || !_biometricsAllowed) return;
    final state = WidgetsBinding.instance.lifecycleState;
    if (state == null || state == AppLifecycleState.resumed) {
      unawaited(_initBiometrics());
    } else {
      // Shown while the app went to the background: asked for when it is back.
      _resume = AppLifecycleListener(onResume: () {
        _resume?.dispose();
        _resume = null;
        unawaited(_initBiometrics());
      });
    }
  }

  @override
  void dispose() {
    _resume?.dispose();
    _password.dispose();
    _focus.dispose();
    super.dispose();
  }

  /// The user's choice for the app lock holds for locked chats too (off by default).
  bool get _biometricsAllowed {
    final id = appData.appState?.account?.accountId;
    return id != null && prefs.biometricAccounts.contains(id);
  }

  Future<void> _initBiometrics() async {
    try {
      final ok = await _auth.isDeviceSupported() && (await _auth.getAvailableBiometrics()).isNotEmpty;
      if (!mounted) return;
      setState(() => _biometrics = ok);
      // Under the app lock, which asks first.
      if (ok && !appData.locked) await _biometric();
    } catch (_) {}
  }

  Future<void> _biometric() async {
    if (!_biometricsAllowed) return;
    try {
      final ok = await _auth.authenticate(localizedReason: tr('chatLock.unlockTitle'), biometricOnly: true);
      if (ok && mounted) widget.onUnlocked();
    } catch (_) {}
  }

  Future<void> _submit() async {
    if (_password.text.isEmpty || _busy) return;
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      // Also checks the emergency password and counts wrong ones (chat-core guard.rs).
      final r = await backend.appLockUnlock(_password.text);
      if (r.closed) {
        // The open account was deleted, back to the start screen.
        await appLockOpened(closed: true);
        return;
      }
      if (!mounted) return;
      if (r.unlocked) {
        widget.onUnlocked();
        return;
      }
      setState(() => _error = tr('lock.wrongPassword'));
      _focus.requestFocus();
      _password.selection = TextSelection(baseOffset: 0, extentOffset: _password.text.length);
    } catch (e) {
      if (mounted) setState(() => _error = errorText(e));
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final page = PaneScaffold(
      header: PaneHeader(title: widget.title, onBack: widget.onBack),
      body: Center(
        child: SingleChildScrollView(
          padding: const EdgeInsets.all(22),
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 400),
            child: Column(key: const ValueKey('chat-lock'), crossAxisAlignment: CrossAxisAlignment.stretch, mainAxisSize: MainAxisSize.min, children: [
              Center(
                child: Container(
                  width: 64,
                  height: 64,
                  decoration: BoxDecoration(color: t.accent, borderRadius: BorderRadius.circular(19)),
                  child: Center(child: AppIcon('lock', size: 28, color: t.onAccent)),
                ),
              ),
              const SizedBox(height: 18),
              Text(context.t('chatLock.locked'), textAlign: TextAlign.center, style: ts(24, weight: 700, color: t.ink, letterSpacing: -.4)),
              const SizedBox(height: 6),
              Text(context.t('chatLock.lead'), textAlign: TextAlign.center, style: ts(14.5, color: t.muted, height: 1.5)),
              const SizedBox(height: 20),
              AppField(
                controller: _password,
                focusNode: _focus,
                label: context.t('password.label'),
                password: true,
                large: true,
                error: _error,
                onChanged: (_) => setState(() {}),
                onSubmitted: (_) => _submit(),
              ),
              const SizedBox(height: 18),
              Btn(label: context.t('lock.unlock'), busy: _busy, onPressed: _password.text.isEmpty ? null : _submit),
              if (_biometrics) ...[
                const SizedBox(height: 10),
                Btn(label: context.t('mobile.useBiometrics'), icon: 'fingerprint', kind: BtnKind.secondary, onPressed: _biometric),
              ],
            ]),
          ),
        ),
      ),
    );
    if (widget.onBack == null) return page;
    return PopScope(
      canPop: false,
      onPopInvokedWithResult: (didPop, _) {
        if (!didPop) widget.onBack!();
      },
      child: page,
    );
  }
}
