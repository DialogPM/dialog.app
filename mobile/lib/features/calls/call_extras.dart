// What the call screens show besides the media: the reactions panel (quick emoji and the whole
// picker), reactions floating over a tile, the queue of raised hands, and the menu of a
// participant's tile (pin, how loud they are for us, ask to mute, remove from the call), and
// declining a call with a message. The call screens sit above the
// app's navigator, so panels and their confirmation are drawn in a layer of their own
// ([CallPanelLayer]), not as routes.

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../app/globals.dart';
import '../../l10n/i18n.dart';
import '../../state/call_reactions.dart';
import '../../state/calls.dart' show CallPhase, callState, declineCallWithMessage;
import '../../state/group_calls.dart';
import '../../state/peer_volume.dart';
import '../../state/store.dart';
import '../../theme/app_theme.dart';
import '../../theme/tokens.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/emoji_picker.dart';

const _fg = Color(0xFFF3F7F5);
const _danger = Color(0xFFE5484D);

sealed class _Panel {
  const _Panel();
}

class _ReactionsPanel extends _Panel {
  const _ReactionsPanel(this.onPick, {this.all = false});
  final void Function(String emoji) onPick;
  /// The whole picker instead of the quick row.
  final bool all;
}

class _PeerPanel extends _Panel {
  const _PeerPanel(this.peer, {this.confirmRemove = false});
  final GroupPeer peer;
  final bool confirmRemove;
}

final _panel = ValueNotifier<_Panel?>(null);

/// Opens the reactions panel; [onPick] sends the chosen emoji.
void openReactions(void Function(String emoji) onPick) => _panel.value = _ReactionsPanel(onPick);

/// Opens the menu of a participant's tile in the group call.
void openPeerMenu(GroupPeer peer) => _panel.value = _PeerPanel(peer);

/// The open panel of either call screen (above the call screens, closed with the call).
class CallPanelLayer extends StatelessWidget {
  const CallPanelLayer({super.key});

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: Listenable.merge([_panel, callState, groupCallState]),
      builder: (context, _) {
        final panel = _panel.value;
        if (panel == null) return const SizedBox.shrink();
        if (callState.value == null && groupCallState.value == null) {
          WidgetsBinding.instance.addPostFrameCallback((_) => _panel.value = null);
          return const SizedBox.shrink();
        }
        void close() => _panel.value = null;
        final Widget body = switch (panel) {
          _ReactionsPanel p => _reactions(context, p, close),
          _PeerPanel p => _peerMenu(context, p, close),
        };
        return Positioned.fill(
          child: Stack(children: [
            Positioned.fill(child: GestureDetector(onTap: close, child: const ColoredBox(color: Color(0x88000000)))),
            Align(
              alignment: Alignment.bottomCenter,
              child: Material(
                color: ChatTokens.of(context).callSheet,
                borderRadius: const BorderRadius.vertical(top: Radius.circular(22)),
                child: SafeArea(top: false, child: body),
              ),
            ),
          ]),
        );
      },
    );
  }

  Widget _reactions(BuildContext context, _ReactionsPanel p, VoidCallback close) {
    if (p.all) {
      return Padding(
        padding: const EdgeInsets.only(top: 8),
        child: EmojiPicker(
          height: 340,
          onPick: (e) {
            p.onPick(e);
            close();
          },
        ),
      );
    }
    return Padding(
      key: const ValueKey('call-reactions'),
      padding: const EdgeInsets.fromLTRB(12, 14, 12, 12),
      child: Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.stretch, children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(10, 0, 10, 8),
          child: Text(context.t('call.reactions').toUpperCase(), style: ts(12, weight: 700, color: _fg.withValues(alpha: 0.6), letterSpacing: 1)),
        ),
        Row(mainAxisAlignment: MainAxisAlignment.spaceEvenly, children: [
          // Stays open: several in a row are shown as "×n".
          for (final e in quickReactions)
            InkResponse(
              onTap: () => p.onPick(e),
              radius: 28,
              child: Padding(padding: const EdgeInsets.all(8), child: Text(e, style: const TextStyle(fontSize: 30))),
            ),
        ]),
        TextButton.icon(
          onPressed: () => _panel.value = _ReactionsPanel(p.onPick, all: true),
          icon: const AppIcon('smile', size: 18, color: _fg),
          label: Text(context.t('call.moreEmoji'), style: ts(14.5, color: _fg)),
        ),
      ]),
    );
  }

  Widget _peerMenu(BuildContext context, _PeerPanel p, VoidCallback close) {
    final call = groupCallState.value;
    final peer = p.peer;
    if (p.confirmRemove) {
      return Padding(
        padding: const EdgeInsets.fromLTRB(22, 20, 22, 14),
        child: Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          Text(context.t('groupCall.removeConfirm', args: {'name': peer.name}), style: ts(15.5, color: _fg, height: 1.4)),
          const SizedBox(height: 16),
          Row(mainAxisAlignment: MainAxisAlignment.end, children: [
            TextButton(onPressed: close, child: Text(context.t('common.cancel'), style: ts(14.5, color: _fg))),
            const SizedBox(width: 8),
            FilledButton(
              key: const ValueKey('call-remove-confirm'),
              style: FilledButton.styleFrom(backgroundColor: _danger),
              onPressed: () {
                close();
                unawaited(removeFromGroupCall(peer));
              },
              child: Text(context.t('groupCall.removeFromCall'), style: ts(14.5, weight: 700, color: Colors.white)),
            ),
          ]),
        ]),
      );
    }
    Widget row(String icon, String text, VoidCallback onTap, {Color color = _fg}) => InkWell(
          onTap: onTap,
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 22, vertical: 14),
            child: Row(children: [
              AppIcon(icon, size: 20, color: color),
              const SizedBox(width: 14),
              Expanded(child: Text(text, style: ts(16, color: color))),
            ]),
          ),
        );
    final pinned = call?.pinned == peer.key;
    return Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Padding(
        padding: const EdgeInsets.fromLTRB(22, 16, 22, 6),
        child: Text(peer.name, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(15, weight: 700, color: _fg.withValues(alpha: 0.8))),
      ),
      row(pinned ? 'pinoff' : 'pin', context.t(pinned ? 'groupCall.unpin' : 'groupCall.pin'), () {
        toggleGroupPin(peer.key);
        close();
      }),
      PeerVolumeControl(peerKey: peer.key),
      row('micoff', context.t('groupCall.askMute'), () {
        unawaited(askGroupMute(peer));
        close();
      }),
      if (call?.canRemove ?? false)
        row('userminus', context.t('groupCall.removeFromCall'), () => _panel.value = _PeerPanel(peer, confirmRemove: true), color: _danger),
      const SizedBox(height: 8),
    ]);
  }
}

/// How loud a participant is for us (state/peer_volume.dart).
class PeerVolumeControl extends StatelessWidget {
  const PeerVolumeControl({super.key, required this.peerKey});
  final String peerKey;

  @override
  Widget build(BuildContext context) => ValueListenableBuilder<Map<String, PeerVolume>>(
        valueListenable: peerVolumes,
        builder: (context, all, _) {
          final v = all[peerKey] ?? const PeerVolume();
          return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            Padding(
              padding: const EdgeInsets.fromLTRB(22, 10, 22, 0),
              child: Row(children: [
                Expanded(child: Text(context.t('mobile.callVolume.title'), style: ts(16, color: _fg))),
                Text('${(v.effective * 100).round()}%', style: ts(14, color: _fg.withValues(alpha: 0.7))),
              ]),
            ),
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: 8),
              child: Slider(
                key: const ValueKey('peer-volume'),
                value: v.level,
                max: kMaxPeerVolume,
                divisions: 20,
                activeColor: v.muted ? _fg.withValues(alpha: 0.4) : _fg,
                inactiveColor: _fg.withValues(alpha: 0.2),
                semanticFormatterCallback: (x) => '${(x * 100).round()}%',
                // Moving it is also how a muted person is heard again.
                onChanged: (x) => setPeerVolume(peerKey, PeerVolume(level: x)),
              ),
            ),
            InkWell(
              onTap: () => setPeerVolume(peerKey, PeerVolume(level: v.level, muted: !v.muted)),
              child: Padding(
                padding: const EdgeInsets.symmetric(horizontal: 22, vertical: 14),
                child: Row(children: [
                  AppIcon(v.muted ? 'speaker' : 'mute', size: 20, color: _fg),
                  const SizedBox(width: 14),
                  Expanded(child: Text(context.t(v.muted ? 'mobile.callVolume.unmute' : 'mobile.callVolume.mute'), style: ts(16, color: _fg))),
                ]),
              ),
            ),
          ]);
        },
      );
}

final _declining = ValueNotifier<bool>(false);

/// Opens "decline with a message" over the ringing call.
void openDeclineReply() => _declining.value = true;

/// The messages offered.
const kDeclineReplies = ['busy', 'back', 'meeting', 'later'];

/// Declining the ringing call with a message: four ready ones, or one's own.
class DeclineReplyLayer extends ConsumerStatefulWidget {
  const DeclineReplyLayer({super.key});

  @override
  ConsumerState<DeclineReplyLayer> createState() => _DeclineReplyLayerState();
}

class _DeclineReplyLayerState extends ConsumerState<DeclineReplyLayer> {
  final _text = TextEditingController();

  @override
  void dispose() {
    _text.dispose();
    super.dispose();
  }

  void _close() {
    FocusManager.instance.primaryFocus?.unfocus();
    _text.clear();
    _declining.value = false;
  }

  void _send(String text) {
    if (text.trim().isEmpty || appData.locked) return;
    _close();
    unawaited(declineCallWithMessage(text));
  }

  @override
  Widget build(BuildContext context) {
    // Goes away when the app lock comes on (this layer is above the lock screen).
    final locked = ref.watch(storeProvider.select((s) => s.locked));
    return ListenableBuilder(
      listenable: Listenable.merge([_declining, callState]),
      builder: (context, _) {
        if (!_declining.value) return const SizedBox.shrink();
        if (locked || callState.value?.phase != CallPhase.incoming) {
          WidgetsBinding.instance.addPostFrameCallback((_) => _close());
          return const SizedBox.shrink();
        }
        final sheet = Stack(children: [
          Positioned.fill(child: GestureDetector(onTap: _close, child: const ColoredBox(color: Color(0x88000000)))),
          Align(
            alignment: Alignment.bottomCenter,
            child: Padding(
              padding: EdgeInsets.only(bottom: MediaQuery.viewInsetsOf(context).bottom),
              child: Material(
                color: ChatTokens.of(context).callSheet,
                borderRadius: const BorderRadius.vertical(top: Radius.circular(22)),
                child: SafeArea(
                  top: false,
                  child: SingleChildScrollView(
                    padding: const EdgeInsets.only(top: 10),
                    child: Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                      for (final r in kDeclineReplies)
                        InkWell(
                          onTap: () => _send(tr('mobile.callReply.$r')),
                          child: Padding(
                            padding: const EdgeInsets.symmetric(horizontal: 22, vertical: 14),
                            child: Text(context.t('mobile.callReply.$r'), style: ts(16, color: _fg)),
                          ),
                        ),
                      Padding(
                        padding: const EdgeInsets.fromLTRB(16, 8, 8, 12),
                        child: Row(children: [
                          Expanded(
                            child: TextField(
                              controller: _text,
                              enableIMEPersonalizedLearning: imePersonalizedLearning,
                              textInputAction: TextInputAction.send,
                              onSubmitted: _send,
                              style: ts(16, color: _fg),
                              cursorColor: _fg,
                              decoration: InputDecoration(
                                hintText: context.t('composer.placeholder'),
                                hintStyle: ts(16, color: _fg.withValues(alpha: 0.5)),
                                filled: true,
                                fillColor: Colors.white.withValues(alpha: 0.08),
                                border: OutlineInputBorder(borderRadius: BorderRadius.circular(22), borderSide: BorderSide.none),
                                contentPadding: const EdgeInsets.symmetric(horizontal: 18, vertical: 12),
                              ),
                            ),
                          ),
                          // No tooltip: it needs the navigator's overlay.
                          Semantics(
                            button: true,
                            label: context.t('composer.send'),
                            child: InkResponse(
                              key: const ValueKey('decline-send'),
                              onTap: () => _send(_text.text),
                              radius: 24,
                              child: const Padding(padding: EdgeInsets.all(12), child: AppIcon('send', size: 22, color: _fg)),
                            ),
                          ),
                        ]),
                      ),
                    ]),
                  ),
                ),
              ),
            ),
          ),
        ]);
        // The text field's selection handles and menu need an overlay, and the call screens are
        // above the navigator's.
        return Positioned.fill(child: Overlay.wrap(child: sheet));
      },
    );
  }
}

/// Reactions of one sender (or several) floating up: each for a few seconds, "👍 ×4" for repeats.
class FloatingReactions extends StatelessWidget {
  const FloatingReactions({super.key, required this.source, required this.senders, this.size = 30});

  final CallReactions source;
  final Set<String> senders;
  final double size;

  @override
  Widget build(BuildContext context) {
    return IgnorePointer(
      child: ValueListenableBuilder<List<CallReaction>>(
        valueListenable: source,
        builder: (context, list, _) {
          final mine = [for (final r in list) if (senders.contains(r.sender)) r];
          if (mine.isEmpty) return const SizedBox.shrink();
          return Wrap(
            alignment: WrapAlignment.center,
            spacing: 6,
            runSpacing: 4,
            children: [for (final r in mine.reversed.take(4)) _Bubble(key: ValueKey(r.id), reaction: r, size: size)],
          );
        },
      ),
    );
  }
}

class _Bubble extends StatelessWidget {
  const _Bubble({super.key, required this.reaction, required this.size});
  final CallReaction reaction;
  final double size;

  @override
  Widget build(BuildContext context) {
    // Rises and fades in; a repeat ("×n") keeps its place.
    return TweenAnimationBuilder<double>(
      tween: Tween(begin: 0, end: 1),
      duration: const Duration(milliseconds: 260),
      builder: (context, t, child) => Opacity(opacity: t, child: Transform.translate(offset: Offset(0, 12 * (1 - t)), child: child)),
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 2),
        decoration: BoxDecoration(color: Colors.black.withValues(alpha: 0.35), borderRadius: BorderRadius.circular(999)),
        child: Text(
          reaction.label,
          key: ValueKey('reaction-${reaction.sender}-${reaction.emoji}'),
          style: TextStyle(fontSize: size, color: _fg, fontWeight: FontWeight.w700),
        ),
      ),
    );
  }
}

/// "Raised hands (2)" and who, in the order the hands went up.
class RaisedHands extends StatelessWidget {
  const RaisedHands({super.key, required this.call});
  final GroupCallUi call;

  @override
  Widget build(BuildContext context) {
    if (call.hands.isEmpty) return const SizedBox.shrink();
    final names = [
      for (final k in handQueue(call.hands)) k == 'me' ? context.t('common.you') : (call.peers[k]?.name ?? ''),
    ];
    return Container(
      key: const ValueKey('raised-hands'),
      margin: const EdgeInsets.fromLTRB(16, 0, 16, 6),
      padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 7),
      decoration: BoxDecoration(color: Colors.white.withValues(alpha: 0.1), borderRadius: BorderRadius.circular(12)),
      child: Row(children: [
        const Text('✋', style: TextStyle(fontSize: 16)),
        const SizedBox(width: 8),
        Expanded(
          child: Text.rich(
            TextSpan(children: [
              TextSpan(text: context.t('groupCall.raisedHands', args: {'count': names.length}), style: ts(13, weight: 700, color: _fg)),
              TextSpan(text: '  ${[for (var i = 0; i < names.length; i++) '${i + 1}. ${names[i]}'].join('   ')}', style: ts(13, color: _fg.withValues(alpha: 0.85))),
            ]),
            maxLines: 2,
            overflow: TextOverflow.ellipsis,
          ),
        ),
      ]),
    );
  }
}
