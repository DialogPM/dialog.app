// The audio output of the call screens (1:1 and group): the button and the list of routes
// (state/audio_route.dart). With only the earpiece and the loudspeaker the button toggles the
// loudspeaker, as it always did; once a headset is connected it opens the list instead, the
// button showing where the sound goes.

import 'dart:async';

import 'package:flutter/material.dart';

import '../../l10n/i18n.dart';
import '../../state/audio_route.dart';
import '../../state/calls.dart' show callState;
import '../../state/group_calls.dart' show groupCallState;
import '../../theme/app_theme.dart';
import '../../theme/tokens.dart';
import '../../widgets/app_icon.dart';
import 'call_screen.dart' show CallButton;

const _fg = Color(0xFFF3F7F5);
const _accept = Color(0xFF2FB36D);

/// The open list of routes (drawn by [AudioOutputPanelLayer]). The call screens sit above the
/// app's navigator, so the list is part of their own layer, not a route.
final _panel = ValueNotifier<bool>(false);

String audioRouteIcon(AudioRouteKind kind) => switch (kind) {
      AudioRouteKind.earpiece => 'phone',
      AudioRouteKind.speaker => 'speaker',
      AudioRouteKind.bluetooth => 'bluetooth',
      AudioRouteKind.wired => 'headphones',
    };

String _kindLabel(BuildContext context, AudioRouteKind kind) => context.t(switch (kind) {
      AudioRouteKind.earpiece => 'mobile.call.earpiece',
      AudioRouteKind.speaker => 'mobile.call.speaker',
      AudioRouteKind.bluetooth => 'mobile.call.bluetooth',
      AudioRouteKind.wired => 'mobile.call.headphones',
    });

/// What the button shows: the loudspeaker toggle, or where the sound goes now.
({String icon, String label, bool on}) _look(BuildContext context, AudioRoutesState s) {
  if (!s.hasExternal) {
    return (icon: 'speaker', label: context.t('mobile.call.speaker'), on: s.current?.kind == AudioRouteKind.speaker);
  }
  final kind = s.current?.kind ?? AudioRouteKind.earpiece;
  return (icon: audioRouteIcon(kind), label: _kindLabel(context, kind), on: kind != AudioRouteKind.earpiece);
}

void _press() {
  if (audioOutput.state.value.hasExternal) {
    _panel.value = true;
  } else {
    unawaited(audioOutput.toggleSpeaker());
  }
}

/// The button of the call screens.
class AudioOutputButton extends StatelessWidget {
  const AudioOutputButton({super.key});

  @override
  Widget build(BuildContext context) {
    return ValueListenableBuilder(
      valueListenable: audioOutput.state,
      builder: (context, s, _) {
        final look = _look(context, s);
        return CallButton(icon: look.icon, label: look.label, on: look.on, onTap: _press);
      },
    );
  }
}

/// The small round button of the ongoing-call bars (a minimized call).
class AudioOutputBarButton extends StatelessWidget {
  const AudioOutputBarButton({super.key});

  @override
  Widget build(BuildContext context) {
    return ValueListenableBuilder(
      valueListenable: audioOutput.state,
      builder: (context, s, _) {
        final look = _look(context, s);
        return Semantics(
          button: true,
          label: look.label,
          child: InkResponse(
            onTap: _press,
            radius: 22,
            child: Container(
              width: 36,
              height: 36,
              decoration: BoxDecoration(color: Colors.white.withValues(alpha: look.on ? 0.32 : 0.14), shape: BoxShape.circle),
              alignment: Alignment.center,
              child: AppIcon(look.icon, size: 18, color: _fg),
            ),
          ),
        );
      },
    );
  }
}

/// The list of routes over the call screen (a scrim and a sheet at the bottom).
class AudioOutputPanelLayer extends StatelessWidget {
  const AudioOutputPanelLayer({super.key});

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: Listenable.merge([_panel, audioOutput.state, callState, groupCallState]),
      builder: (context, _) {
        if (!_panel.value) return const SizedBox.shrink();
        // Closed with the call.
        if (callState.value == null && groupCallState.value == null) {
          WidgetsBinding.instance.addPostFrameCallback((_) => _panel.value = false);
          return const SizedBox.shrink();
        }
        void close() => _panel.value = false;
        final s = audioOutput.state.value;
        Widget row(AudioRoute r) {
          final selected = s.current != null && s.current!.same(r);
          final kind = _kindLabel(context, r.kind);
          // A Bluetooth headset by its own name, "Bluetooth" under it.
          final named = r.kind == AudioRouteKind.bluetooth && r.name.isNotEmpty;
          return InkWell(
            onTap: () {
              close();
              unawaited(audioOutput.select(r));
            },
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 22, vertical: 13),
              child: Row(children: [
                SizedBox(width: 28, child: Center(child: AppIcon(audioRouteIcon(r.kind), size: 20, color: _fg))),
                const SizedBox(width: 14),
                Expanded(
                  child: Column(crossAxisAlignment: CrossAxisAlignment.start, mainAxisSize: MainAxisSize.min, children: [
                    Text(named ? r.name : kind,
                        maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(16, weight: selected ? 700 : 500, color: _fg)),
                    if (named) Text(kind, style: ts(12.5, color: _fg.withValues(alpha: 0.6))),
                  ]),
                ),
                if (selected) const AppIcon('check', size: 18, color: _accept),
              ]),
            ),
          );
        }

        return Positioned.fill(
          child: Stack(children: [
            Positioned.fill(child: GestureDetector(onTap: close, child: const ColoredBox(color: Color(0x88000000)))),
            Align(
              alignment: Alignment.bottomCenter,
              child: Material(
                color: ChatTokens.of(context).callSheet,
                borderRadius: const BorderRadius.vertical(top: Radius.circular(22)),
                child: SafeArea(
                  top: false,
                  child: Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                    Padding(
                      padding: const EdgeInsets.fromLTRB(22, 16, 22, 4),
                      child: Text(context.t('mobile.call.audioOutput').toUpperCase(),
                          style: ts(12, weight: 700, color: _fg.withValues(alpha: 0.6), letterSpacing: 1)),
                    ),
                    for (final r in s.available) row(r),
                    const SizedBox(height: 10),
                  ]),
                ),
              ),
            ),
          ]),
        );
      },
    );
  }
}
