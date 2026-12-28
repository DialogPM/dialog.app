// Standard quality videos (state/media_settings.dart): the phone's own encoder shrinks a large
// video to 720p before it is sent, on "dialog/video" (iPhone: AppDelegate.swift; Android:
// VideoShrink.kt). If shrinking fails, or the result is not smaller, the original is sent, as in
// high quality.

import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

import '../app/globals.dart';
import 'files.dart';
import 'media.dart';

/// Videos smaller than this are sent as they are.
const shrinkVideoAbove = 8 * 1024 * 1024;

const _channel = MethodChannel('dialog/video');

/// This platform can shrink videos.
bool get canShrinkVideos => isMobilePlatform;

/// The shrinking of the videos of one send: its progress, and stopping it.
class ShrinkJob {
  /// Of the video being shrunk, 0 to 1.
  final progress = ValueNotifier<double>(0);

  /// The user wants the originals: what is left is not shrunk.
  bool original = false;

  /// The user gave the send up.
  bool cancelled = false;

  bool get stopped => original || cancelled;

  void sendOriginal() {
    original = true;
    unawaited(_stop());
  }

  void cancel() {
    cancelled = true;
    unawaited(_stop());
  }

  Future<void> _stop() async {
    try {
      await _channel.invokeMethod<void>('cancel');
    } catch (_) {}
  }

  void dispose() => progress.dispose();
}

/// A 720p copy of [f] (a temporary file, to discard with the picked ones), or null to send [f].
Future<PickedFile?> shrinkVideo(PickedFile f, ShrinkJob job) async {
  if (!canShrinkVideos || job.stopped || (f.size ?? 0) <= shrinkVideoAbove) return null;
  final name = '${f.name.replaceAll(RegExp(r'\.[^.]*$'), '')}.mp4';
  final out = await appTempPath(name);
  job.progress.value = 0;
  final timer = Timer.periodic(const Duration(milliseconds: 300), (t) async {
    try {
      final p = await _channel.invokeMethod<double>('progress') ?? 0;
      if (t.isActive && p > job.progress.value) job.progress.value = p.clamp(0, 1);
    } catch (_) {}
  });
  try {
    // Stopped while the name was being made: the native side has nothing to cancel yet.
    final ok = !job.stopped && (await _channel.invokeMethod<bool>('shrink', {'input': f.path, 'output': out}) ?? false);
    final size = ok ? await File(out).length() : 0;
    if (ok && !job.stopped && size > 0 && size < (f.size ?? 0)) return PickedFile(path: out, name: name, mime: 'video/mp4', size: size);
  } catch (_) {
    // The original goes.
  } finally {
    timer.cancel();
  }
  await deleteTempCopy(out);
  return null;
}
