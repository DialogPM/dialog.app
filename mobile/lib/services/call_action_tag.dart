// Proof that a pressed button of an incoming-call notification is one of ours.
//
// The app's activity is exported (launcher), and the notification plugin takes any Intent with
// its action for a tapped notification: another app on the phone could send one that says
// "answer" for a call. So the payload of our incoming-call notifications carries a tag that only
// this app can compute, "call:<call id>:<tag>", and nothing is answered or declined without it.
//
// The tag is HMAC-SHA256(secret, call id), with a random secret made once per install and kept in
// a file of the app's private data, which other apps cannot read. It is a file, not memory: the
// notification may be shown by the background isolate and pressed after the app was killed.

import 'dart:convert';
import 'dart:io';
import 'dart:math';

import 'package:crypto/crypto.dart';
import 'package:flutter/foundation.dart';
import 'package:path_provider/path_provider.dart';

/// Payload prefix of an incoming-call notification (followed by the call id and its tag).
const kCallPayload = 'call:';

/// The per-install secret, next to prefs.json.
const kCallActionKeyFile = 'call_action.key';
const _keyLength = 32;

/// Tag of [callId] under [secret] (lowercase hex).
String computeCallTag(List<int> secret, String callId) => Hmac(sha256, secret).convert(utf8.encode(callId)).toString();

/// Whether [a] and [b] are equal, in a time that does not depend on where they differ.
bool constantTimeEquals(String a, String b) {
  if (a.length != b.length) return false;
  var diff = 0;
  for (var i = 0; i < a.length; i++) {
    diff |= a.codeUnitAt(i) ^ b.codeUnitAt(i);
  }
  return diff == 0;
}

/// Call id and tag of an incoming-call payload; null when it is none or has no tag. The tag never
/// contains ':', so the last one separates (call ids of the core have none either).
(String, String)? splitCallPayload(String payload) {
  if (!payload.startsWith(kCallPayload)) return null;
  final rest = payload.substring(kCallPayload.length);
  final at = rest.lastIndexOf(':');
  if (at <= 0 || at == rest.length - 1) return null;
  return (rest.substring(0, at), rest.substring(at + 1));
}

class CallActionTags {
  CallActionTags._();

  static String? _dir;

  /// Finds the app's private directory and makes the secret if there is none yet. Must have
  /// completed in this isolate before the methods below, which are synchronous so that showing
  /// and cancelling a notification keep their order. Never throws: without a secret
  /// notifications carry no tag and their buttons only open the app.
  static Future<void> prepare() async {
    try {
      _dir ??= (await getApplicationSupportDirectory()).path;
      _secret(create: true);
    } catch (e) {
      debugPrint('call action key: $e');
    }
  }

  @visibleForTesting
  static set directory(String? path) => _dir = path;

  /// Read each time: the main and the background isolate always agree on it.
  static Uint8List? _secret({bool create = false}) {
    final dir = _dir;
    if (dir == null) return null;
    final f = File('$dir/$kCallActionKeyFile');
    try {
      // Another isolate may be between creating the file and writing it: a few short waits.
      for (var i = 0; i < 10 && f.existsSync(); i++) {
        final b = f.readAsBytesSync();
        if (b.length == _keyLength) return b;
        sleep(const Duration(milliseconds: 5));
      }
      if (!create) return null;
      // Left incomplete (the app was killed while writing it).
      if (f.existsSync()) f.deleteSync();
      final r = Random.secure();
      final b = Uint8List.fromList(List.generate(_keyLength, (_) => r.nextInt(256)));
      f.parent.createSync(recursive: true);
      // Exclusive: of two isolates starting together only one makes the secret.
      f.createSync(exclusive: true);
      f.writeAsBytesSync(b, flush: true);
      return b;
    } on PathExistsException {
      return _secret();
    } catch (e) {
      debugPrint('call action key: $e');
      return null;
    }
  }

  /// Payload of the incoming-call notification of [callId].
  static String payload(String callId) {
    final secret = _secret(create: true);
    return secret == null ? '$kCallPayload$callId' : '$kCallPayload$callId:${computeCallTag(secret, callId)}';
  }

  /// Whether [tag] is ours for [callId].
  static bool valid(String callId, String? tag) {
    if (callId.isEmpty || tag == null) return false;
    final secret = _secret();
    return secret != null && constantTimeEquals(tag, computeCallTag(secret, callId));
  }

  /// Call id and tag of a payload made by [payload]; null for anything else (no tag, a tag of
  /// another call, a notification of a version before the tags).
  static (String, String)? verify(String payload) {
    final parts = splitCallPayload(payload);
    return parts != null && valid(parts.$1, parts.$2) ? parts : null;
  }
}
