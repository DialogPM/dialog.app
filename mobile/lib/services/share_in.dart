// "Share to Dialog" (Android, ShareActivity.kt / ShareIn.kt): text and files other apps send to
// this one. What was shared waits on the native side as text and addresses only, until the app
// is signed in, unlocked and on its main screen; only then are the files copied into the app's
// own temporary folder (emptied at every start and when the app locks) and the chat picker
// opened. Leaving the picker drops everything. Nothing is sent without choosing a chat.
// iOS has no native side: it needs a share extension.

import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../app/globals.dart';
import '../features/chats/share_in_page.dart';
import '../l10n/i18n.dart';
import '../util/format.dart';
import '../widgets/toast.dart';
import 'files.dart';
import 'media.dart';

/// A share nobody came back to (the app stayed locked) is dropped after this long.
const shareInKeep = Duration(minutes: 10);

/// The files the native side copied, and the names of those it could not read or that are too big.
@visibleForTesting
({List<PickedFile> files, List<String> unread, List<String> tooBig}) readShared(List<Object?> raw) {
  final files = <PickedFile>[], unread = <String>[], tooBig = <String>[];
  for (final r in raw.whereType<Map<Object?, Object?>>()) {
    final name = r['name'] is String ? r['name'] as String : 'file';
    final path = r['path'];
    if (path is! String) {
      (r['tooBig'] == true ? tooBig : unread).add(name);
      continue;
    }
    final f = PickedFile.fromPath(path, name: name);
    final mime = r['mime'];
    // The type the other app gave, unless the name says more ("application/octet-stream", "*/*").
    final known = f.mime == 'application/octet-stream' && mime is String && mime.contains('/') && !mime.contains('*');
    files.add(known ? PickedFile(path: path, name: name, mime: mime, size: f.size) : f);
  }
  return (files: files, unread: unread, tooBig: tooBig);
}

class ShareIn {
  static const _channel = MethodChannel('dialog/share');
  DateTime? _since;
  bool _home = false;
  bool _busy = false;

  Future<void> start() async {
    if (defaultTargetPlatform != TargetPlatform.android) return;
    _channel.setMethodCallHandler((call) async {
      if (call.method == 'shared') _arrived();
    });
    try {
      if (await _channel.invokeMethod<Object?>('pending') != null) _arrived();
    } catch (_) {}
  }

  void _arrived() {
    _since = DateTime.now();
    unawaited(drain());
  }

  /// The main screen is (no longer) showing.
  void home(bool showing) {
    _home = showing;
    if (showing) unawaited(drain());
  }

  /// Opens the chat picker for what waits, if the app is signed in, unlocked and on its main screen.
  Future<void> drain() async {
    final since = _since;
    if (since == null || _busy || !_home || appData.locked || appData.appState?.ready != true) return;
    _busy = true;
    _since = null;
    try {
      if (DateTime.now().difference(since) > shareInKeep) {
        await _channel.invokeMethod<void>('discard');
        return;
      }
      final pending = await _channel.invokeMethod<Map<Object?, Object?>>('pending');
      if (pending == null) return;
      final max = appData.serverInfo?.maxAttachmentBytes ?? 0;
      final raw = await _channel.invokeMethod<List<Object?>>('read', {'dir': (await appTempDir()).path, 'max': max});
      final got = readShared(raw ?? const []);
      final text = pending['text'] as String?;
      if (got.tooBig.isNotEmpty) {
        showToast(tr('composer.tooBig', args: {'name': got.tooBig.first, 'max': formatBytes(max, currentLanguage)}), error: true);
      } else if (got.unread.isNotEmpty) {
        showToast(tr('mobile.shareIn.failed'), error: true);
      }
      final nav = navigatorKey.currentState;
      // Locked or signed out while a large file was being copied: dropped.
      if (nav == null || appData.locked || !_home || (got.files.isEmpty && text == null)) {
        discardPicked(got.files);
        return;
      }
      unawaited(nav.push(MaterialPageRoute<void>(builder: (_) => ShareInPage(text: text, files: got.files))));
    } catch (e) {
      debugPrint('share in: $e');
      showToast(tr('mobile.shareIn.failed'), error: true);
    } finally {
      _busy = false;
      // Another share arrived meanwhile.
      if (_since != null) unawaited(drain());
    }
  }
}

final shareIn = ShareIn();
