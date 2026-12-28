// The pre-join screen of group calls, conferences and call links (port of
// app/src/features/calls/PreJoin.tsx; one-to-one calls do not have one): a camera preview,
// microphone and camera on or off, who is in the call already and whether it is full; then
// Join. Opened from a call link's link by someone not in it yet, it also asks to join when an
// admin's approval is needed and waits in the lobby until an admin lets them in (or turns them
// away).
//
// The sound output is chosen on the call screen (features/calls/audio_output.dart): the routes
// apply to the call's audio session, which starts with the call.

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_webrtc/flutter_webrtc.dart';

import '../../app/globals.dart';
import '../../app/nav.dart';
import '../../core/backend.dart' show GroupCallInfo, parseError;
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../state/actions.dart';
import '../../state/call_links.dart';
import '../../state/group_calls.dart';
import '../../state/store.dart';
import '../../theme/app_theme.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/ui.dart';
import 'call_screen.dart' show CallStreamView;

/// How often the lobby asks whether an admin answered.
const _lobbyPoll = Duration(seconds: 3);

/// The pre-join screen of a group's call (a group we are in).
void openPreJoin(String conversationId, {bool video = false}) {
  final conv = appData.conversations[conversationId];
  // Already in a call: the call functions say why not.
  if (conv == null || !conv.isGroup || groupCallState.value != null) {
    unawaited(startGroupCall(conversationId, video: video));
    return;
  }
  navigatorKey.currentState?.push(pageRoute<void>(PreJoinPage(conversationId: conversationId, video: video), name: 'pre_join'));
}

/// The pre-join screen of a call link opened from its link.
void openCallLinkPreJoin(String link, InvitePreview preview, {bool replace = false}) {
  final page = PreJoinPage(conversationId: preview.isMember ? preview.conversationId : null, link: link, preview: preview, video: true);
  final nav = navigatorKey.currentState;
  if (replace) {
    nav?.pushReplacement(pageRoute<void>(page, name: 'pre_join'));
  } else {
    nav?.push(pageRoute<void>(page, name: 'pre_join'));
  }
}

class PreJoinPage extends ConsumerStatefulWidget {
  const PreJoinPage({super.key, this.conversationId, this.link, this.preview, this.video = false});

  /// The group's conversation, when we are in it.
  final String? conversationId;

  /// Opened from a call link's link by someone not in it (yet).
  final String? link;
  final InvitePreview? preview;
  final bool video;

  @override
  ConsumerState<PreJoinPage> createState() => _PreJoinPageState();
}

class _PreJoinPageState extends ConsumerState<PreJoinPage> {
  late String? _conv = widget.conversationId;
  late InvitePreview? _preview = widget.preview;
  late bool _camOn = widget.video;
  bool _micOn = true;
  bool _busy = false;
  String? _error;
  MediaStream? _camera;
  int _cameraTry = 0;
  Timer? _poll;

  String get _standing => _conv != null ? 'join' : (_preview == null ? 'join' : callLinkStanding(_preview!));

  @override
  void initState() {
    super.initState();
    if (_conv != null) unawaited(refreshGroupCall(_conv!));
    if (_camOn) unawaited(_openCamera());
    _syncPoll();
  }

  @override
  void dispose() {
    _poll?.cancel();
    unawaited(_closeCamera());
    super.dispose();
  }

  Future<void> _openCamera() async {
    final n = ++_cameraTry;
    try {
      final s = await navigator.mediaDevices.getUserMedia({'audio': false, 'video': {'facingMode': 'user'}});
      if (!mounted || n != _cameraTry || !_camOn) {
        for (final t in s.getTracks()) {
          await t.stop();
        }
        await s.dispose();
        return;
      }
      setState(() => _camera = s);
    } catch (e) {
      debugPrint('camera preview: $e');
    }
  }

  Future<void> _closeCamera() async {
    _cameraTry++;
    final s = _camera;
    _camera = null;
    if (s == null) return;
    for (final t in s.getTracks()) {
      await t.stop();
    }
    await s.dispose();
  }

  void _toggleCamera() {
    setState(() => _camOn = !_camOn);
    if (_camOn) {
      unawaited(_openCamera());
    } else {
      unawaited(_closeCamera().then((_) => mounted ? setState(() {}) : null));
    }
  }

  /// The lobby: until an admin answers.
  void _syncPoll() {
    final waiting = _standing == 'waiting' && widget.link != null;
    if (!waiting) {
      _poll?.cancel();
      _poll = null;
      return;
    }
    _poll ??= Timer.periodic(_lobbyPoll, (_) => unawaited(_check()));
  }

  Future<void> _check() async {
    try {
      final p = await backend.previewGroupInvite(widget.link!);
      if (!mounted) return;
      if (p.isMember) {
        await reloadConversations();
        if (!mounted) return;
        _conv = p.conversationId;
        if (_conv != null) unawaited(refreshGroupCall(_conv!));
      }
      // Turned away: the server no longer says what the link leads to, so the name we have stays.
      setState(() => _preview = p.banned && !p.isMember ? (_preview?.copyWith(requested: false, banned: true) ?? p) : p);
      _syncPoll();
    } catch (_) {}
  }

  Future<void> _enter(String convId) async {
    await _closeCamera();
    if (!mounted) return;
    Navigator.of(context).maybePop();
    final ongoing = groupCallsOngoing.value[convId];
    if (ongoing != null && !ongoing.ended) {
      unawaited(joinGroupCall(convId, video: _camOn, muted: !_micOn));
    } else {
      unawaited(startGroupCall(convId, video: _camOn, muted: !_micOn));
    }
  }

  /// Joins the call link's group with the link (or asks to), then the call.
  Future<void> _viaLink() async {
    final link = widget.link;
    if (link == null) return;
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final r = await backend.joinGroupByLink(link);
      if (r.status == 'requested') {
        _preview = _preview?.copyWith(requested: true);
      } else {
        await reloadConversations();
        if (r.conversationId != null) {
          _conv = r.conversationId;
          await _enter(r.conversationId!);
          return;
        }
      }
    } catch (e) {
      if (parseError(e).code == 'banned') {
        _preview = _preview?.copyWith(banned: true);
      } else {
        _error = errorText(e);
      }
    }
    if (!mounted) return;
    setState(() => _busy = false);
    _syncPoll();
  }

  Future<void> _cancelRequest() async {
    final p = _preview;
    if (p == null) return;
    setState(() => _busy = true);
    try {
      await backend.cancelJoinRequest(p.groupId);
    } catch (_) {}
    if (!mounted) return;
    setState(() {
      _busy = false;
      _preview = p.copyWith(requested: false);
    });
    _syncPoll();
  }

  String _status(BuildContext context, ({List<String> people, bool full}) presence, bool live, List<GroupMember>? members) {
    switch (_standing) {
      case 'ended':
        return context.t('errors.call_link_ended');
      case 'denied':
        return context.t('preJoin.denied');
      case 'waiting':
        return context.t('preJoin.waiting');
    }
    if (presence.full) return context.t('preJoin.full');
    if (presence.people.isNotEmpty) {
      final contacts = appData.contacts;
      final names = [
        for (final id in presence.people)
          members?.where((m) => m.accountId == id).firstOrNull?.displayName ?? contacts[id]?.displayName ?? context.t('common.someone'),
      ];
      final shown = names.take(3).join(', ');
      final more = names.length - 3;
      return more > 0
          ? context.t('preJoin.inCallMore', args: {'names': shown, 'count': more})
          : context.t('preJoin.inCall', args: {'names': shown});
    }
    if (live || _conv == null) return _standing == 'ask' ? context.t('invite.needsApproval') : '';
    return context.t('preJoin.nobody');
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final conv = ref.watch(storeProvider.select((s) => _conv == null ? null : s.conversations[_conv]));
    final members = ref.watch(storeProvider.select((s) => _conv == null ? null : s.groups[_conv]?.members));
    final title = conv?.title ?? _preview?.name ?? '';
    final standing = _standing;
    return PaneScaffold(
      header: PaneHeader(title: context.t('preJoin.title')),
      body: ValueListenableBuilder<Map<String, GroupCallInfo>>(
        valueListenable: groupCallsOngoing,
        builder: (context, ongoing, _) {
          final info = _conv == null ? null : ongoing[_conv];
          final live = info != null && !info.ended;
          final presence = callPresence(info);
          final status = _status(context, presence, live, members);
          final camera = _camera;
          return ListView(padding: const EdgeInsets.all(16), children: [
            AspectRatio(
              aspectRatio: 3 / 4,
              child: ClipRRect(
                borderRadius: BorderRadius.circular(16),
                child: Container(
                  color: const Color(0xFF111418),
                  child: Stack(children: [
                    Positioned.fill(
                      child: _camOn && camera != null
                          ? CallStreamView(key: const ValueKey('prejoin-video'), stream: camera, mirror: true, cover: true)
                          : Column(mainAxisAlignment: MainAxisAlignment.center, children: [
                              Avatar(name: title, path: conv?.avatarPath, seed: _conv ?? _preview?.groupId ?? title, size: 84, group: true),
                              if (!_camOn) ...[
                                const SizedBox(height: 10),
                                Text(context.t('preJoin.cameraOff'), style: ts(13, color: Colors.white70)),
                              ],
                            ]),
                    ),
                    Positioned(
                      left: 0,
                      right: 0,
                      bottom: 14,
                      child: Row(mainAxisAlignment: MainAxisAlignment.center, children: [
                        _RoundToggle(
                          key: const ValueKey('prejoin-mic'),
                          icon: _micOn ? 'mic' : 'micoff',
                          label: context.t(_micOn ? 'call.mute' : 'call.unmute'),
                          off: !_micOn,
                          onTap: () => setState(() => _micOn = !_micOn),
                        ),
                        const SizedBox(width: 18),
                        _RoundToggle(
                          key: const ValueKey('prejoin-camera'),
                          icon: _camOn ? 'video' : 'videooff',
                          label: context.t(_camOn ? 'call.cameraOff' : 'call.cameraOn'),
                          off: !_camOn,
                          onTap: _toggleCamera,
                        ),
                      ]),
                    ),
                  ]),
                ),
              ),
            ),
            const SizedBox(height: 16),
            Text(title, textAlign: TextAlign.center, style: ts(19, weight: 700, color: t.ink)),
            if (status.isNotEmpty) ...[
              const SizedBox(height: 6),
              Text(
                status,
                key: const ValueKey('prejoin-status'),
                textAlign: TextAlign.center,
                style: ts(14, color: standing == 'denied' || standing == 'ended' ? t.danger : t.muted, height: 1.4),
              ),
            ],
            if (standing == 'waiting') const Padding(padding: EdgeInsets.only(top: 12), child: Center(child: Spinner())),
            if (_error != null) ...[
              const SizedBox(height: 8),
              Text(_error!, textAlign: TextAlign.center, style: ts(13, weight: 600, color: t.danger)),
            ],
            const SizedBox(height: 20),
            if (standing == 'waiting')
              Btn(label: context.t('invite.cancelRequest'), kind: BtnKind.secondary, busy: _busy, onPressed: () => unawaited(_cancelRequest()))
            else if (standing == 'ask')
              Btn(
                key: const ValueKey('prejoin-ask'),
                label: context.t('invite.askToJoin'),
                busy: _busy,
                onPressed: () => unawaited(_viaLink()),
              )
            else
              Btn(
                key: const ValueKey('prejoin-join'),
                label: context.t(_conv != null && !live ? 'preJoin.start' : 'groupCall.join'),
                icon: _camOn ? 'video' : 'phone',
                busy: _busy,
                onPressed: _busy || presence.full || standing != 'join'
                    ? null
                    : () => _conv != null ? unawaited(_enter(_conv!)) : unawaited(_viaLink()),
              ),
          ]);
        },
      ),
    );
  }
}

class _RoundToggle extends StatelessWidget {
  const _RoundToggle({super.key, required this.icon, required this.label, required this.off, required this.onTap});
  final String icon;
  final String label;
  final bool off;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) => Semantics(
        button: true,
        toggled: !off,
        label: label,
        child: InkResponse(
          onTap: onTap,
          radius: 30,
          child: Container(
            width: 54,
            height: 54,
            decoration: BoxDecoration(color: off ? Colors.white : Colors.white.withValues(alpha: 0.18), shape: BoxShape.circle),
            alignment: Alignment.center,
            child: AppIcon(icon, size: 24, color: off ? const Color(0xFF111418) : Colors.white),
          ),
        ),
      );
}
