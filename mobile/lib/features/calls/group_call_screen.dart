// Group call UI (port of app/src/features/calls/GroupCallScreen.tsx): ringing (join / decline),
// then a grid of participants with video tiles or avatars and a speaking ring, plus the
// "call in progress" banner shown in the group conversation.

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_webrtc/flutter_webrtc.dart';

import '../../app/nav.dart' show openChat;
import '../../core/backend.dart';
import '../../l10n/i18n.dart';
import '../../state/call_settings.dart' show callSettings;
import '../../state/calls.dart' show callState;
import '../../state/events.dart' show appInForeground;
import '../../state/group_calls.dart';
import '../../theme/app_theme.dart';
import '../../util/conference.dart';
import '../../util/format.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/ui.dart';
import 'call_screen.dart';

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
/// mute / speaker / leave. Tapping it reopens the call screen.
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
      color: Color.lerp(context.tk.accent, const Color(0xFF0B1210), 0.55),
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
              icon('speaker', () => unawaited(toggleGroupSpeaker()), bg: call.speaker ? Colors.white.withValues(alpha: 0.32) : null,
                  label: context.t('mobile.call.speaker')),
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
            colors: [Color.lerp(context.tk.accent, const Color(0xFF0D1714), 0.62)!, const Color(0xFF0B1210)],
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
    final tiles = <Widget>[
      _Tile(
        name: context.t('common.you'),
        seed: 'me',
        stream: call.hasCamera && call.cameraOn ? call.localStream : null,
        mirror: true,
        speaking: call.speaking,
        muted: call.muted,
        connected: true,
      ),
      for (final p in peers)
        _Tile(
          name: p.name,
          avatar: p.avatar,
          seed: p.accountId,
          // The sharer's screen has its own view above; their tile shows the avatar.
          // Their camera, also one turned on during a voice call.
          stream: p.showsVideo && !p.showsScreen ? p.stream : null,
          speaking: p.speaking,
          connected: p.connected,
          recording: call.recordingKeys.contains(p.key),
        ),
    ];
    // Someone records: said for as long as it lasts (also to those who join late).
    final recording = recordingLabel(call.recorderNames, context.lang);
    // A screen someone shares (from a computer) gets the upper part, shown whole; the tiles
    // move below it.
    GroupPeer? sharer;
    for (final p in peers) {
      if (p.showsScreen) {
        sharer = p;
        break;
      }
    }
    final columns = sharer != null ? (tiles.length <= 2 ? tiles.length : 3) : (count <= 2 ? 1 : 2);
    return Material(
      color: Colors.black,
      child: Stack(fit: StackFit.expand, children: [
        _background(context),
        SafeArea(
          child: Column(children: [
            if (recording != null) _RecordingBanner(text: recording),
            // Minimize (the call goes on in a bar on top of the app) and the group's chat.
            Align(
              alignment: Alignment.centerLeft,
              child: Padding(
                padding: const EdgeInsets.only(left: 6, top: 6),
                child: Row(mainAxisSize: MainAxisSize.min, children: [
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
                ]),
              ),
            ),
            Padding(padding: const EdgeInsets.fromLTRB(20, 0, 20, 8), child: _header(context, status, mono: call.joinedAt != null)),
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
            if (call.phase == GroupCallPhase.active && peers.isEmpty)
              Padding(
                padding: const EdgeInsets.only(bottom: 6),
                child: Text(context.t('groupCall.waiting'), style: ts(14, color: _fg.withValues(alpha: 0.75))),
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
                  CallButton(icon: 'speaker', label: context.t('mobile.call.speaker'), on: call.speaker, onTap: () => unawaited(toggleGroupSpeaker())),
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
      ]),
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
    required this.name,
    this.avatar,
    required this.seed,
    this.stream,
    this.mirror = false,
    required this.speaking,
    this.muted = false,
    required this.connected,
    this.recording = false,
  });

  final String name;
  final String? avatar;
  final String seed;
  final MediaStream? stream;
  final bool mirror;
  final bool speaking;
  final bool muted;
  final bool connected;
  /// This participant records the call (red dot on the tile).
  final bool recording;

  @override
  Widget build(BuildContext context) {
    return Container(
      decoration: BoxDecoration(
        color: const Color(0xFF121A17),
        borderRadius: BorderRadius.circular(16),
        border: Border.all(color: speaking ? _speakingColor : Colors.transparent, width: 3),
      ),
      clipBehavior: Clip.antiAlias,
      child: Stack(fit: StackFit.expand, children: [
        if (stream != null)
          CallStreamView(stream: stream!, mirror: mirror, cover: true)
        else
          Center(child: Avatar(name: name, path: avatar, seed: seed, size: 64)),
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
                if (!connected) ...[
                  const SizedBox(width: 6),
                  Text(context.t('call.connecting'), style: ts(11.5, color: _fg.withValues(alpha: 0.7))),
                ],
              ]),
            ),
          ),
        ),
      ]),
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
                  : () => unawaited(joinGroupCall(widget.conversationId, video: info.video && count < videoSuggestedMax)),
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
