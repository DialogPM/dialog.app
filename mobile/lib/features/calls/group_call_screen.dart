// Group call UI (port of app/src/features/calls/GroupCallScreen.tsx): ringing (join / decline),
// then a grid of participants with video tiles or avatars and a speaking ring (or the speaker
// view: one big tile and a strip of the others), raised hands, reactions over the tiles and a
// menu on each tile (pin, ask to mute, remove), plus the "call in progress" banner shown in the
// group conversation.

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_webrtc/flutter_webrtc.dart';

import '../../app/nav.dart' show openChat;
import '../../core/backend.dart';
import '../../l10n/i18n.dart';
import '../../services/screen_share.dart';
import '../../state/call_reactions.dart';
import '../../state/call_settings.dart' show callSettings;
import '../../state/calls.dart' show callState;
import '../../state/events.dart' show appInForeground;
import '../../state/group_call_sfu_logic.dart' show sfuClampPage, sfuPageCount, sfuPageOf;
import '../../state/group_calls.dart';
import '../../theme/app_theme.dart';
import '../../theme/tokens.dart';
import '../../util/conference.dart';
import '../../util/format.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/ui.dart';
import 'audio_output.dart';
import 'call_extras.dart';
import 'call_screen.dart';
import 'capture_privacy.dart';
import 'conference_consent.dart';
import 'lobby_requests.dart';
import 'pre_join.dart' show openPreJoin;

const _fg = Color(0xFFF3F7F5);
const _danger = Color(0xFFE5484D);
const _accept = Color(0xFF2FB36D);
const _speakingColor = Color(0xFF2FB36D);

/// The group call screen, drawn above the app while this device rings for or is in a call.
class GroupCallLayer extends StatelessWidget {
  const GroupCallLayer({super.key});

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: Listenable.merge([groupCallState, groupCallMinimized]),
      builder: (context, _) {
        final call = groupCallState.value;
        // Minimized: the bar on top stands for the screen (CallOverlay, call_screen.dart). A
        // call that rings is always shown whole.
        if (call == null || (groupCallMinimized.value && call.phase != GroupCallPhase.incoming)) return const SizedBox.shrink();
        return Positioned.fill(child: _GroupCallScreen(call: call));
      },
    );
  }
}

/// Bar on top of the app while a group call is minimized: which group, how long, and
/// mute / audio output / leave. Tapping it reopens the call screen.
class GroupOngoingCallBar extends StatefulWidget {
  const GroupOngoingCallBar({super.key, required this.call});
  final GroupCallUi call;

  @override
  State<GroupOngoingCallBar> createState() => _GroupOngoingCallBarState();
}

class _GroupOngoingCallBarState extends State<GroupOngoingCallBar> {
  Timer? _ticker;

  @override
  void initState() {
    super.initState();
    _ticker = Timer.periodic(const Duration(seconds: 1), (_) {
      if (mounted && appInForeground) setState(() {});
    });
  }

  @override
  void dispose() {
    _ticker?.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final call = widget.call;
    final video = call.video || (call.hasCamera && call.cameraOn);
    final status = call.phase == GroupCallPhase.active && call.joinedAt != null
        ? formatDuration(DateTime.now().millisecondsSinceEpoch - call.joinedAt!)
        : context.t('call.connecting');
    Widget icon(String name, VoidCallback onTap, {Color? bg, bool rotate = false, String? label}) => Semantics(
          button: true,
          label: label,
          child: InkResponse(
            onTap: onTap,
            radius: 22,
            child: Container(
              width: 36,
              height: 36,
              decoration: BoxDecoration(color: bg ?? Colors.white.withValues(alpha: 0.14), shape: BoxShape.circle),
              alignment: Alignment.center,
              child: Transform.rotate(angle: rotate ? 2.36 : 0, child: AppIcon(name, size: 18, color: _fg)),
            ),
          ),
        );
    return Material(
      key: const ValueKey('group-call-bar'),
      color: context.tk.callBar,
      child: SafeArea(
        bottom: false,
        child: SizedBox(
          height: CallOverlay.barHeight,
          child: Row(children: [
            Expanded(
              child: InkWell(
                onTap: () => groupCallMinimized.value = false,
                child: Padding(
                  padding: const EdgeInsets.symmetric(horizontal: 16),
                  child: Row(children: [
                    AppIcon(video ? 'video' : 'phone', size: 18, color: _fg),
                    const SizedBox(width: 10),
                    // Someone records: said here too, for as long as it lasts.
                    if (call.recorderNames.isNotEmpty) ...[
                      Container(width: 9, height: 9, decoration: const BoxDecoration(color: _danger, shape: BoxShape.circle)),
                      const SizedBox(width: 8),
                    ],
                    Flexible(
                      child: Column(mainAxisAlignment: MainAxisAlignment.center, crossAxisAlignment: CrossAxisAlignment.start, children: [
                        Text(call.title, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(14.5, weight: 700, color: _fg)),
                        Text('$status · ${context.t('mobile.call.tapToReturn')}',
                            maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(12, color: _fg.withValues(alpha: 0.8))),
                      ]),
                    ),
                  ]),
                ),
              ),
            ),
            icon(call.muted ? 'micoff' : 'mic', toggleGroupMute, bg: call.muted ? Colors.white.withValues(alpha: 0.32) : null,
                label: context.t(call.muted ? 'call.unmute' : 'call.mute')),
            const SizedBox(width: 8),
            if (!video) ...[
              const AudioOutputBarButton(),
              const SizedBox(width: 8),
            ],
            icon('phone', () => unawaited(leaveGroupCall()), bg: _danger, rotate: true, label: context.t('groupCall.leave')),
            const SizedBox(width: 12),
          ]),
        ),
      ),
    );
  }
}

class _GroupCallScreen extends StatefulWidget {
  const _GroupCallScreen({required this.call});
  final GroupCallUi call;

  @override
  State<_GroupCallScreen> createState() => _GroupCallScreenState();
}

class _GroupCallScreenState extends State<_GroupCallScreen> {
  Timer? _ticker;
  /// Large call: the page of the grid shown.
  int _page = 0;

  /// Large call: the videos on screen now (participant key -> tile height), for the media
  /// server (it sends only those). After the frame, not while building.
  void _reportView(Map<String, double> shown) {
    if (!widget.call.sfu || widget.call.phase != GroupCallPhase.active) return;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) setGroupSfuView(shown);
    });
  }

  @override
  void initState() {
    super.initState();
    _ticker = Timer.periodic(const Duration(milliseconds: 500), (_) {
      if (widget.call.joinedAt != null && mounted) setState(() {});
    });
  }

  @override
  void dispose() {
    _ticker?.cancel();
    super.dispose();
  }

  Widget _background(BuildContext context) => DecoratedBox(
        decoration: BoxDecoration(
          gradient: LinearGradient(
            begin: Alignment.topCenter,
            end: Alignment.bottomCenter,
            colors: [context.tk.callTop, context.tk.callBg],
          ),
        ),
      );

  Widget _header(BuildContext context, String status, {bool mono = false}) {
    final call = widget.call;
    return Column(mainAxisSize: MainAxisSize.min, children: [
      Row(mainAxisSize: MainAxisSize.min, children: [
        AppIcon(call.video ? 'video' : 'lock', size: 13, color: _fg.withValues(alpha: 0.7)),
        const SizedBox(width: 6),
        Text(context.t('call.encrypted'), style: ts(12, color: _fg.withValues(alpha: 0.7))),
      ]),
      const SizedBox(height: 8),
      Text(call.title, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(20, weight: 700, color: _fg)),
      const SizedBox(height: 4),
      Text(status, style: ts(14, color: _fg.withValues(alpha: 0.8), mono: mono)),
      // A large call (through the media server, still end-to-end encrypted).
      if (call.sfu)
        Padding(
          padding: const EdgeInsets.only(top: 6),
          child: Tooltip(
            message: context.t('groupCall.large.hint', args: {'max': call.maxParticipants}),
            triggerMode: TooltipTriggerMode.tap,
            child: Container(
              key: const ValueKey('group-call-large'),
              padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 3),
              decoration: BoxDecoration(color: Colors.white.withValues(alpha: 0.14), borderRadius: BorderRadius.circular(999)),
              child: Row(mainAxisSize: MainAxisSize.min, children: [
                AppIcon('users', size: 13, color: _fg.withValues(alpha: 0.85)),
                const SizedBox(width: 5),
                Text(context.t('groupCall.large.badge'), style: ts(12, weight: 600, color: _fg.withValues(alpha: 0.85))),
              ]),
            ),
          ),
        ),
    ]);
  }

  Widget _incoming(BuildContext context) {
    final call = widget.call;
    return Material(
      color: Colors.black,
      child: Stack(fit: StackFit.expand, children: [
        _background(context),
        SafeArea(
          child: Column(children: [
            Padding(
              padding: const EdgeInsets.fromLTRB(20, 24, 20, 0),
              child: _header(context, context.t(call.video ? 'groupCall.incomingVideo' : 'groupCall.incoming')),
            ),
            if (recordingLabel(call.recorderNames, context.lang) case final String rec)
              Padding(padding: const EdgeInsets.only(top: 12), child: _RecordingBanner(text: rec)),
            Expanded(child: Center(child: Avatar(name: call.title, path: call.avatar, seed: call.conversationId, size: 120, group: true))),
            Padding(
              padding: const EdgeInsets.fromLTRB(12, 0, 12, 28),
              child: Row(mainAxisAlignment: MainAxisAlignment.spaceEvenly, children: [
                CallButton(icon: 'phone', rotate: true, label: context.t('call.decline'), bg: _danger, onTap: () => unawaited(declineGroupCall())),
                CallButton(
                  icon: call.video ? 'video' : 'phone',
                  label: context.t('groupCall.join'),
                  bg: _accept,
                  onTap: () => unawaited(joinGroupCall(call.conversationId)),
                ),
              ]),
            ),
          ]),
        ),
      ]),
    );
  }

  @override
  Widget build(BuildContext context) {
    final call = widget.call;
    if (call.phase == GroupCallPhase.incoming) return _incoming(context);
    final peers = call.peers.values.toList();
    final count = peers.length + 1;
    final status = call.phase == GroupCallPhase.active && call.joinedAt != null
        ? '${formatDuration(DateTime.now().millisecondsSinceEpoch - call.joinedAt!)} · '
            '${context.t('groupCall.participants', args: {'count': count, 'max': call.maxParticipants})}'
        : context.t('call.connecting');
    final self = _Tile(
      name: context.t('common.you'),
      seed: 'me',
      reactionKey: 'me',
      stream: call.hasCamera && call.cameraOn ? call.localStream : null,
      mirror: true,
      speaking: call.speaking,
      muted: call.muted,
      hand: call.handUp,
      connected: true,
    );
    Widget peerTile(GroupPeer p) => _Tile(
          key: ValueKey('tile-${p.key}'),
          name: p.name,
          avatar: p.avatar,
          seed: p.accountId,
          reactionKey: p.key,
          // The sharer's screen has its own view; their tile shows the avatar.
          // Their camera, also one turned on during a voice call.
          stream: p.showsVideo && !p.showsScreen ? p.stream : null,
          speaking: p.speaking,
          connected: p.connected,
          reconnecting: p.reconnecting,
          hand: call.hands.containsKey(p.key),
          pinned: call.pinned == p.key,
          recording: call.recordingKeys.contains(p.key),
          outdated: p.outdated,
          onMenu: call.phase == GroupCallPhase.active ? () => openPeerMenu(p) : null,
        );
    // Large call: the videos shown on a tile of [height] (the others are not sent to us).
    bool shown(GroupPeer p) => !p.outdated && (p.showsVideo || p.showsScreen);
    // Someone records: said for as long as it lasts (also to those who join late).
    final recording = recordingLabel(call.recorderNames, context.lang);
    // A screen someone shares (from a computer).
    GroupPeer? sharer;
    for (final p in peers) {
      if (p.showsScreen) {
        sharer = p;
        break;
      }
    }
    final speakerView = call.speakerView && peers.isNotEmpty;
    final List<Widget> stage;
    if (speakerView) {
      // One big tile (pinned, else a shared screen, else who speaks) and a strip of the others.
      final main = mainTile(pinned: call.pinned, sharer: sharer?.key, active: call.activeSpeaker, present: [for (final p in peers) p.key]);
      final big = call.peers[main]!;
      // Large call: the strip in the order the media server hears them speak.
      final others = [for (final p in peers) if (p.key != main) p];
      if (call.sfu) {
        int rank(GroupPeer p) {
          final i = call.speakerOrder.indexOf(p.key);
          return i < 0 ? call.speakerOrder.length : i;
        }
        others.sort((a, b) => rank(a) - rank(b));
        final size = MediaQuery.sizeOf(context);
        final inStrip = ((size.width - 24) / 104).ceil();
        _reportView({
          if (shown(big)) big.key: size.height * 0.55,
          for (final p in others.take(inStrip))
            if (shown(p)) p.key: 108,
        });
      }
      final rest = [self, for (final p in others) peerTile(p)];
      stage = [
        Expanded(
          child: Padding(
            padding: const EdgeInsets.fromLTRB(12, 8, 12, 0),
            child: big.showsScreen ? _ScreenView(peer: big) : peerTile(big),
          ),
        ),
        SizedBox(
          height: 124,
          child: ListView(
            scrollDirection: Axis.horizontal,
            padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
            children: [for (final t in rest) Padding(padding: const EdgeInsets.only(right: 8), child: SizedBox(width: 96, child: t))],
          ),
        ),
      ];
    } else {
      // A shared screen gets the upper part, shown whole; the tiles move below it.
      var tiles = <Widget>[self, for (final p in peers) peerTile(p)];
      var onScreen = tiles.length;
      // Large call: pages of tiles (the media server sends only the videos of the page shown).
      List<GroupPeer> onPage = peers;
      final pages = call.sfu ? sfuPageCount(tiles.length) : 1;
      final page = call.sfu ? sfuClampPage(_page, tiles.length) : 0;
      if (call.sfu) {
        final all = <GroupPeer?>[null, ...peers];
        final slice = sfuPageOf(all, page);
        onPage = [for (final p in slice) ?p];
        tiles = [for (final p in slice) p == null ? self : peerTile(p)];
        onScreen = tiles.length;
      }
      final columns = sharer != null ? (tiles.length <= 2 ? tiles.length : 3) : (onScreen <= 2 ? 1 : (call.sfu && onScreen > 4 ? 3 : 2));
      stage = [
        if (sharer != null)
          Expanded(
            flex: 3,
            child: Padding(
              padding: const EdgeInsets.fromLTRB(12, 8, 12, 0),
              child: _ScreenView(peer: sharer),
            ),
          ),
        Expanded(
          flex: 2,
          child: LayoutBuilder(builder: (context, box) {
            final rows = (tiles.length / columns).ceil();
            final width = (box.maxWidth - 24 - (columns - 1) * 8) / columns;
            final height = rows == 0 ? box.maxHeight : ((box.maxHeight - 16 - (rows - 1) * 8) / rows).clamp(sharer != null ? 84.0 : 120.0, 600.0);
            if (call.sfu) {
              _reportView({
                if (sharer != null) sharer.key: 720,
                for (final p in onPage)
                  if (shown(p) && p.key != sharer?.key) p.key: height,
              });
            }
            return GridView.count(
              padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
              crossAxisCount: columns,
              mainAxisSpacing: 8,
              crossAxisSpacing: 8,
              childAspectRatio: width / height,
              children: tiles,
            );
          }),
        ),
        if (pages > 1)
          Row(key: const ValueKey('group-call-pages'), mainAxisAlignment: MainAxisAlignment.center, children: [
            IconButton(
              tooltip: context.t('groupCall.large.prevPage'),
              onPressed: page > 0 ? () => setState(() => _page = page - 1) : null,
              icon: Transform.rotate(angle: 3.1416, child: AppIcon('chevron', size: 22, color: _fg.withValues(alpha: page > 0 ? 1 : 0.35))),
            ),
            Text(context.t('groupCall.large.page', args: {'page': page + 1, 'pages': pages}), style: ts(13.5, color: _fg)),
            IconButton(
              tooltip: context.t('groupCall.large.nextPage'),
              onPressed: page < pages - 1 ? () => setState(() => _page = page + 1) : null,
              icon: AppIcon('chevron', size: 22, color: _fg.withValues(alpha: page < pages - 1 ? 1 : 0.35)),
            ),
          ]),
      ];
    }
    final active = call.phase == GroupCallPhase.active;
    return Material(
      color: Colors.black,
      child: Stack(fit: StackFit.expand, children: [
        _background(context),
        SafeArea(
          child: Column(children: [
            if (recording != null) _RecordingBanner(text: recording),
            LobbyRequests(conversationId: call.conversationId),
            CaptureRequest(call: call),
            // Minimize (the call goes on in a bar on top of the app) and the group's chat;
            // on the right the layout (grid or speaker).
            Padding(
              padding: const EdgeInsets.only(left: 6, top: 6, right: 6),
              child: Row(children: [
                IconButton(
                  key: const ValueKey('group-call-minimize'),
                  tooltip: context.t('mobile.call.minimize'),
                  onPressed: () => groupCallMinimized.value = true,
                  icon: Transform.rotate(angle: 1.5708, child: const AppIcon('chevron', size: 26, color: _fg)),
                ),
                IconButton(
                  key: const ValueKey('group-call-chat'),
                  tooltip: context.t('call.chat'),
                  onPressed: () {
                    groupCallMinimized.value = true;
                    openChat(call.conversationId);
                  },
                  icon: const AppIcon('chat', size: 24, color: _fg),
                ),
                // Shares this phone's screen with everyone (Android).
                if (ScreenShare.supported && call.phase == GroupCallPhase.active)
                  IconButton(
                    key: const ValueKey('group-call-share-screen'),
                    tooltip: context.t(call.screenOn ? 'call.stopSharing' : 'call.shareScreen'),
                    onPressed: () => unawaited(call.screenOn ? stopGroupScreenShare() : startGroupScreenShare()),
                    icon: AppIcon('screenshare', size: 24, color: call.screenOn ? context.tk.accent : _fg),
                  ),
                const Spacer(),
                TextButton.icon(
                  key: const ValueKey('group-call-layout'),
                  onPressed: () => setGroupSpeakerView(!call.speakerView),
                  icon: AppIcon(call.speakerView ? 'users' : 'user', size: 18, color: _fg),
                  label: Text(
                      context.t(call.sfu
                          ? (call.speakerView ? 'groupCall.large.gridView' : 'groupCall.large.speakerView')
                          : (call.speakerView ? 'groupCall.layoutGrid' : 'groupCall.layoutSpeaker')),
                      style: ts(13.5, color: _fg)),
                ),
              ]),
            ),
            Padding(padding: const EdgeInsets.fromLTRB(20, 0, 20, 8), child: Column(mainAxisSize: MainAxisSize.min, children: [
              _header(context, status, mono: call.joinedAt != null),
              GroupCapturePrivacyLine(call: call),
            ])),
            if (call.screenOn)
              Padding(
                padding: const EdgeInsets.fromLTRB(20, 0, 20, 8),
                child: ScreenShareNotice(
                  key: const ValueKey('group-call-sharing'),
                  text: context.t('call.sharingScreen'),
                  action: context.t('call.stopSharing'),
                  onAction: () => unawaited(stopGroupScreenShare()),
                ),
              ),
            RaisedHands(call: call),
            if (active && call.videoReduced) const _VideoReducedNotice(),
            ...stage,
            if (active && peers.isEmpty)
              Padding(
                padding: const EdgeInsets.only(bottom: 6),
                child: Text(context.t('groupCall.waiting'), style: ts(14, color: _fg.withValues(alpha: 0.75))),
              ),
            // Hand and reactions: a row of their own, the call's buttons stay where they were.
            Padding(
              padding: const EdgeInsets.fromLTRB(8, 10, 8, 0),
              child: Row(mainAxisAlignment: MainAxisAlignment.center, children: [
                _Pill(
                  key: const ValueKey('group-call-hand'),
                  icon: 'hand',
                  label: context.t(call.handUp ? 'groupCall.lowerHand' : 'groupCall.raiseHand'),
                  on: call.handUp,
                  onTap: active ? () => unawaited(toggleGroupHand()) : null,
                ),
                const SizedBox(width: 10),
                _Pill(
                  key: const ValueKey('group-call-react'),
                  icon: 'smile',
                  label: context.t('call.reactions'),
                  onTap: active ? () => openReactions((e) => unawaited(sendGroupReaction(e))) : null,
                ),
                // With video the row below has no room for the audio output: its small button.
                if (call.video || (call.hasCamera && call.cameraOn)) ...[
                  const SizedBox(width: 10),
                  const AudioOutputBarButton(key: ValueKey('group-call-audio-output')),
                ],
              ]),
            ),
            Padding(
              padding: const EdgeInsets.fromLTRB(8, 12, 8, 24),
              child: Row(mainAxisAlignment: MainAxisAlignment.spaceEvenly, children: [
                CallButton(
                  icon: call.muted ? 'micoff' : 'mic',
                  label: context.t(call.muted ? 'call.unmute' : 'call.mute'),
                  on: call.muted,
                  onTap: toggleGroupMute,
                ),
                // In a voice call the first press turns our camera on (state/group_calls.dart).
                CallButton(
                  icon: call.cameraOn || !call.video ? 'video' : 'videooff',
                  label: context.t(call.cameraOn ? 'call.cameraOff' : 'call.cameraOn'),
                  on: call.video && !call.cameraOn,
                  onTap: call.cameraStarting || (!call.hasCamera && call.phase != GroupCallPhase.active) ? null : toggleGroupCamera,
                ),
                if (call.hasCamera && call.cameraOn)
                  CallButton(icon: 'refresh', label: context.t('mobile.call.flip'), onTap: () => unawaited(switchGroupCamera())),
                if (!call.video && !(call.hasCamera && call.cameraOn))
                  const AudioOutputButton(),
                VoiceFxButton(
                  effect: call.voiceEffect,
                  denoise: call.denoise,
                  enabled: call.phase == GroupCallPhase.active,
                  onChange: ({effect, denoise}) => unawaited(setGroupVoiceEffect(effect: effect, denoise: denoise)),
                ),
                CallButton(icon: 'phone', rotate: true, label: context.t('groupCall.leave'), bg: _danger, onTap: () => unawaited(leaveGroupCall())),
              ]),
            ),
          ]),
        ),
        RecordingConsent(call: call),
      ]),
    );
  }
}

/// A small toggle of the call screen (raise hand, reactions).
class _Pill extends StatelessWidget {
  const _Pill({super.key, required this.icon, required this.label, this.on = false, this.onTap});

  final String icon;
  final String label;
  final bool on;
  final VoidCallback? onTap;

  @override
  Widget build(BuildContext context) {
    final fg = on ? const Color(0xFF0B1210) : _fg;
    return Opacity(
      opacity: onTap == null ? 0.45 : 1,
      child: Material(
        color: on ? _fg : Colors.white.withValues(alpha: 0.14),
        borderRadius: BorderRadius.circular(999),
        child: InkWell(
          borderRadius: BorderRadius.circular(999),
          onTap: onTap,
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 8),
            child: Row(mainAxisSize: MainAxisSize.min, children: [
              AppIcon(icon, size: 18, color: fg),
              const SizedBox(width: 6),
              Text(label, style: ts(13.5, weight: 600, color: fg)),
            ]),
          ),
        ),
      ),
    );
  }
}

/// The video we send is reduced (resolution / frame rate) because of a weak connection
/// (state/call_video.dart).
class _VideoReducedNotice extends StatelessWidget {
  const _VideoReducedNotice();

  @override
  Widget build(BuildContext context) {
    const fg = Color(0xFFFFD27A);
    return Padding(
      key: const ValueKey('group-call-video-reduced'),
      padding: const EdgeInsets.only(bottom: 8, left: 24, right: 24),
      child: Semantics(
        liveRegion: true,
        child: Container(
          padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 6),
          decoration: BoxDecoration(color: const Color(0xFFF5A623).withValues(alpha: 0.2), borderRadius: BorderRadius.circular(999)),
          child: Row(mainAxisSize: MainAxisSize.min, children: [
            const AppIcon('alert', size: 14, color: fg),
            const SizedBox(width: 6),
            Flexible(child: Text(context.t('call.quality.videoReduced'), textAlign: TextAlign.center, style: ts(12.5, color: fg))),
          ]),
        ),
      ),
    );
  }
}

/// "● Ana is recording this call": red, across the top, for as long as anyone records.
class _RecordingBanner extends StatelessWidget {
  const _RecordingBanner({required this.text});

  final String text;

  @override
  Widget build(BuildContext context) {
    return Semantics(
      liveRegion: true,
      child: Container(
        key: const ValueKey('call-recording'),
        width: double.infinity,
        color: _danger,
        padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 9),
        child: Row(mainAxisAlignment: MainAxisAlignment.center, children: [
          Container(width: 10, height: 10, decoration: const BoxDecoration(color: Colors.white, shape: BoxShape.circle)),
          const SizedBox(width: 8),
          Flexible(child: Text(text, textAlign: TextAlign.center, style: ts(13.5, weight: 700, color: Colors.white))),
        ]),
      ),
    );
  }
}

/// The screen a participant shares: the whole picture (not cropped), with whose it is.
class _ScreenView extends StatelessWidget {
  const _ScreenView({required this.peer});

  final GroupPeer peer;

  @override
  Widget build(BuildContext context) {
    return Container(
      decoration: BoxDecoration(color: Colors.black, borderRadius: BorderRadius.circular(16)),
      clipBehavior: Clip.antiAlias,
      child: Stack(fit: StackFit.expand, children: [
        CallStreamView(stream: peer.stream!, cover: false),
        Positioned(
          left: 8,
          bottom: 8,
          right: 8,
          child: Align(
            alignment: Alignment.centerLeft,
            child: Container(
              padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 5),
              decoration: BoxDecoration(color: Colors.black.withValues(alpha: 0.55), borderRadius: BorderRadius.circular(999)),
              child: Row(mainAxisSize: MainAxisSize.min, children: [
                const AppIcon('screen', size: 14, color: _fg),
                const SizedBox(width: 6),
                Flexible(
                  child: Text(
                    context.t('call.peerScreen', args: {'name': peer.name}),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: ts(12.5, color: _fg),
                  ),
                ),
              ]),
            ),
          ),
        ),
      ]),
    );
  }
}

class _Tile extends StatelessWidget {
  const _Tile({
    super.key,
    required this.name,
    this.avatar,
    required this.seed,
    this.stream,
    this.mirror = false,
    required this.speaking,
    this.muted = false,
    required this.connected,
    this.reconnecting = false,
    this.recording = false,
    required this.reactionKey,
    this.hand = false,
    this.pinned = false,
    this.outdated = false,
    this.onMenu,
  });

  final String name;
  final String? avatar;
  final String seed;
  final MediaStream? stream;
  final bool mirror;
  final bool speaking;
  final bool muted;
  final bool connected;
  /// Was connected and is being restored.
  final bool reconnecting;
  /// This participant records the call (red dot on the tile).
  final bool recording;
  /// Whose reactions float over the tile ("me", or the participant's key).
  final String reactionKey;
  /// Their hand is raised.
  final bool hand;
  /// Pinned as the big tile of the speaker view.
  final bool pinned;
  /// Large call: their app is too old to take part.
  final bool outdated;
  /// Pin, ask to mute, remove (long press or the tile's button).
  final VoidCallback? onMenu;

  @override
  Widget build(BuildContext context) {
    return GestureDetector(
      onLongPress: onMenu,
      child: Container(
      decoration: BoxDecoration(
        color: ChatTokens.of(context).callTile,
        borderRadius: BorderRadius.circular(16),
        border: Border.all(color: speaking ? _speakingColor : Colors.transparent, width: 3),
      ),
      clipBehavior: Clip.antiAlias,
      child: Stack(fit: StackFit.expand, children: [
        if (stream != null)
          CallStreamView(stream: stream!, mirror: mirror, cover: true)
        else
          Center(child: Avatar(name: name, path: avatar, seed: seed, size: 64)),
        if (hand || pinned)
          Positioned(
            top: 6,
            left: 6,
            child: Row(mainAxisSize: MainAxisSize.min, children: [
              if (hand)
                Container(
                  key: const ValueKey('tile-hand'),
                  padding: const EdgeInsets.all(4),
                  decoration: BoxDecoration(color: const Color(0xFFF5B841), borderRadius: BorderRadius.circular(999)),
                  child: Semantics(label: context.t('groupCall.raiseHand'), child: const AppIcon('hand', size: 16, color: Color(0xFF0B1210))),
                ),
              if (pinned) ...[
                const SizedBox(width: 4),
                Container(
                  padding: const EdgeInsets.all(4),
                  decoration: BoxDecoration(color: Colors.black.withValues(alpha: 0.55), borderRadius: BorderRadius.circular(999)),
                  child: const AppIcon('pin', size: 14, color: _fg),
                ),
              ],
            ]),
          ),
        if (onMenu != null)
          Positioned(
            top: 0,
            right: recording ? 22 : 0,
            child: IconButton(
              tooltip: name,
              visualDensity: VisualDensity.compact,
              onPressed: onMenu,
              icon: const AppIcon('more', size: 18, color: _fg),
            ),
          ),
        // Reactions float over the tile for a few seconds.
        Positioned(
          left: 6,
          right: 6,
          bottom: 34,
          child: FloatingReactions(source: groupCallReactions, senders: {reactionKey}, size: 26),
        ),
        if (recording)
          Positioned(
            top: 8,
            right: 8,
            child: Semantics(
              label: context.t('mobile.conf.recordingDot'),
              child: Container(
                key: const ValueKey('tile-recording'),
                width: 14,
                height: 14,
                decoration: BoxDecoration(color: _danger, shape: BoxShape.circle, border: Border.all(color: Colors.white, width: 2)),
              ),
            ),
          ),
        Positioned(
          left: 8,
          bottom: 8,
          right: 8,
          child: Align(
            alignment: Alignment.centerLeft,
            child: Container(
              padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 3),
              decoration: BoxDecoration(color: Colors.black.withValues(alpha: 0.55), borderRadius: BorderRadius.circular(8)),
              child: Row(mainAxisSize: MainAxisSize.min, children: [
                Flexible(child: Text(name, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(12.5, color: _fg))),
                if (muted) ...[const SizedBox(width: 6), const AppIcon('micoff', size: 13, color: _fg)],
                if (outdated) ...[
                  const SizedBox(width: 6),
                  Flexible(
                    child: Text(context.t('groupCall.large.outdated'),
                        key: const ValueKey('tile-outdated'),
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: ts(11.5, color: const Color(0xFFFFD27A))),
                  ),
                ] else if (!connected) ...[
                  const SizedBox(width: 6),
                  Text(context.t(reconnecting ? 'call.reconnecting' : 'call.connecting'), style: ts(11.5, color: _fg.withValues(alpha: 0.7))),
                ],
              ]),
            ),
          ),
        ),
      ]),
      ),
    );
  }
}

/// "Call in progress — Join" at the top of a group conversation.
class GroupCallBanner extends StatefulWidget {
  const GroupCallBanner({super.key, required this.conversationId});
  final String conversationId;

  @override
  State<GroupCallBanner> createState() => _GroupCallBannerState();
}

class _GroupCallBannerState extends State<GroupCallBanner> {
  @override
  void initState() {
    super.initState();
    unawaited(refreshGroupCall(widget.conversationId));
  }

  @override
  void didUpdateWidget(GroupCallBanner old) {
    super.didUpdateWidget(old);
    if (old.conversationId != widget.conversationId) unawaited(refreshGroupCall(widget.conversationId));
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return ValueListenableBuilder<Map<String, GroupCallInfo>>(
      valueListenable: groupCallsOngoing,
      builder: (context, ongoing, _) => ValueListenableBuilder<GroupCallUi?>(
        valueListenable: groupCallState,
        builder: (context, mine, _) => ValueListenableBuilder<CallSettings>(
          valueListenable: callSettings,
          builder: (context, settings, _) {
          final info = ongoing[widget.conversationId];
          if (info == null || info.ended || info.joined || mine?.conversationId == widget.conversationId) {
            return const SizedBox.shrink();
          }
          // A group admin took us out of this call: it is shown, without a way back in.
          if (info.removed) {
            return Material(
              color: t.accent.withValues(alpha: 0.12),
              child: Padding(
                padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 10),
                child: Row(children: [
                  AppIcon(info.video ? 'video' : 'phone', size: 17, color: t.muted),
                  const SizedBox(width: 10),
                  Expanded(child: Text(context.t('groupCall.removedBanner'), style: ts(14, color: t.ink))),
                ]),
              ),
            );
          }
          final count = info.participants.length;
          final full = count >= info.maxParticipants;
          final busy = callState.value != null || mine != null;
          // Calls turned off in Settings → Privacy: the call is shown but cannot be joined.
          final off = !settings.allowCalls;
          return Material(
            color: t.accent.withValues(alpha: 0.12),
            child: InkWell(
              onTap: full || busy || off
                  ? null
                  : () => openPreJoin(widget.conversationId, video: info.video && count < videoSuggestedMax),
              child: Padding(
                padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 10),
                child: Row(children: [
                  AppIcon(info.video ? 'video' : 'phone', size: 17, color: t.accentText),
                  const SizedBox(width: 10),
                  Expanded(
                    child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                      Text(
                        full ? context.t('groupCall.bannerFull') : context.t('groupCall.banner', count: count),
                        style: ts(14, color: t.ink),
                      ),
                      if (off) Text(context.t('call.callsOffBanner'), style: ts(12.5, color: t.muted)),
                    ]),
                  ),
                  if (!full && !off) Text(context.t('groupCall.join'), style: ts(14, weight: 700, color: t.accentText)),
                ]),
              ),
            ),
          );
          },
        ),
      ),
    );
  }
}
