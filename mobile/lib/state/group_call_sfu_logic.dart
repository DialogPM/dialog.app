// Pure parts of large group calls through the media server (state/group_calls_sfu.dart; the
// core: crates/chat-core/src/engine/group_calls.rs and engine/sfu_keys.rs; the media server:
// server-sfu/). Kept free of WebRTC so they can be tested.

import 'dart:convert';
import 'dart:math' as math;
import 'dart:typed_data';

import 'package:flutter/foundation.dart';

import '../core/backend.dart';

/// Salt of the frame key derivation and of the ratchet, the same on every platform (the core's
/// `sfu_keys::RATCHET_SALT`).
const sfuRatchetSalt = 'dialog-sfu-e2ee-v1';
/// Key indexes go round a ring of this size (the frame trailer has one byte for it).
const sfuKeyRing = 16;
/// How many ratchet steps a receiver tries when a frame does not decrypt.
const sfuRatchetWindow = 16;
/// Label of the data channel the media server signals on.
const sfuChannelLabel = 'sfu';
/// Groups with more members than this start a large call by default (when this app can
/// encrypt frames).
const largeCallAutoAbove = 6;
/// Tiles per page of the grid in a large call.
const sfuPageSize = 9;

/// Whether to ask the core for a large call: when asked explicitly ([asked]), else for groups
/// with more than [largeCallAutoAbove] members; never without frame encryption.
bool wantsLargeCall({required int members, required bool cryptoSupported, bool? asked}) =>
    cryptoSupported && (asked ?? members > largeCallAutoAbove);

/// A stream tag as the core makes them (`sfu_keys::valid_tag`).
bool validSfuTag(String tag) => tag.length >= 8 && tag.length <= 32 && RegExp(r'^[0-9a-z]+$').hasMatch(tag);

/// A key event checked: whose stream (its tag), which slot of the ring, the 32-byte material.
@immutable
class SfuKey {
  const SfuKey(this.tag, this.index, this.material, {this.me = false, this.switchInMs = 0});
  final String tag;
  final int index;
  final Uint8List material;
  final bool me;
  final int switchInMs;
}

/// The key of [k], or null when anything about it is off (it is then ignored).
SfuKey? parseSfuKey(GroupCallKey k) {
  if (!validSfuTag(k.tag) || k.index < 0 || k.index >= sfuKeyRing) return null;
  Uint8List bytes;
  try {
    bytes = base64.decode(k.key);
  } catch (_) {
    return null;
  }
  if (bytes.length != 32) return null;
  return SfuKey(k.tag, k.index, bytes, me: k.me, switchInMs: k.switchInMs < 0 ? 0 : k.switchInMs);
}

/// Which index our own frames are encrypted with. A new key of ours is set at once (so that
/// nothing is lost when we switch) and used after its delay; a later key supersedes a switch
/// still waiting. Our very first key is used at once: nobody decrypts anything of ours before.
class SfuOwnKey {
  /// The index we encrypt with now; null until our first key (nothing is sent before).
  int? current;
  int _gen = 0;

  bool get ready => current != null;

  /// A key of ours arrived: the generation to pass to [apply] and the delay before doing so
  /// (0: now).
  (int, int) arrived(int index, int switchInMs) {
    _gen++;
    return (_gen, current == null ? 0 : math.max(0, switchInMs));
  }

  /// Switches to [index] unless a newer key came since; whether it did switch.
  bool apply(int gen, int index) {
    if (gen != _gen) return false;
    current = index;
    return true;
  }
}

/// Stream tag -> participant key ("account:device"), for everyone but us.
Map<String, String> sfuTagKeys(List<GroupCallParticipant> participants) => {
      for (final p in participants)
        if (!p.me && p.tag != null) p.tag!: p.key,
    };

/// Pages of a grid of [count] tiles, [per] a page (at least one page).
int sfuPageCount(int count, [int per = sfuPageSize]) => count <= 0 ? 1 : (count + per - 1) ~/ per;

/// [page] kept within the pages there are (they shrink when people leave).
int sfuClampPage(int page, int count, [int per = sfuPageSize]) => page.clamp(0, sfuPageCount(count, per) - 1);

/// The tiles of page [page] (clamped).
List<T> sfuPageOf<T>(List<T> items, int page, [int per = sfuPageSize]) {
  final p = sfuClampPage(page, items.length, per);
  final start = p * per;
  return items.sublist(start, math.min(items.length, start + per));
}

/// The `view` the media server gets: tag -> height in pixels of each video shown. [shown]:
/// participant key -> tile height of every tile on screen whose video is shown; [tagOf]: their
/// tags (a participant without one sends nothing).
Map<String, int> sfuView(Map<String, double> shown, Map<String, String?> tagOf) {
  final out = <String, int>{};
  for (final e in shown.entries) {
    final tag = tagOf[e.key];
    if (tag == null || !validSfuTag(tag)) continue;
    out[tag] = e.value.isFinite ? e.value.round().clamp(1, 2160) : 1;
  }
  return out;
}

bool sameSfuView(Map<String, int>? a, Map<String, int> b) => a != null && mapEquals(a, b);

String sfuViewMessage(Map<String, int> tiles) => jsonEncode({'t': 'view', 'tiles': tiles});
const sfuLeaveMessage = '{"t":"leave"}';

/// A message of the media server on the data channel.
@immutable
class SfuMessage {
  const SfuMessage({this.offer, this.speakers});
  /// A renegotiation offer (tracks added or removed).
  final String? offer;
  /// Recent speakers' tags, dominant first.
  final List<String>? speakers;
}

SfuMessage? parseSfuMessage(String text) {
  Object? j;
  try {
    j = jsonDecode(text);
  } catch (_) {
    return null;
  }
  if (j is! Map) return null;
  if (j['type'] == 'offer' && j['sdp'] is String && (j['sdp'] as String).isNotEmpty) return SfuMessage(offer: j['sdp'] as String);
  if (j['t'] == 'speakers' && j['tags'] is List) {
    return SfuMessage(speakers: [for (final t in j['tags'] as List) if (t is String && validSfuTag(t)) t]);
  }
  return null;
}

/// Participant keys of the recent speakers (dominant first), from their tags.
List<String> sfuSpeakerKeys(List<String> tags, Map<String, String> tagKeys) => [
      for (final t in tags)
        if (tagKeys[t] != null) tagKeys[t]!,
    ];

/// One simulcast layer of the video we send to the media server.
@immutable
class SfuLayer {
  const SfuLayer(this.rid, this.scale, this.maxBitrate, {this.active = true});
  final String rid;
  final double scale;
  final int maxBitrate;
  final bool active;

  @override
  bool operator ==(Object other) =>
      other is SfuLayer && other.rid == rid && other.scale == scale && other.maxBitrate == maxBitrate && other.active == active;
  @override
  int get hashCode => Object.hash(rid, scale, maxBitrate, active);
  @override
  String toString() => 'SfuLayer($rid, /$scale, $maxBitrate, $active)';
}

/// The layers we send: quarter, half and full resolution. [low] ("use less data for calls",
/// with this phone's network): the full one is off and the others lower; [relayed]: the full
/// one is lower (the relay carries everyone's calls).
List<SfuLayer> sfuLayers({bool low = false, bool relayed = false}) {
  if (low) {
    return const [SfuLayer('q', 4, 100000), SfuLayer('h', 2, 250000), SfuLayer('f', 1, 600000, active: false)];
  }
  return [const SfuLayer('q', 4, 150000), const SfuLayer('h', 2, 500000), SfuLayer('f', 1, relayed ? 800000 : 1200000)];
}

/// What a failed `/v1/join` means: "bad_token", "full", "tag_taken" or "failed".
String sfuJoinError(int status) => switch (status) {
      401 => 'bad_token',
      403 => 'full',
      409 => 'tag_taken',
      _ => 'failed',
    };

/// The answer's SDP in a `/v1/join` reply (`{"answer": {"type": "answer", "sdp": …}}`).
String? sfuAnswerSdp(String body) {
  try {
    final j = jsonDecode(body);
    final a = j is Map ? j['answer'] : null;
    if (a is Map && a['type'] == 'answer' && a['sdp'] is String && (a['sdp'] as String).isNotEmpty) return a['sdp'] as String;
  } catch (_) {}
  return null;
}

/// The body of a `/v1/join` request.
String sfuJoinBody({required String token, required String tag, required String sdp}) => jsonEncode({
      'token': token,
      'tag': tag,
      'offer': {'type': 'offer', 'sdp': sdp},
    });

/// The media server's descriptions grow with the call (two sections per participant, a data
/// channel): only their size and form are checked here, the WebRTC library does the rest.
const sfuMaxSdpBytes = 256 * 1024;

/// Largest reply of the media server read over HTTP: a description and what JSON adds to it.
const sfuMaxReplyBytes = 2 * sfuMaxSdpBytes;

/// The text of [body], which is given up as soon as it is longer than [max] bytes.
Future<String> readLimited(Stream<List<int>> body, int max) async {
  final out = BytesBuilder(copy: false);
  await for (final block in body) {
    if (out.length + block.length > max) throw const FormatException('the reply is too long');
    out.add(block);
  }
  return utf8.decode(out.takeBytes());
}

bool sfuSdpOk(String sdp) => sdp.startsWith('v=0') && utf8.encode(sdp).length <= sfuMaxSdpBytes && !sdp.contains('\u0000');
