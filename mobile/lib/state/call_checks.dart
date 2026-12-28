// Checks on remote call signals before they reach WebRTC. Mirrors
// crates/chat-core/src/engine/call_checks.rs (the core already drops what fails these; this is
// the second line of defense): at most one audio and one video section over UDP/TLS/RTP/SAVPF,
// no data channels, a single SHA-256 DTLS fingerprint, a=setup present, <=16 KB; ICE candidates
// capped and reduced to the fields WebRTC needs. Codec lines (VP8, VP9, H.264, AV1, H.265 and
// their fmtp) pass as long as the size and line limits hold (call_video.dart orders them).

import 'dart:convert';

const maxSdpBytes = 16 * 1024;
const _maxSdpLine = 2048;
const _maxSdpCandidates = 50;

/// Remote ICE candidates accepted per call.
const maxRemoteIce = 50;
const _maxCandidateBytes = 512;
const _maxSdpMid = 32;
const _maxUfrag = 256;
const _maxMLines = 2;
const _proto = 'UDP/TLS/RTP/SAVPF';
/// The one section of a direct file transfer (state/transfers.dart): a data channel.
const _dataProto = 'UDP/DTLS/SCTP';
const _iceOptions = {'trickle', 'renomination', 'ice2'};
const _setup = {'actpass', 'active', 'passive'};
final _lineStart = RegExp(r'^[a-z]=');
final _hexByte = RegExp(r'^[0-9a-fA-F]{2}$');
final _digits = RegExp(r'^\d+$');

class _Section {
  final fingerprints = <String>[];
  bool setup = false;
}

String? _sha256Fingerprint(String v) {
  final i = v.indexOf(' ');
  if (i < 0 || v.substring(0, i).toLowerCase() != 'sha-256') return null;
  final value = v.substring(i + 1).trim();
  final bytes = value.split(':');
  if (bytes.length != 32 || !bytes.every(_hexByte.hasMatch)) return null;
  return value.toUpperCase();
}

/// Whether a remote session description is one our clients would produce for a call.
bool validSdp(String sdp) => _checkSdp(sdp, false);

/// The same for a direct file transfer: a single data channel section and no media.
bool validDataSdp(String sdp) => _checkSdp(sdp, true);

/// Whether an ICE candidate line goes through a relay (a file transfer never does).
bool isRelayCandidate(String candidate) {
  final t = candidate.split(' ');
  final i = t.indexOf('typ');
  return i < 0 || i + 1 >= t.length || t[i + 1] == 'relay';
}

bool _checkSdp(String sdp, bool data) {
  if (sdp.isEmpty || utf8.encode(sdp).length > maxSdpBytes) return false;
  final session = _Section();
  final media = <_Section>[];
  var audio = 0, video = 0, candidates = 0;
  var first = true;
  for (final raw in sdp.split('\n')) {
    final line = raw.endsWith('\r') ? raw.substring(0, raw.length - 1) : raw;
    if (line.isEmpty) continue;
    if (line.length > _maxSdpLine || !_lineStart.hasMatch(line) || line.contains('\r')) return false;
    if (first) {
      if (line != 'v=0') return false;
      first = false;
      continue;
    }
    final type = line[0];
    final value = line.substring(2);
    if (type == 'm') {
      final parts = value.split(' ');
      if (parts.length < 4 || !_digits.hasMatch(parts[1]) || int.parse(parts[1]) > 65535) return false;
      if (data) {
        if (parts[0] != 'application' || parts[2] != _dataProto || parts[3] != 'webrtc-datachannel' || media.isNotEmpty) return false;
        media.add(_Section());
        continue;
      }
      if (parts[2] != _proto) return false;
      switch (parts[0]) {
        case 'audio':
          audio++;
        case 'video':
          video++;
        default:
          return false;
      }
      if (audio > 1 || video > 1) return false;
      media.add(_Section());
      continue;
    }
    if (type != 'a') continue;
    final colon = value.indexOf(':');
    final attr = colon < 0 ? value : value.substring(0, colon);
    final arg = colon < 0 ? '' : value.substring(colon + 1);
    final section = media.isEmpty ? session : media.last;
    switch (attr) {
      case 'fingerprint':
        final fp = _sha256Fingerprint(arg);
        if (fp == null) return false;
        section.fingerprints.add(fp);
      case 'setup':
        if (!_setup.contains(arg)) return false;
        section.setup = true;
      case 'ice-options':
        if (!arg.split(' ').every((t) => t.isEmpty || _iceOptions.contains(t))) return false;
      case 'candidate':
        if (++candidates > _maxSdpCandidates) return false;
      case 'sctp-port':
        if (!data || !_digits.hasMatch(arg) || arg.length > 5 || int.parse(arg) > 65535) return false;
      case 'sctpmap':
        return false;
    }
  }
  if (first || media.isEmpty || media.length > _maxMLines || session.fingerprints.length > 1) return false;
  String? fingerprint = session.fingerprints.isEmpty ? null : session.fingerprints.first;
  for (final m in media) {
    if (m.fingerprints.length > 1 || (!m.setup && !session.setup)) return false;
    final fp = m.fingerprints.isEmpty ? null : m.fingerprints.first;
    if (fp == null && fingerprint == null) return false;
    if (fp != null) {
      if (fingerprint != null && fp != fingerprint) return false;
      fingerprint = fp;
    }
  }
  return true;
}

/// A remote ICE candidate (RTCIceCandidateInit fields) after checks.
class CleanCandidate {
  const CleanCandidate(this.candidate, this.sdpMid, this.sdpMLineIndex);
  final String candidate;
  final String? sdpMid;
  final int? sdpMLineIndex;
}

/// One remote ICE candidate reduced to the fields WebRTC needs, or null if malformed.
CleanCandidate? cleanCandidate(Object? c) {
  if (c is! Map) return null;
  final candidate = c['candidate'];
  if (candidate is! String ||
      !candidate.startsWith('candidate:') ||
      utf8.encode(candidate).length >= _maxCandidateBytes ||
      candidate.contains('\r') ||
      candidate.contains('\n')) {
    return null;
  }
  final mid = c['sdpMid'];
  if (mid != null && (mid is! String || mid.length > _maxSdpMid || mid.contains('\r') || mid.contains('\n'))) {
    return null;
  }
  final index = c['sdpMLineIndex'];
  if (index != null && (index is! int || index < 0 || index >= _maxMLines)) return null;
  final ufrag = c['usernameFragment'];
  if (ufrag != null && (ufrag is! String || ufrag.length > _maxUfrag)) return null;
  return CleanCandidate(candidate, mid as String?, index as int?);
}

// --- reactions in a call (crates/chat-core/src/engine/call_checks.rs `clean_reaction`) -------

/// Longest reaction accepted (one emoji; as `MAX_REACTION_BYTES` in crates/chat-core/src/sanitize.rs).
const maxReactionBytes = 32;

bool _emojiBase(int c) =>
    c == 0x00A9 ||
    c == 0x00AE ||
    c == 0x203C ||
    c == 0x2049 ||
    c == 0x2122 ||
    c == 0x2139 ||
    c == 0x3030 ||
    c == 0x303D ||
    c == 0x3297 ||
    c == 0x3299 ||
    (c >= 0x2194 && c <= 0x21AA) ||
    (c >= 0x231A && c <= 0x23FF) ||
    c == 0x24C2 ||
    (c >= 0x25A0 && c <= 0x25FF) ||
    (c >= 0x2600 && c <= 0x27BF) ||
    c == 0x2934 ||
    c == 0x2935 ||
    (c >= 0x2B00 && c <= 0x2BFF) ||
    (c >= 0x1F000 && c <= 0x1F1E5) ||
    (c >= 0x1F200 && c <= 0x1FAFF);

bool _regional(int c) => c >= 0x1F1E6 && c <= 0x1F1FF;

/// Whether [s] is a single emoji (one ZWJ sequence, a flag, a keycap, with an optional skin
/// tone / variation selector / tag sequence), at most [maxReactionBytes]. Same rule as the core.
bool isSingleEmoji(String s) {
  if (s.isEmpty || utf8.encode(s).length > maxReactionBytes) return false;
  final chars = s.runes.toList();
  if (chars.any(_regional)) return chars.length == 2 && chars.every(_regional);
  final first = chars.first;
  if ((first >= 0x30 && first <= 0x39) || first == 0x23 || first == 0x2A) {
    return (chars.length == 2 && chars[1] == 0x20E3) || (chars.length == 3 && chars[1] == 0xFE0F && chars[2] == 0x20E3);
  }
  for (final part in s.split('‍')) {
    final it = part.runes.toList();
    if (it.isEmpty || !_emojiBase(it.first)) return false;
    var tags = false;
    for (final c in it.skip(1)) {
      if (!tags && (c == 0xFE0E || c == 0xFE0F || c == 0x20E3 || (c >= 0x1F3FB && c <= 0x1F3FF))) continue;
      if (c >= 0xE0020 && c <= 0xE007E) {
        tags = true;
      } else if (c == 0xE007F && tags) {
        tags = false;
      } else {
        return false;
      }
    }
    if (tags) return false;
  }
  return true;
}

/// The emoji of a reaction signal (`{"emoji": "👍"}`), or null when it is not exactly one emoji.
String? cleanReaction(Object? data) {
  if (data is! Map) return null;
  final e = data['emoji'];
  return e is String && isSingleEmoji(e) ? e : null;
}
