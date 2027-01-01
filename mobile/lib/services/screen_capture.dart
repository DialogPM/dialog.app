// Screenshot notices (core: crates/chat-core/src/engine/screen_capture.rs).
//
// The native side (channel "dialog/screen_capture") says when it saw a capture:
// * iOS (AppDelegate.swift): a screenshot (`userDidTakeScreenshotNotification`, after the
//   fact) and the screen starting to be recorded, mirrored or sent over AirPlay
//   (`UIScreen.capturedDidChangeNotification`). A recording is not reported while "Block
//   screenshots" is on, since the app then covers its whole window for the recording. A
//   screenshot is reported either way: keeping the app out of screenshots relies on
//   undocumented UIKit behaviour, so the app cannot be sure the picture is black.
// * Android 14 and newer (DialogActivity.kt): screenshots
//   (`Activity.registerScreenCaptureCallback`), not recordings. Not reported while the window is
//   FLAG_SECURE ("Block screenshots", on by default, and always while a view-once message is
//   open): the system then refuses the screenshot and nothing was captured. Older Android
//   versions have no reliable signal: nothing is reported.
//
// Here the chat on screen is worked out: an open view-once viewer (and its chat), else the
// conversation open in the foreground; and a call without captures (state/calls.dart). The core decides whether that chat is told (always for
// a view-once message, for disappearing messages when the chat's notices are on).

import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

import '../app/globals.dart';
import '../state/calls.dart' show reportCallCapture;

const _channel = MethodChannel('dialog/screen_capture');

String? _viewOnceConversation;
int _viewOnceHolds = 0;

/// Starts listening for captures (once, at startup).
void startScreenCaptureNotices() {
  if (kIsWeb || !(Platform.isIOS || Platform.isAndroid)) return;
  _channel.setMethodCallHandler((call) async {
    if (call.method != 'captured') return;
    final kind = call.arguments == 'recording' ? 'recording' : 'screenshot';
    // In a call without captures the other side is told, whatever chat is behind it.
    reportCallCapture(kind);
    final viewOnce = _viewOnceHolds > 0 ? _viewOnceConversation : null;
    final conversation = viewOnce ?? appData.activeId;
    if (conversation == null) return;
    try {
      await backend.reportScreenCapture(conversation, kind, viewOnce: viewOnce != null);
    } catch (e) {
      debugPrint('screen capture notice: $e');
    }
  });
}

/// A view-once message of [conversationId] is on screen (its viewer) until the returned
/// function is called. Calling it more than once is harmless.
void Function() holdViewOnceOnScreen(String conversationId) {
  _viewOnceHolds++;
  _viewOnceConversation = conversationId;
  var released = false;
  return () {
    if (released) return;
    released = true;
    _viewOnceHolds--;
    if (_viewOnceHolds == 0) _viewOnceConversation = null;
  };
}
