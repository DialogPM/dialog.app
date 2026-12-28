// What the app draws inside the system's picture-in-picture window during a video call
// (Android, services/call_pip.dart): only the other side's picture (state/call_pip.dart), over
// everything else; the window's own buttons mute and hang up.

import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';

import '../../services/call_pip.dart';
import '../../state/call_pip.dart';
import '../../state/calls.dart';
import '../../state/group_calls.dart';
import '../../theme/app_theme.dart';
import 'call_screen.dart' show CallStreamView;

class CallPipView extends StatelessWidget {
  const CallPipView({super.key});

  @override
  Widget build(BuildContext context) {
    // iOS draws its window itself from the video track.
    if (kIsWeb || !Platform.isAndroid) return const SizedBox.shrink();
    return ListenableBuilder(
      listenable: Listenable.merge([CallPip.open, callState, groupCallState]),
      builder: (context, _) {
        if (!CallPip.open.value) return const SizedBox.shrink();
        final source = pipSourceOf(callState.value, groupCallState.value);
        return ColoredBox(
          color: Colors.black,
          child: source == null
                // The picture stopped (camera turned off): whose call it is.
                ? Center(
                    child: Padding(
                      padding: const EdgeInsets.all(8),
                      child: Text(
                        callState.value?.peerName ?? groupCallState.value?.title ?? '',
                        maxLines: 2,
                        overflow: TextOverflow.ellipsis,
                        textAlign: TextAlign.center,
                        style: ts(14, color: Colors.white),
                      ),
                    ),
                  )
                : CallStreamView(stream: source.stream, cover: !source.screen, version: source.version),
        );
      },
    );
  }
}
