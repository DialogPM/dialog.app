// Capturing the phone's screen for a call (Android 5+, through flutter_webrtc's getDisplayMedia,
// which uses MediaProjection):
//
// 1. the system asks the user, each time, whether to share the screen (Android 14+ also offers a
//    single app);
// 2. the call's foreground service gets the "mediaProjection" type (Android 14 requires it after
//    that answer and before the capture starts, services/ongoing_call.dart);
// 3. the capture starts.
//
// iOS would need a Broadcast Upload Extension (a separate process that receives the screen
// from ReplayKit and hands it to the app): not done, a phone on iOS cannot share its screen.
// While Dialog itself is on screen with "Block screenshots" on, its own window shows black in the
// capture (the other apps show normally).

import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter_webrtc/flutter_webrtc.dart';

import 'ongoing_call.dart';

/// What a request to capture the screen gave.
sealed class ScreenCapture {
  const ScreenCapture();
}

class ScreenCaptured extends ScreenCapture {
  const ScreenCaptured(this.stream);
  final MediaStream stream;
}

/// The user said no in the system's dialog: nothing to tell.
class ScreenCaptureCancelled extends ScreenCapture {
  const ScreenCaptureCancelled();
}

class ScreenCaptureFailed extends ScreenCapture {
  const ScreenCaptureFailed();
}

class ScreenShare {
  ScreenShare._();

  /// This phone can share its screen in a call.
  static bool get supported => !kIsWeb && Platform.isAndroid;

  static Future<ScreenCapture> capture() async {
    if (!supported) return const ScreenCaptureFailed();
    try {
      if (!await Helper.requestCapturePermission()) return const ScreenCaptureCancelled();
    } catch (e) {
      debugPrint('screen capture permission: $e');
      return const ScreenCaptureFailed();
    }
    if (!await OngoingCall.screenCapture(true)) return const ScreenCaptureFailed();
    try {
      final stream = await navigator.mediaDevices.getDisplayMedia({'audio': false, 'video': true});
      if (stream.getVideoTracks().isEmpty) {
        await stream.dispose();
        await OngoingCall.screenCapture(false);
        return const ScreenCaptureFailed();
      }
      return ScreenCaptured(stream);
    } catch (e) {
      debugPrint('screen capture: $e');
      await OngoingCall.screenCapture(false);
      return const ScreenCaptureFailed();
    }
  }

  /// The capture of [stream] is over: stops it and gives the service its call types back.
  static Future<void> stop(MediaStream stream) async {
    for (final t in stream.getTracks()) {
      await t.stop().catchError((_) {});
    }
    await stream.dispose().catchError((_) {});
    await OngoingCall.screenCapture(false);
  }
}
