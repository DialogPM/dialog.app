// A still frame of a video, shown on its tile before it is played. Taken by the phone's own
// decoder on "dialog/video" (iPhone: AppDelegate.swift; Android: VideoFrame.kt), at most 320 px,
// and handed back in memory: the frame is never written to disk.
//
// A video being sent carries its frame in the message (features/conversation/send_media.dart).
// For one already on this device without a frame (older messages, other senders' older apps),
// the frame is taken here and kept by the core. The media file is encrypted at rest: it is
// decrypted into memory and the system decoder reads it from there, so no plaintext copy of the
// video is written for this. A video too large for that gets its frame when it is played, from
// the copy the viewer has open anyway (features/conversation/video_viewer.dart).

import 'dart:async';
import 'dart:convert';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

import '../app/globals.dart';
import '../core/models.dart';

/// Larger videos are not decrypted into memory for a frame. The file crosses from the core as
/// base64 and is copied to the native side, several times its size in memory at once: more than
/// this risks being killed on a small phone, and stutters.
const kMaxFrameSource = 24 * 1024 * 1024;

const _channel = MethodChannel('dialog/video');

/// The native side gives up by itself after 4 s where it can; this is for where it cannot.
const _frameTimeout = Duration(seconds: 5);

class VideoFrame {
  const VideoFrame({required this.jpeg, required this.width, required this.height, this.durationMs});
  final Uint8List jpeg;

  /// Of the video itself, as it is displayed (rotation applied).
  final int width;
  final int height;
  final int? durationMs;

  String get dataUrl => 'data:image/jpeg;base64,${base64Encode(jpeg)}';
}

/// A frame of the video file at [path], or null when none can be taken.
Future<VideoFrame?> videoFrameOfFile(String path) => _frame({'path': path});

/// The same for a video held in memory.
Future<VideoFrame?> videoFrameOfBytes(Uint8List bytes, String mime) => _frame({'bytes': bytes, 'mime': mime});

Future<VideoFrame?> _frame(Map<String, Object> source) async {
  if (!isMobilePlatform && !debugVideoFrames) return null;
  try {
    final r = await _channel.invokeMapMethod<String, Object?>('frame', source).timeout(_frameTimeout);
    final jpeg = r?['jpeg'];
    final width = r?['width'];
    final height = r?['height'];
    if (jpeg is! Uint8List || jpeg.isEmpty || width is! int || height is! int || width <= 0 || height <= 0) return null;
    final duration = r?['durationMs'];
    return VideoFrame(jpeg: jpeg, width: width, height: height, durationMs: duration is int && duration > 0 ? duration : null);
  } catch (_) {
    return null;
  }
}

/// Tests run on a computer, with a stand-in for the native side.
@visibleForTesting
bool debugVideoFrames = false;

/// The size of a video of [width] x [height] once shrunk for sending (services/video_shrink.dart):
/// inside 1280 x 720, or 720 x 1280, never enlarged, even sides.
({int width, int height}) shrunkVideoSize(int width, int height) {
  final long = width > height ? width : height;
  final short = width > height ? height : width;
  var scale = 1.0;
  if (1280 / long < scale) scale = 1280 / long;
  if (720 / short < scale) scale = 720 / short;
  int even(int side) {
    final v = (side * scale / 2).round() * 2;
    return v < 2 ? 2 : v;
  }

  return (width: even(width), height: even(height));
}

// ---------------------------------------------------------------------------
// Videos already on this device
// ---------------------------------------------------------------------------

// Tried in this run of the app, whatever came of it.
final _tried = <String>{};
final _queued = <String>{};
Future<void> _last = Future.value();

bool _wantsFrame(Message m, Attachment a) =>
    a.isVideo && a.thumbnail == null && a.localPath != null && !a.isExpired && !m.isViewOnce && !m.deleted;

/// Takes the missing frame of a video whose file is on this device: one video at a time, once per
/// run of the app. [wanted] is asked when its turn comes (the tile may be long gone after a
/// quick scroll; it asks again when it is back).
void requestVideoFrame(Message m, Attachment a, {required bool Function() wanted}) {
  if (!isMobilePlatform && !debugVideoFrames) return;
  if (!_wantsFrame(m, a) || a.size > kMaxFrameSource || _tried.contains(a.id) || !_queued.add(a.id)) return;
  _last = _last.then((_) async {
    _queued.remove(a.id);
    if (!wanted() || !_tried.add(a.id)) return;
    try {
      // Not through loadMedia: a video would push the pictures out of its cache.
      final frame = await videoFrameOfBytes(await backend.readMedia(a.localPath!), a.mime);
      if (frame != null) await backend.setAttachmentThumbnail(m.id, a.id, frame.dataUrl);
    } catch (_) {
      // The tile keeps its placeholder.
    }
  });
}

/// The same from the decrypted copy at [path] that the viewer has open, for the videos
/// [requestVideoFrame] leaves out or failed on.
Future<void> storeFrameOfOpenVideo(Message m, Attachment a, String path) async {
  if (!_wantsFrame(m, a)) return;
  _tried.add(a.id);
  try {
    final frame = await videoFrameOfFile(path);
    if (frame != null) await backend.setAttachmentThumbnail(m.id, a.id, frame.dataUrl);
  } catch (_) {}
}
