// The camera of video messages (features/conversation/video_note.dart), on "dialog/video"
// (iPhone: NoteRecorder in AppDelegate.swift; Android: NoteRecorder.kt): records a square
// 480 x 480 MP4 (H.264 / AAC, about 1 Mbit/s) and shows the live picture in a texture.
//
// The recorder needs a real file. It is written into a folder of its own among the app's
// temporary copies (services/media.dart: private cache, never backed up, on iOS unreadable while
// the phone is locked) and exists only while recording: once stopped it is read into memory and
// deleted, before anything is sent. Cancelling, a failure or leaving the app delete it too, and
// what a crash leaves behind goes with the sweep at the next start.

import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

import '../app/globals.dart';
import '../state/video_note_drafts.dart';
import 'media.dart';
import 'video_frame.dart';

const _channel = MethodChannel('dialog/video');

/// This platform can record video messages.
bool get canRecordNotes => isMobilePlatform || debugRecordNotes;

/// Tests run on a computer, with a stand-in for the native side.
@visibleForTesting
bool debugRecordNotes = false;

/// The live picture: a texture of [width] x [height], to mirror when the [front] camera is on.
class NotePreview {
  const NotePreview({required this.texture, required this.width, required this.height, required this.front});
  final int texture;
  final int width;
  final int height;
  final bool front;

  static NotePreview? _from(Map<String, Object?>? r) => switch (r) {
        {'texture': final int id, 'width': final int w, 'height': final int h, 'front': final bool front} when w > 0 && h > 0 =>
          NotePreview(texture: id, width: w, height: h, front: front),
        _ => null,
      };
}

/// One recording: [start], then [finish] or [cancel].
class NoteRecording {
  File? _file;
  bool _over = false;

  /// The camera was taken away while recording (a call, another app): nothing is left of it.
  void Function()? onFailed;

  /// Asks for the camera and the microphone where needed.
  static Future<bool> permission() async => await _channel.invokeMethod<bool>('notePermission') ?? false;

  /// Answers once the first picture is there and the recording runs; null when it cannot.
  Future<NotePreview?> start() async {
    final file = await newRecordingFile('note.mp4');
    if (_over) {
      await discardExport(file);
      return null;
    }
    _file = file;
    _channel.setMethodCallHandler((call) async {
      if (call.method == 'noteFailed' && call.arguments == _file?.path && !_over) {
        await cancel();
        onFailed?.call();
      }
    });
    final preview = NotePreview._from(await _channel.invokeMapMethod<String, Object?>('noteStart', {'path': file.path, 'front': true}));
    if (preview == null) await _discard();
    return preview;
  }

  Future<bool> pause(bool on) async => await _channel.invokeMethod<bool>(on ? 'notePause' : 'noteResume') ?? false;

  /// The other camera; null when there is none.
  Future<NotePreview?> flip() async => NotePreview._from(await _channel.invokeMapMethod<String, Object?>('noteFlip'));

  /// Stops and hands the recording over; null when nothing usable was recorded. The file is gone
  /// when this returns.
  Future<VideoNoteDraft?> finish(Duration recorded) async {
    if (_over) return null;
    _over = true;
    final file = _file;
    try {
      if (file == null || !(await _channel.invokeMethod<bool>('noteStop') ?? false)) return null;
      final (bytes, frame) = await (file.readAsBytes(), videoFrameOfFile(file.path)).wait;
      if (bytes.isEmpty) return null;
      return VideoNoteDraft(
        bytes: bytes,
        durationMs: frame?.durationMs ?? recorded.inMilliseconds,
        width: frame?.width,
        height: frame?.height,
        thumbnail: frame?.dataUrl,
      );
    } finally {
      await _discard();
    }
  }

  Future<void> cancel() async {
    if (_over) return;
    _over = true;
    try {
      await _channel.invokeMethod<void>('noteCancel');
    } catch (_) {}
    await _discard();
  }

  Future<void> _discard() async {
    final file = _file;
    _file = null;
    if (file != null) await discardExport(file);
  }
}
