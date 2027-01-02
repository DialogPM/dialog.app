// Standard quality videos (state/media_settings.dart): the phone's own encoder shrinks a large
// video to 720p before it is sent, on "dialog/video" (iPhone: AppDelegate.swift; Android:
// VideoShrink.kt). If shrinking fails, or the result is not smaller, the original is sent, as in
// high quality. The video of a story goes the same way, always, and can be cut ([cutStoryVideo]).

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
  final size = await _shrink(f.path, out, job);
  if (size > 0 && size < (f.size ?? 0)) return PickedFile(path: out, name: name, mime: 'video/mp4', size: size);
  // The original goes.
  await deleteTempCopy(out);
  return null;
}

/// The video of a story made of [f]: 720p H.264 / AAC, which every app can play (a phone may film
/// in HEVC, which many computers cannot), at most [maxBytes], without the original's metadata.
/// [from] and [to]: the piece to keep, the whole when null. A temporary file to discard, or null
/// when it was given up or the phone cannot do it.
Future<PickedFile?> cutStoryVideo(PickedFile f, ShrinkJob job, {required int maxBytes, Duration? from, Duration? to}) async {
  const name = 'story.mp4';
  final out = await appTempPath(name);
  final size = await _shrink(f.path, out, job, {'always': true, 'maxBytes': maxBytes, 'startMs': ?from?.inMilliseconds, 'endMs': ?to?.inMilliseconds});
  if (size > 0 && size <= maxBytes) return PickedFile(path: out, name: name, mime: 'video/mp4', size: size);
  await deleteTempCopy(out);
  return null;
}

/// Writes the shrunk [input] to [out] and answers its size; 0 when it failed or was stopped.
Future<int> _shrink(String input, String out, ShrinkJob job, [Map<String, Object> how = const {}]) async {
  job.progress.value = 0;
  final timer = Timer.periodic(const Duration(milliseconds: 300), (t) async {
    try {
      final p = await _channel.invokeMethod<double>('progress') ?? 0;
      if (t.isActive && p > job.progress.value) job.progress.value = p.clamp(0, 1);
    } catch (_) {}
  });
  try {
    // Stopped while the name was being made: the native side has nothing to cancel yet.
    final ok = !job.stopped && (await _channel.invokeMethod<bool>('shrink', {'input': input, 'output': out, ...how}) ?? false);
    return ok && !job.stopped ? await File(out).length() : 0;
  } catch (_) {
    return 0;
  } finally {
    timer.cancel();
  }
}
