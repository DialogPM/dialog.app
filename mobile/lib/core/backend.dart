// Typed wrappers around the Rust core commands (through flutter_rust_bridge). The command
// names, request objects and results are exactly those of the desktop app
// (app/src/lib/backend.ts): every command takes one JSON request object with snake_case fields,
// or "null" when it has none.

import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';

import 'package:flutter/foundation.dart' show immutable, listEquals;

import '../services/secret_store.dart';
import 'call_rules.dart';
import 'models.dart';

/// Sends a command to the core: `(cmd, reqJson) -> resultJson`. Errors are thrown with a
/// message of the form `<code>: <message>`.
typedef Invoker = Future<String> Function(String cmd, String reqJson);

/// Error returned by a core command.
class CoreError implements Exception {
  final String code;
  final String message;

  const CoreError(this.code, this.message);

  @override
  String toString() => '$code: $message';
}

final _codeRe = RegExp(r'^[a-z_]+$');

/// Parses `<code>: <message>` errors thrown by commands (same rules as parseError in backend.ts).
CoreError parseError(Object err) {
  if (err is CoreError) return err;
  var s = err.toString();
  // flutter_rust_bridge wraps anyhow errors: "AnyhowException(<code>: <message>)".
  final wrapped = RegExp(r'^\w*Exception\((.*)\)$', dotAll: true).firstMatch(s);
  if (wrapped != null) s = wrapped.group(1)!;
  final idx = s.indexOf(':');
  if (idx > 0 && _codeRe.hasMatch(s.substring(0, idx))) {
    return CoreError(s.substring(0, idx), s.substring(idx + 1).trim());
  }
  return CoreError('internal', s);
}

/// Do not disturb "until I turn it off" (i64::MAX in the core, engine/dnd.rs).
const int kDndForever = 9223372036854775807;

/// `seconds` of the default disappearing timer payload (engine/default_timer.rs), 0 = off.
int _defaultTimer(Json j) => j['seconds'] is num ? (j['seconds'] as num).toInt() : 0;

int _dndUntil(Json j) => j['until'] is num ? (j['until'] as num).toInt() : 0;

/// Result of a media check (engine/retention.rs): files removed and when (ms).
class MediaCheck {
  final int removed;
  final int checkedAt;

  const MediaCheck({required this.removed, required this.checkedAt});

  factory MediaCheck.fromJson(Json j) => MediaCheck(
        removed: j['removed'] is num ? (j['removed'] as num).toInt() : 0,
        checkedAt: j['checked_at'] is num ? (j['checked_at'] as num).toInt() : 0,
      );
}

int _bytes(Object? v) => v is num ? v.toInt() : 0;

/// Room taken by one kind of data on this device (engine/storage.rs). Bytes.
class StorageCategory {
  /// "photos" | "videos" | "voice" | "files" (documents and any other attachment) |
  /// "recordings" (calls recorded here) | "other" (avatars, notices, scheduled messages' files,
  /// leftovers) | "database" (messages, contacts, keys).
  final String category;
  final int size;
  final int files;

  /// What [Backend.storageClear] frees and can be downloaded again.
  final int clearable;

  /// What it frees only with `includePermanent`: it cannot be downloaded again.
  final int permanent;

  const StorageCategory({required this.category, this.size = 0, this.files = 0, this.clearable = 0, this.permanent = 0});

  factory StorageCategory.fromJson(Json j) => StorageCategory(
        category: j['category'] is String ? j['category'] as String : 'other',
        size: _bytes(j['size']),
        files: _bytes(j['files']),
        clearable: _bytes(j['clearable']),
        permanent: _bytes(j['permanent']),
      );

  static List<StorageCategory> listFrom(Object? v) => [
        for (final c in (v is List ? v : const []))
          if (c is Map) StorageCategory.fromJson(c.cast<String, dynamic>()),
      ];
}

/// Room taken by the media of one chat; [clearable] and [permanent]: for clearing it alone.
class StorageConversation {
  final String conversationId;
  final int size;
  final int files;
  final int clearable;
  final int permanent;

  /// Only the kinds it has.
  final List<StorageCategory> categories;

  const StorageConversation({
    required this.conversationId,
    this.size = 0,
    this.files = 0,
    this.clearable = 0,
    this.permanent = 0,
    this.categories = const [],
  });

  factory StorageConversation.fromJson(Json j) => StorageConversation(
        conversationId: j['conversation_id'] is String ? j['conversation_id'] as String : '',
        size: _bytes(j['size']),
        files: _bytes(j['files']),
        clearable: _bytes(j['clearable']),
        permanent: _bytes(j['permanent']),
        categories: StorageCategory.listFrom(j['categories']),
      );
}

class StorageUsage {
  /// The sum of [categories].
  final int total;
  final int clearable;
  final int permanent;

  /// Every category, also the empty ones.
  final List<StorageCategory> categories;

  /// Chats with media here, the largest first. A file forwarded to several chats counts in each
  /// of them, and once in the totals.
  final List<StorageConversation> conversations;

  const StorageUsage({this.total = 0, this.clearable = 0, this.permanent = 0, this.categories = const [], this.conversations = const []});

  factory StorageUsage.fromJson(Json j) => StorageUsage(
        total: _bytes(j['total']),
        clearable: _bytes(j['clearable']),
        permanent: _bytes(j['permanent']),
        categories: StorageCategory.listFrom(j['categories']),
        conversations: [
          for (final c in (j['conversations'] is List ? j['conversations'] as List : const []))
            if (c is Map) StorageConversation.fromJson(c.cast<String, dynamic>()),
        ],
      );
}

/// Result of [Backend.storageClear].
class StorageCleared {
  /// Bytes freed.
  final int freed;
  final int files;

  /// Messages whose media is no longer on this device.
  final int messages;

  /// Bytes that matched but were kept: they cannot be downloaded again.
  final int keptPermanent;

  const StorageCleared({this.freed = 0, this.files = 0, this.messages = 0, this.keptPermanent = 0});

  factory StorageCleared.fromJson(Json j) => StorageCleared(
        freed: _bytes(j['freed']),
        files: _bytes(j['files']),
        messages: _bytes(j['messages']),
        keptPermanent: _bytes(j['kept_permanent']),
      );
}

/// When one kind of received media downloads by itself (engine/media_settings.rs): on Wi-Fi and
/// on mobile data.
class AutoRule {
  final bool wifi;
  final bool cellular;
  const AutoRule({this.wifi = false, this.cellular = false});

  factory AutoRule.fromJson(Object? j, AutoRule fallback) {
    if (j is! Map) return fallback;
    return AutoRule(
      wifi: j['wifi'] is bool ? j['wifi'] as bool : fallback.wifi,
      cellular: j['cellular'] is bool ? j['cellular'] as bool : fallback.cellular,
    );
  }
}

/// Photo quality when sending and auto-download rules (engine/media_settings.rs), the same on all
/// our devices. The kinds: photos, videos, voice, files.
class MediaSettings {
  final bool highQuality;
  final Map<String, AutoRule> autoDownload;
  /// This phone is on mobile data (as last told to the core).
  final bool metered;

  const MediaSettings({this.highQuality = false, this.autoDownload = defaultRules, this.metered = false});

  static const kinds = ['photos', 'videos', 'voice', 'files'];
  static const defaultRules = {
    'photos': AutoRule(wifi: true, cellular: true),
    'videos': AutoRule(),
    'voice': AutoRule(wifi: true, cellular: true),
    'files': AutoRule(),
  };
  static const defaults = MediaSettings();

  AutoRule rule(String kind) => autoDownload[kind] ?? defaultRules[kind] ?? const AutoRule();

  factory MediaSettings.fromJson(Json j) {
    final auto = j['auto_download'] is Map ? j['auto_download'] as Map : const {};
    return MediaSettings(
      highQuality: j['high_quality'] is bool ? j['high_quality'] as bool : false,
      autoDownload: {for (final k in kinds) k: AutoRule.fromJson(auto[k], defaultRules[k]!)},
      metered: j['metered'] is bool ? j['metered'] as bool : false,
    );
  }
}

/// Media retention period (engine/retention.rs): photos, videos, voice messages and files are
/// deleted after 1, 7, 14 or 30 days (30 is the default and the longest allowed), the same on
/// all our devices.
class MediaRetention {
  final int days;
  final List<int> options;
  final int maxDays;
  final MediaCheck? lastCheck;

  const MediaRetention({this.days = 30, this.options = const [1, 7, 14, 30], this.maxDays = 30, this.lastCheck});

  static const defaults = MediaRetention();

  factory MediaRetention.fromJson(Json j) => MediaRetention(
        days: j['days'] is num ? (j['days'] as num).toInt() : 30,
        options: j['options'] is List ? (j['options'] as List).whereType<num>().map((n) => n.toInt()).toList() : const [1, 7, 14, 30],
        maxDays: j['max_days'] is num ? (j['max_days'] as num).toInt() : 30,
        lastCheck: j['last_check'] is Map ? MediaCheck.fromJson((j['last_check'] as Map).cast<String, dynamic>()) : null,
      );

  MediaRetention withCheck(MediaCheck c) => MediaRetention(days: days, options: options, maxDays: maxDays, lastCheck: c);
}

/// "Use less data for calls": always, only on mobile data (the default), never.
enum LowData {
  always,
  mobile,
  never;

  /// The core's value; anything unknown (or missing, an older core) is the default.
  static LowData parse(Object? v) => LowData.values.firstWhere((x) => x.name == v, orElse: () => LowData.mobile);
}

/// Who may ring us one-to-one (engine/call_settings.rs): everyone (someone whose chat we have
/// not accepted rings at most 3 times), or only accepted chats and contacts.
enum CallsFrom {
  everyone,
  accepted;

  /// The core's value; anything unknown (or missing, an older core) is everyone.
  static CallsFrom parse(Object? v) => v == 'accepted' ? CallsFrom.accepted : CallsFrom.everyone;
}

/// Whether the user's own relay-only choice counts for calls; the server's operator decides
/// (engine/call_settings.rs).
enum RelayPolicy {
  /// The user's choice is respected.
  user,
  /// It is ignored: calls connect directly when they can.
  direct,
  /// Every call goes through the relay only.
  relay;

  /// The core's value; anything unknown (or missing, an older core) is user.
  static RelayPolicy parse(Object? v) => RelayPolicy.values.firstWhere((x) => x.name == v, orElse: () => RelayPolicy.user);
}

/// Call privacy settings (engine/call_settings.rs), the same on all our devices.
class CallSettings {
  /// Calls may ring here and be placed from here (voice, video and group calls).
  final bool allowCalls;
  /// Every call goes through the TURN relay only, so no peer learns our IP address. The user's
  /// own choice; for calls ask [callsRelayOnly].
  final bool relayOnly;
  /// "Use less data for calls" (bitrate caps, state/call_audio.dart).
  final LowData lowData;
  /// Who may ring us one-to-one.
  final CallsFrom callsFrom;
  /// Not ours to set: the server's operator has calls with people who are not our contacts go
  /// through the TURN relay only (off by default, and with an older core).
  final bool relayStrangers;
  /// Not ours to set: whether [relayOnly] counts for calls.
  final RelayPolicy relayPolicy;
  /// Not ours to set either: what the operator wants "Show who is calling" and "Calls in the
  /// phone's call history" to be while the user has not chosen (`defaults` of the server's
  /// /v1/info); null when the server does not say (then on, state/call_identity.dart).
  final bool? defaultShowCaller;
  final bool? defaultSystemHistory;
  /// Nor these: how the server's operator wants calls to be set up.
  final CallRules rules;

  const CallSettings({
    this.allowCalls = true,
    this.relayOnly = false,
    this.lowData = LowData.mobile,
    this.callsFrom = CallsFrom.everyone,
    this.relayStrangers = false,
    this.relayPolicy = RelayPolicy.user,
    this.defaultShowCaller,
    this.defaultSystemHistory,
    this.rules = const CallRules(),
  });

  static const defaults = CallSettings();

  /// Whether calls are relay-only: the user's own choice, unless the server's policy decides
  /// (the core's `calls_relay_only`).
  bool get callsRelayOnly => relayPolicy == RelayPolicy.user ? relayOnly : relayPolicy == RelayPolicy.relay;

  factory CallSettings.fromJson(Json j) => CallSettings(
        allowCalls: j['allow_calls'] is bool ? j['allow_calls'] as bool : true,
        relayOnly: j['relay_only'] is bool ? j['relay_only'] as bool : false,
        lowData: LowData.parse(j['low_data']),
        callsFrom: CallsFrom.parse(j['calls_from']),
        relayStrangers: j['relay_strangers'] == true,
        relayPolicy: RelayPolicy.parse(j['relay_policy']),
        defaultShowCaller: _optBool(j['defaults'], 'call_show_caller'),
        defaultSystemHistory: _optBool(j['defaults'], 'call_system_history'),
        rules: CallRules.fromJson(j['rules']),
      );

  static bool? _optBool(Object? m, String key) => m is Map && m[key] is bool ? m[key] as bool : null;

  @override
  bool operator ==(Object other) =>
      other is CallSettings &&
      other.allowCalls == allowCalls &&
      other.relayOnly == relayOnly &&
      other.lowData == lowData &&
      other.callsFrom == callsFrom &&
      other.relayStrangers == relayStrangers &&
      other.relayPolicy == relayPolicy &&
      other.defaultShowCaller == defaultShowCaller &&
      other.defaultSystemHistory == defaultSystemHistory &&
      other.rules == rules;

  @override
  int get hashCode => Object.hash(allowCalls, relayOnly, lowData, callsFrom, relayStrangers, relayPolicy, defaultShowCaller, defaultSystemHistory, rules);
}

/// Whose calls auto-answer takes (engine/auto_answer.rs).
enum AutoAnswerWho {
  anyone,
  contacts,
  listed;

  /// The core's value; anything unknown reads as the most restrictive choice, as in the core.
  static AutoAnswerWho parse(Object? v) => AutoAnswerWho.values.firstWhere((x) => x.name == v, orElse: () => AutoAnswerWho.listed);
}

/// An account whose calls are answered by themselves. [suspended]: its identity key changed
/// since it was listed, so its calls ring as usual until the user lists it again.
@immutable
class AutoAnswerAccount {
  final String accountId;
  final bool suspended;

  const AutoAnswerAccount(this.accountId, {this.suspended = false});

  factory AutoAnswerAccount.fromJson(Json j) => AutoAnswerAccount('${j['account_id']}', suspended: j['suspended'] == true);

  @override
  bool operator ==(Object other) => other is AutoAnswerAccount && other.accountId == accountId && other.suspended == suspended;

  @override
  int get hashCode => Object.hash(accountId, suspended);
}

/// Auto-answer of this device (engine/auto_answer.rs): never synced, changed only with the
/// account password.
@immutable
class AutoAnswerSettings {
  final bool enabled;
  final AutoAnswerWho who;
  /// Answer with the camera (off: the microphone only, even a video call).
  final bool video;
  final List<AutoAnswerAccount> accounts;

  const AutoAnswerSettings({this.enabled = false, this.who = AutoAnswerWho.listed, this.video = true, this.accounts = const []});

  static const defaults = AutoAnswerSettings();

  /// The core's limit on listed accounts.
  static const maxAccounts = 20;

  factory AutoAnswerSettings.fromJson(Json j) => AutoAnswerSettings(
        enabled: j['enabled'] == true,
        who: AutoAnswerWho.parse(j['who']),
        video: j['video'] is bool ? j['video'] as bool : true,
        accounts: [
          for (final a in (j['accounts'] is List ? j['accounts'] as List : const []))
            if (a is Map) AutoAnswerAccount.fromJson(Json.from(a)),
        ],
      );

  @override
  bool operator ==(Object other) =>
      other is AutoAnswerSettings &&
      other.enabled == enabled &&
      other.who == who &&
      other.video == video &&
      listEquals(other.accounts, accounts);

  @override
  int get hashCode => Object.hash(enabled, who, video, Object.hashAll(accounts));
}

/// One event emitted by the core: `{"event": name, "payload": ...}`.
class CoreEvent {
  final String name;
  final Object? payload;

  const CoreEvent(this.name, this.payload);

  Json get json => payload is Map ? Json.from(payload as Map) : <String, dynamic>{};

  static CoreEvent? tryParse(String raw) {
    try {
      final v = jsonDecode(raw);
      if (v is Map && v['event'] is String) return CoreEvent(v['event'] as String, v['payload']);
    } catch (_) {}
    return null;
  }
}

/// Event names emitted by the core.
abstract final class Events {
  /// A request of the core's secret store, answered by [Backend] itself.
  static const secretStore = 'secret_store';
  static const conversationUpdated = 'conversation_updated';
  static const conversationRemoved = 'conversation_removed';
  static const message = 'message';
  static const messageDeleted = 'message_deleted';
  static const typing = 'typing';
  static const presence = 'presence';
  static const connection = 'connection';
  static const contactUpdated = 'contact_updated';
  static const profileUpdated = 'profile_updated';
  static const devicesChanged = 'devices_changed';
  static const groupUpdated = 'group_updated';
  static const historySync = 'history_sync';
  static const loggedOut = 'logged_out';
  static const conversationsReset = 'conversations_reset';
  static const pinsChanged = 'pins_changed';
  static const callSignal = 'call_signal';
  static const fileTransferSignal = 'file_transfer_signal';
  static const groupCall = 'group_call';
  static const conferenceReminder = 'conference_reminder';
  static const groupCallSignal = 'group_call_signal';
  static const groupCallKey = 'group_call_key';
  static const deviceAlerts = 'device_alerts';
  static const phoneMoved = 'phone_moved';
  static const loginRequests = 'login_requests';
  static const ktAlerts = 'kt_alerts';
  static const liveLocations = 'live_locations';
  static const dndChanged = 'dnd_changed';
  static const callSettingsChanged = 'call_settings_changed';
  static const autoAnswerChanged = 'auto_answer_changed';
  static const mediaRetentionChanged = 'media_retention_changed';
  static const mediaSettingsChanged = 'media_settings_changed';
  static const mediaCheck = 'media_check';
  static const defaultDisappearingChanged = 'default_disappearing_changed';
  static const chatFoldersChanged = 'chat_folders_changed';
  static const notificationProfilesChanged = 'notification_profiles_changed';
  static const notice = 'notice';
  static const noticesChanged = 'notices_changed';
  static const noticeMediaProgress = 'notice_media_progress';
  static const callLog = 'call_log';
  static const localBackupSettings = 'local_backup_settings';
  static const localBackupProgress = 'local_backup_progress';
  static const localBackupDone = 'local_backup_done';
  static const missedCall = 'missed_call';
  static const sessionsChanged = 'sessions_changed';
  static const nearbyLinkSend = 'nearby_link_send';
  static const nearbyLinkClose = 'nearby_link_close';
  static const nearbyPeers = 'nearby_peers';
  static const nearbySettingsChanged = 'nearby_settings_changed';
  static const scheduledChanged = 'scheduled_changed';
  static const storiesChanged = 'stories_changed';
  static const phoneConfirmed = 'phone_confirmed';
}

/// Signaling message of a call (see crates/chat-core/src/engine/calls.rs).
/// Where a one-to-one call stands with captures (the core's engine/call_privacy.rs).
class CallPrivacy {
  final bool askedByMe;
  final bool askedByPeer;
  /// The peer's device can keep the call out of captures; null until it said.
  final bool? peerCan;

  const CallPrivacy({this.askedByMe = false, this.askedByPeer = false, this.peerCan});

  static CallPrivacy? fromJson(Object? j) => j is Map
      ? CallPrivacy(askedByMe: j['asked_by_me'] == true, askedByPeer: j['asked_by_peer'] == true, peerCan: j['peer_can'] is bool ? j['peer_can'] as bool : null)
      : null;

  /// Either side asked: the call is kept out of captures until it ends.
  bool get protected => askedByMe || askedByPeer;

  /// What the core said, on top of what is known here: a request is never taken back.
  CallPrivacy merge(CallPrivacy? next) => next == null
      ? this
      : CallPrivacy(askedByMe: askedByMe || next.askedByMe, askedByPeer: askedByPeer || next.askedByPeer, peerCan: next.peerCan ?? peerCan);
}

class CallSignalEvent {
  final String accountId;
  final int deviceId;
  /// Direct conversation with the caller (null for signals from our own devices).
  final String? conversationId;
  final String callId;
  final String kind;
  final Json? data;
  /// Sent by one of our own devices (answered / declined there).
  final bool fromMe;
  /// Media must go through the TURN relay only (caller not accepted: hide our IP address).
  final bool relay;
  /// Auto-answer (state/auto_answer.dart): this device answers this offer by itself. Only ever
  /// true on a one-to-one "offer" from someone else.
  final bool autoAnswer;
  /// With [autoAnswer]: answer with the camera; false means the microphone only, even when the
  /// offer is a video call.
  final bool autoAnswerVideo;
  /// With "offer", "answer" and "protect".
  final CallPrivacy? privacy;

  const CallSignalEvent({
    required this.accountId,
    required this.deviceId,
    this.conversationId,
    required this.callId,
    required this.kind,
    this.data,
    required this.fromMe,
    this.relay = false,
    this.autoAnswer = false,
    this.autoAnswerVideo = false,
    this.privacy,
  });

  factory CallSignalEvent.fromJson(Json j) => CallSignalEvent(
        accountId: '${j['account_id']}',
        deviceId: (j['device_id'] as num?)?.toInt() ?? 0,
        conversationId: j['conversation_id'] as String?,
        callId: '${j['call_id']}',
        kind: '${j['kind']}',
        data: j['data'] is Map ? Json.from(j['data'] as Map) : null,
        fromMe: j['from_me'] == true,
        relay: j['relay'] == true,
        autoAnswer: j['auto_answer'] == true,
        autoAnswerVideo: j['auto_answer'] == true && j['auto_answer_video'] == true,
        privacy: CallPrivacy.fromJson(j['privacy']),
      );
}

/// One device in a group call.
class GroupCallParticipant {
  final String accountId;
  final int deviceId;
  /// This very device.
  final bool me;
  /// Not a contact: the pair goes through the TURN relay only.
  final bool relay;
  /// This device is recording the call (a conference whose rule allows it).
  final bool recording;
  /// Its hand is raised: since when (ms, the core's clock; orders the queue).
  final int? hand;
  /// It can keep the call out of captures; null until it said.
  final bool? noCapture;
  /// Its stream tag on the media server (large calls): the stream id of what it sends there.
  final String? tag;
  /// In a large call with an app that cannot take part in it ("needs an update").
  final bool outdated;

  const GroupCallParticipant({
    required this.accountId,
    required this.deviceId,
    this.me = false,
    this.relay = false,
    this.recording = false,
    this.hand,
    this.noCapture,
    this.tag,
    this.outdated = false,
  });

  String get key => '$accountId:$deviceId';

  factory GroupCallParticipant.fromJson(Json j) => GroupCallParticipant(
        accountId: '${j['account_id']}',
        deviceId: (j['device_id'] as num?)?.toInt() ?? 0,
        me: j['me'] == true,
        relay: j['relay'] == true,
        recording: j['recording'] == true,
        hand: (j['hand'] as num?)?.toInt(),
        noCapture: j['no_capture'] is bool ? j['no_capture'] as bool : null,
        tag: j['tag'] is String && (j['tag'] as String).isNotEmpty ? j['tag'] as String : null,
        outdated: j['outdated'] == true,
      );
}

/// State of a group call (see crates/chat-core/src/engine/group_calls.rs).
class GroupCallInfo {
  final String groupId;
  final String conversationId;
  final String callId;
  final String startedBy;
  final int startedAt;
  final bool video;
  final List<GroupCallParticipant> participants;
  /// This device is in the call.
  final bool joined;
  /// This device should ring.
  final bool ringing;
  /// The call is over.
  final bool ended;
  final int maxParticipants;
  /// Who may record: "none" | "creator" | "all"; null when the group is not a conference.
  final String? recordingRule;
  /// This device may record (never on phones in this version).
  final bool canRecord;
  /// Someone in the call asked to keep it out of captures: until it ends.
  final bool protected;
  /// We are (one of) those who asked.
  final bool protectAskedByMe;
  /// We asked the conference's organiser for it, who has not answered yet.
  final bool protectAsking;
  /// Asking turns it on (always, outside conferences); else it goes to the organiser.
  final bool protectDecides;
  /// People who ask us, who decide in this conference, to keep it out of captures.
  final List<String> captureRequests;
  /// People who record and wait for us to agree; until then nothing of ours is sent.
  final List<String> consentTo;
  /// We are a group admin: we may take someone out of the call.
  final bool canRemove;
  /// A group admin took us out of this call: no joining it again.
  final bool removed;
  /// Joining with this many others already in the call starts muted.
  final int autoMuteFrom;
  /// The call goes through the media server (large call, frames end-to-end encrypted).
  final bool sfu;

  const GroupCallInfo({
    required this.groupId,
    required this.conversationId,
    required this.callId,
    required this.startedBy,
    required this.startedAt,
    required this.video,
    required this.participants,
    required this.joined,
    required this.ringing,
    required this.ended,
    required this.maxParticipants,
    this.recordingRule,
    this.canRecord = false,
    this.protected = false,
    this.protectAskedByMe = false,
    this.protectAsking = false,
    this.protectDecides = true,
    this.captureRequests = const [],
    this.consentTo = const [],
    this.canRemove = false,
    this.removed = false,
    this.autoMuteFrom = 4,
    this.sfu = false,
  });

  factory GroupCallInfo.fromJson(Json j) => GroupCallInfo(
        groupId: '${j['group_id']}',
        conversationId: '${j['conversation_id']}',
        callId: '${j['call_id']}',
        startedBy: '${j['started_by']}',
        startedAt: (j['started_at'] as num?)?.toInt() ?? 0,
        video: j['video'] == true,
        participants: j['participants'] is List
            ? (j['participants'] as List).whereType<Map>().map((p) => GroupCallParticipant.fromJson(Json.from(p))).toList()
            : const [],
        joined: j['joined'] == true,
        ringing: j['ringing'] == true,
        ended: j['ended'] == true,
        maxParticipants: (j['max_participants'] as num?)?.toInt() ?? 8,
        recordingRule: j['recording_rule'] is String ? j['recording_rule'] as String : null,
        canRecord: j['can_record'] == true,
        protected: j['privacy'] is Map && (j['privacy'] as Map)['protected'] == true,
        protectAskedByMe: j['privacy'] is Map && (j['privacy'] as Map)['asked_by_me'] == true,
        protectAsking: j['privacy'] is Map && (j['privacy'] as Map)['asking'] == true,
        protectDecides: j['privacy'] is! Map || (j['privacy'] as Map)['decides'] != false,
        captureRequests: j['capture_requests'] is List ? (j['capture_requests'] as List).whereType<String>().toList() : const [],
        consentTo: j['consent_to'] is List ? (j['consent_to'] as List).whereType<String>().toList() : const [],
        canRemove: j['can_remove'] == true,
        removed: j['removed'] == true,
        autoMuteFrom: (j['auto_mute_from'] as num?)?.toInt() ?? 4,
        sfu: j['sfu'] == true,
      );
}

/// A sender's media key in a large call (event `group_call_key`, and `group_call_keys`).
/// [me]: our own sending key, used from [switchInMs] on; the others decrypt the frames of the
/// stream tagged [tag].
class GroupCallKey {
  final String conversationId;
  final String callId;
  final String accountId;
  final int deviceId;
  final String tag;
  /// Base64 of the 32-byte key material.
  final String key;
  final int index;
  final bool me;
  final int switchInMs;

  const GroupCallKey({
    required this.conversationId,
    required this.callId,
    required this.accountId,
    required this.deviceId,
    required this.tag,
    required this.key,
    required this.index,
    this.me = false,
    this.switchInMs = 0,
  });

  factory GroupCallKey.fromJson(Json j) => GroupCallKey(
        conversationId: '${j['conversation_id']}',
        callId: '${j['call_id']}',
        accountId: '${j['account_id']}',
        deviceId: (j['device_id'] as num?)?.toInt() ?? 0,
        tag: '${j['tag'] ?? ''}',
        key: '${j['key'] ?? ''}',
        index: (j['index'] as num?)?.toInt() ?? -1,
        me: j['me'] == true,
        switchInMs: (j['switch_in_ms'] as num?)?.toInt() ?? 0,
      );
}

/// Where and how to connect to the media server for the large call we are in.
class GroupCallSfuAccess {
  final String url;
  final String token;
  /// Our stream tag in the media server's room.
  final String tag;
  const GroupCallSfuAccess({required this.url, required this.token, required this.tag});
  factory GroupCallSfuAccess.fromJson(Json j) => GroupCallSfuAccess(url: '${j['url'] ?? ''}', token: '${j['token'] ?? ''}', tag: '${j['tag'] ?? ''}');
}

/// WebRTC signaling of one pair in a group call.
class GroupCallSignalEvent {
  final String groupId;
  final String conversationId;
  final String callId;
  final String accountId;
  final int deviceId;
  /// "offer" | "answer" | "ice" | "hangup" | "media" | "mute" (the sender asks us to mute),
  /// or for the whole call "react" (`{"emoji"}`) | "remove" (`{"account_id"}` was taken out of
  /// the call by the sender, a group admin)
  final String kind;
  final Json? data;
  final bool relay;

  const GroupCallSignalEvent({
    required this.groupId,
    required this.conversationId,
    required this.callId,
    required this.accountId,
    required this.deviceId,
    required this.kind,
    this.data,
    this.relay = false,
  });

  factory GroupCallSignalEvent.fromJson(Json j) => GroupCallSignalEvent(
        groupId: '${j['group_id']}',
        conversationId: '${j['conversation_id']}',
        callId: '${j['call_id']}',
        accountId: '${j['account_id']}',
        deviceId: (j['device_id'] as num?)?.toInt() ?? 0,
        kind: '${j['kind']}',
        data: j['data'] is Map ? Json.from(j['data'] as Map) : null,
        relay: j['relay'] == true,
      );
}

class Backend {
  /// [secrets]: the phone's secret store (services/secret_store.dart), which the core asks for
  /// the key saved by "remember the password on this phone". Without one (tests) the core is
  /// told there is none.
  Backend(this._invoke, Stream<String> rawEvents, {this.secrets}) {
    _sub = rawEvents.listen((raw) {
      final e = CoreEvent.tryParse(raw);
      if (e == null) return;
      if (e.name == Events.secretStore) {
        // A request of the core's secret store: answered here and never passed on to the
        // app's listeners (a "set" carries the key to save).
        unawaited(_answerSecretStore(e.json));
        return;
      }
      _events.add(e);
    });
  }

  final SecretStorage? secrets;

  Future<void> _answerSecretStore(Json req) async {
    final reply = await answerSecretStore(secrets, req);
    try {
      await _invoke('secret_store_reply', jsonEncode(reply));
    } catch (_) {
      // The core gives up on the request by itself.
    }
  }

  final Invoker _invoke;
  final _events = StreamController<CoreEvent>.broadcast();
  late final StreamSubscription<String> _sub;

  /// All core events.
  Stream<CoreEvent> get events => _events.stream;

  Stream<T> _on<T>(String name, T Function(CoreEvent e) parse) =>
      _events.stream.where((e) => e.name == name).map(parse);

  // --- typed event streams ----------------------------------------------------
  Stream<Conversation> get onConversationUpdated => _on(Events.conversationUpdated, (e) => Conversation.fromJson(e.json));
  Stream<String> get onConversationRemoved => _on(Events.conversationRemoved, (e) => '${e.json['conversation_id']}');
  Stream<MessageEvent> get onMessage => _on(Events.message, (e) => MessageEvent.fromJson(e.json));
  Stream<MessageDeletedEvent> get onMessageDeleted => _on(Events.messageDeleted, (e) => MessageDeletedEvent.fromJson(e.json));
  Stream<TypingEvent> get onTyping => _on(Events.typing, (e) => TypingEvent.fromJson(e.json));
  Stream<Presence> get onPresence => _on(Events.presence, (e) => Presence.fromJson(e.json));
  Stream<String> get onConnection => _on(Events.connection, (e) => '${e.payload}');
  Stream<Contact> get onContactUpdated => _on(Events.contactUpdated, (e) => Contact.fromJson(e.json));
  Stream<Profile> get onProfileUpdated => _on(Events.profileUpdated, (e) => Profile.fromJson(e.json));
  Stream<void> get onDevicesChanged => _on(Events.devicesChanged, (e) {});
  /// Current new-device alerts (empty after dismissing).
  Stream<bool> get onPhoneMoved => _on(Events.phoneMoved, (e) => e.payload == true);
  Stream<List<NewDeviceAlert>> get onDeviceAlerts => _on(Events.deviceAlerts, (e) => _jsonList(e.payload).map(NewDeviceAlert.fromJson).toList());
  /// Current logins waiting for approval.
  Stream<List<LoginRequestInfo>> get onLoginRequests =>
      _on(Events.loginRequests, (e) => _jsonList(e.payload).map(LoginRequestInfo.fromJson).toList());
  /// Current key transparency alerts (empty after dismissing).
  Stream<List<KtAlert>> get onKtAlerts => _on(Events.ktAlerts, (e) => _jsonList(e.payload).map(KtAlert.fromJson).toList());
  Stream<List<ActiveLiveLocation>> get onLiveLocations =>
      _on(Events.liveLocations, (e) => _jsonList(e.payload).map(ActiveLiveLocation.fromJson).toList());
  Stream<GroupInfo> get onGroupUpdated => _on(Events.groupUpdated, (e) => GroupInfo.fromJson(e.json));
  Stream<HistorySyncEvent> get onHistorySync => _on(Events.historySync, (e) => HistorySyncEvent.fromJson(e.json));
  /// The conversation list was replaced wholesale (temporary mode toggled).
  Stream<void> get onConversationsReset => _on(Events.conversationsReset, (e) {});

  /// The pinned messages of a conversation changed (payload: its id).
  Stream<String> get onPinsChanged => _on(Events.pinsChanged, (e) => '${e.json['conversation_id']}');
  /// A signal of a direct file transfer from the peer's device (state/transfers.dart).
  Stream<Json> get onFileTransferSignal => _on(Events.fileTransferSignal, (e) => e.json);
  Stream<CallSignalEvent> get onCallSignal => _on(Events.callSignal, (e) => CallSignalEvent.fromJson(e.json));
  /// State of a group call (also its end: `ended`).
  Stream<GroupCallInfo> get onGroupCall => _on(Events.groupCall, (e) => GroupCallInfo.fromJson(e.json));
  /// A conference starts in 10 minutes ("soon") or now ("start").
  Stream<ConferenceReminder> get onConferenceReminder => _on(Events.conferenceReminder, (e) => ConferenceReminder.fromJson(e.json));
  Stream<GroupCallSignalEvent> get onGroupCallSignal => _on(Events.groupCallSignal, (e) => GroupCallSignalEvent.fromJson(e.json));
  /// A media key of a large group call (ours or another participant's).
  Stream<GroupCallKey> get onGroupCallKey => _on(Events.groupCallKey, (e) => GroupCallKey.fromJson(e.json));
  /// Do not disturb changed (here or synced from another device): its end, 0 = off.
  Stream<int> get onDndChanged => _on(Events.dndChanged, (e) => _dndUntil(e.json));
  /// Call privacy settings changed (here or synced from another device).
  Stream<CallSettings> get onCallSettingsChanged => _on(Events.callSettingsChanged, (e) => CallSettings.fromJson(e.json));
  /// Auto-answer of this device changed (only ever here: the setting is not synced).
  Stream<AutoAnswerSettings> get onAutoAnswerChanged => _on(Events.autoAnswerChanged, (e) => AutoAnswerSettings.fromJson(e.json));
  /// Photo quality or auto-download rules changed (here or synced from another device).
  Stream<MediaSettings> get onMediaSettingsChanged => _on(Events.mediaSettingsChanged, (e) => MediaSettings.fromJson(e.json));
  /// Media retention period changed (here or synced from another device).
  Stream<MediaRetention> get onMediaRetentionChanged => _on(Events.mediaRetentionChanged, (e) => MediaRetention.fromJson(e.json));
  /// The default disappearing timer changed (here or synced from another device): seconds, 0 = off.
  Stream<int> get onDefaultDisappearingChanged => _on(Events.defaultDisappearingChanged, (e) => _defaultTimer(e.json));
  /// The chat folders changed (here or synced from another device).
  Stream<NotificationProfiles> get onNotificationProfilesChanged =>
      _on(Events.notificationProfilesChanged, (e) => NotificationProfiles.fromJson(e.json));
  Stream<ChatFolders> get onChatFoldersChanged => _on(Events.chatFoldersChanged, (e) => ChatFolders.fromJson(e.json));
  /// A media check ran in the core (start, after each retention pass, on demand).
  Stream<MediaCheck> get onMediaCheck => _on(Events.mediaCheck, (e) => MediaCheck.fromJson(e.json));
  /// A notice from the server operator arrived (signature already checked by the core).
  Stream<Notice> get onNotice => _on(Events.notice, (e) => Notice.fromJson(e.json));
  /// The number of unread notices changed (read here or on another device, deleted).
  /// The call log changed (recorded, deleted, cleared, seen; here or on another device): the
  /// missed calls not seen yet.
  Stream<int> get onCallLog => _on(Events.callLog, (e) => (e.json['unseen'] as num?)?.toInt() ?? 0);
  /// Local backups (engine/backup.rs): settings changed, progress (0..1) of a backup or
  /// restore, a backup written (Android copies it to the folder the user picked).
  Stream<LocalBackupSettings> get onLocalBackupSettings => _on(Events.localBackupSettings, (e) => LocalBackupSettings.fromJson(e.json));
  /// A restore checks the whole file first (the first half of its progress), then applies it.
  Stream<double> get onLocalBackupProgress => _on(Events.localBackupProgress, (e) {
        final total = (e.json['total'] as num?)?.toDouble() ?? 0;
        final part = total <= 0 ? 0.0 : (((e.json['done'] as num?)?.toDouble() ?? 0) / total).clamp(0.0, 1.0);
        return switch (e.json['phase']) { 'verify' => part / 2, 'restore' => 0.5 + part / 2, _ => part };
      });
  Stream<LocalBackupResult> get onLocalBackupDone => _on(Events.localBackupDone, (e) => LocalBackupResult.fromJson(e.json));
  /// A call nobody answered on any of our devices was recorded (notification).
  Stream<MissedCallEvent> get onMissedCall => _on(Events.missedCall, (e) => MissedCallEvent.fromJson(e.json));
  /// How much of a notice's video is here (0 to 1), while it is being downloaded.
  Stream<({int id, double part})> get onNoticeMediaProgress => _on(Events.noticeMediaProgress, (e) {
        double n(String k) => (e.json[k] as num?)?.toDouble() ?? 0;
        return (id: n('id').toInt(), part: n('total') <= 0 ? 0.0 : (n('done') / n('total')).clamp(0.0, 1.0));
      });
  Stream<int> get onNoticesChanged => _on(Events.noticesChanged, (e) => e.json['unread'] is num ? (e.json['unread'] as num).toInt() : 0);
  /// The sessions of a conversation changed (list, a title, a pin, the current one; payload:
  /// its id): the sessions list reloads.
  Stream<String> get onSessionsChanged => _on(Events.sessionsChanged, (e) => '${e.json['conversation_id']}');
  /// The scheduled messages of a conversation changed (payload: its id): scheduled, edited,
  /// sent, or one the core could not send at its time (it stays, with its error).
  Stream<String> get onScheduledChanged => _on(Events.scheduledChanged, (e) => '${e.json['conversation_id']}');
  /// Bytes to write on a link to a phone nearby, in the order of the events.
  Stream<({String linkId, Uint8List data})> get onNearbyLinkSend =>
      _on(Events.nearbyLinkSend, (e) => (linkId: '${e.json['link_id']}', data: base64Decode('${e.json['data']}')));
  /// The core is done with a link: what was to be sent before still goes, then it is closed.
  Stream<({String linkId, String reason})> get onNearbyLinkClose =>
      _on(Events.nearbyLinkClose, (e) => (linkId: '${e.json['link_id']}', reason: '${e.json['reason']}'));
  Stream<List<NearbyPeer>> get onNearbyPeers => _on(Events.nearbyPeers, (e) => _jsonList(e.json['peers']).map(NearbyPeer.fromJson).toList());
  Stream<NearbySettings> get onNearbySettingsChanged => _on(Events.nearbySettingsChanged, (e) => NearbySettings.fromJson(e.json));
  /// The stories changed (a new one, one that ended, its photo, who saw ours): read them again.
  Stream<void> get onStoriesChanged => _on(Events.storiesChanged, (e) {});
  /// Our phone number was confirmed by the code sent from it (payload: the number).
  Stream<String> get onPhoneConfirmed => _on(Events.phoneConfirmed, (e) => '${e.json['phone'] ?? ''}');
  Stream<LoggedOutEvent> get onLoggedOut => _on(Events.loggedOut, (e) => LoggedOutEvent.fromJson(e.json));

  Future<void> dispose() async {
    await _sub.cancel();
    await _events.close();
  }

  /// Runs [cmd] with [req] (encoded as JSON, `null` for commands without a request) and
  /// returns the decoded result. Throws [CoreError].
  Future<dynamic> call(String cmd, [Object? req]) async {
    String out;
    try {
      out = await _invoke(cmd, jsonEncode(req));
    } catch (e) {
      throw parseError(e);
    }
    if (out.isEmpty) return null;
    return jsonDecode(out);
  }

  static List<Json> _jsonList(Object? v) => v is List ? v.whereType<Map>().map(Json.from).toList() : const [];

  Future<Json> _obj(String cmd, [Object? req]) async => Json.from((await call(cmd, req)) as Map);
  Future<List<Json>> _list(String cmd, [Object? req]) async =>
      ((await call(cmd, req)) as List).whereType<Map>().map(Json.from).toList();

  // --- app / onboarding -------------------------------------------------------
  Future<AppState> getState() async => AppState.fromJson(await _obj('get_state'));
  Future<ServerInfo> checkServer(String url) async => ServerInfo.fromJson(await _obj('check_server', {'url': url}));
  Future<RegisterResult> register({required String serverUrl, required String password, required String deviceName, String? seedPassphrase}) async =>
      RegisterResult.fromJson(await _obj('register', {
        'server_url': serverUrl,
        'password': password,
        'device_name': deviceName,
        'seed_passphrase': ?seedPassphrase,
      }));
  Future<AccountInfo> login({
    required String serverUrl,
    required String number,
    required String password,
    required String deviceName,
    String? totp,
  }) async =>
      AccountInfo.fromJson(await _obj('login', {
        'server_url': serverUrl,
        'number': number,
        'password': password,
        'device_name': deviceName,
        'totp': ?totp,
      }));
  Future<AccountInfo> recover({
    required String serverUrl,
    required String number,
    required List<String> mnemonic,
    required String newPassword,
    required String deviceName,
    String? seedPassphrase,
  }) async =>
      AccountInfo.fromJson(await _obj('recover', {
        'server_url': serverUrl,
        'number': number,
        'mnemonic': mnemonic,
        'new_password': newPassword,
        'device_name': deviceName,
        'seed_passphrase': ?seedPassphrase,
      }));

  // --- passkeys (chat-core engine/passkey.rs) -----------------------------------
  // The system's dialogs are in services/passkeys.dart; [Json] values go between them and the
  // core as they are.
  Future<Passkeys> passkeyList() async => Passkeys.fromJson(await _obj('passkey_list'));
  /// What the "create a passkey" dialog needs.
  Future<Json> passkeyCreateOptions() => _obj('passkey_create_options');
  Future<Passkey> passkeyAdd({required String password, required Json created, required String platform}) async =>
      Passkey.fromJson(await _obj('passkey_add', {
        'password': password,
        'attestation_object': created['attestation_object'],
        'credential_id': created['credential_id'],
        'prf_output': created['prf_output'],
        'platform': platform,
      }));
  Future<void> passkeyRemove(String id) => call('passkey_remove', {'id': id});
  /// Logged out: what the "use a passkey" dialog needs, before [passkeyRecover] or [passkeyAddDevice].
  Future<Json> passkeyRecoverBegin(String serverUrl) => _obj('passkey_recover_begin', {'url': serverUrl});
  /// New password, every other device signed out, new 24 words.
  Future<AccountInfo> passkeyRecover({
    required String serverUrl,
    required String challenge,
    required Json assertion,
    required String newPassword,
    required String deviceName,
  }) async =>
      AccountInfo.fromJson(await _obj('passkey_recover', {
        'server_url': serverUrl,
        'challenge': challenge,
        'assertion': assertion,
        'new_password': newPassword,
        'device_name': deviceName,
      }));
  /// Adds this phone; the other devices, the password and the 24 words stay as they are.
  Future<AccountInfo> passkeyAddDevice({
    required String serverUrl,
    required String challenge,
    required Json assertion,
    required String deviceName,
  }) async =>
      AccountInfo.fromJson(await _obj('passkey_add_device', {
        'server_url': serverUrl,
        'challenge': challenge,
        'assertion': assertion,
        'device_name': deviceName,
      }));

  // --- calls ------------------------------------------------------------------
  /// Sends a call signal end-to-end encrypted to [accountId] (or to our own other devices).
  Future<void> callSignal({
    required String accountId,
    required String callId,
    required String kind,
    Object? data,
    int? targetDevice,
    bool toOwnDevices = false,
  }) =>
      call('call_signal', {
        'account_id': accountId,
        'call_id': callId,
        'kind': kind,
        'data': data,
        'target_device': targetDevice,
        'to_own_devices': toOwnDevices,
      });

  // --- direct file transfers (crates/chat-core/src/engine/file_transfers.rs) ------------
  /// Offers files to the peer of a direct conversation; returns the transfer's id.
  /// [directOk]: with relay-only calls on, the user agreed that this transfer shows their IP address.
  Future<String> fileTransferOffer(String conversationId, List<Map<String, Object>> files, {bool directOk = false}) async =>
      '${(await _obj('file_transfer_offer', {'conversation_id': conversationId, 'files': files, 'direct_ok': directOk}))['transfer_id']}';

  Future<void> fileTransferSignal({required String accountId, required String transferId, required String kind, Object? data, required int? targetDevice, bool directOk = false}) =>
      call('file_transfer_signal', {'account_id': accountId, 'transfer_id': transferId, 'kind': kind, 'data': data, 'target_device': targetDevice, 'direct_ok': directOk});

  Future<void> fileTransferStatus(String transferId, String status, {int? device}) =>
      call('file_transfer_status', {'transfer_id': transferId, 'status': status, 'device': device});

  /// The key of an open transfer (base64), for the native side that seals and opens its files.
  Future<String> fileTransferKey(String transferId) async => '${(await _obj('file_transfer_key', {'transfer_id': transferId}))['key']}';

  /// Keeps (or forgets) what this device needs to go on with a transfer after a restart.
  Future<void> fileTransferLocalSet(String transferId, String? local) => call('file_transfer_local_set', {'transfer_id': transferId, 'local': local});

  /// The open transfers that can be picked up again: `{conversation_id, account_id, entry, local}`.
  Future<List<Json>> fileTransfersResumable() => _list('file_transfers_resumable');

  // --- group calls (full mesh, or the media server for large ones; see
  // crates/chat-core/src/engine/group_calls.rs) ---------
  /// Starts a call in a group conversation and rings the members (joins the running one).
  /// [sfu]: ask for a large call through the media server (used when the server has one).
  /// [privacy]: what this phone says about captures (state/call_privacy.dart `GroupPrivacy.request`).
  Future<GroupCallInfo> groupCallStart(String conversationId, {bool video = false, bool sfu = false, Map<String, bool>? privacy}) async =>
      GroupCallInfo.fromJson(Json.from(await call('group_call_start',
          {'conversation_id': conversationId, 'video': video, 'sfu': sfu, 'privacy': ?privacy}) as Map));

  /// [sfuCapable]: this app can encrypt frames (the core refuses a large call without it).
  Future<GroupCallInfo> groupCallJoin(String conversationId, String callId, {bool video = false, bool sfuCapable = false, Map<String, bool>? privacy}) async =>
      GroupCallInfo.fromJson(Json.from(await call('group_call_join',
          {'conversation_id': conversationId, 'call_id': callId, 'video': video, 'sfu_capable': sfuCapable, 'privacy': ?privacy}) as Map));

  /// The media server, admission token and our stream tag for the large call we are in.
  Future<GroupCallSfuAccess> groupCallSfu(String conversationId) async =>
      GroupCallSfuAccess.fromJson(Json.from(await call('group_call_sfu', {'conversation_id': conversationId}) as Map));

  /// Every media key of the large call we are in (ours and the others').
  Future<List<GroupCallKey>> groupCallKeys(String conversationId) async {
    final r = await call('group_call_keys', {'conversation_id': conversationId});
    return r is List ? [for (final k in r.whereType<Map>()) GroupCallKey.fromJson(Json.from(k))] : const [];
  }

  Future<void> groupCallLeave(String conversationId) => call('group_call_leave', {'conversation_id': conversationId});

  /// Stops ringing here and on our other devices.
  Future<void> groupCallDecline(String conversationId) => call('group_call_decline', {'conversation_id': conversationId});

  /// Still in the call (every few seconds); without it the core leaves after a minute.
  Future<void> groupCallHeartbeat(String conversationId) => call('group_call_heartbeat', {'conversation_id': conversationId});

  /// The call in progress in a group conversation, if any.
  Future<GroupCallInfo?> groupCallState(String conversationId) async {
    final r = await call('group_call_state', {'conversation_id': conversationId});
    return r is Map ? GroupCallInfo.fromJson(Json.from(r)) : null;
  }

  /// WebRTC signaling to one participant ("offer" only to larger (account, device) pairs), or
  /// (kinds "hand", "react", "remove") a signal of ours to the whole call.
  Future<void> groupCallSignal({
    required String conversationId,
    required String callId,
    required String accountId,
    required int deviceId,
    required String kind,
    Object? data,
  }) =>
      call('group_call_signal', {
        'conversation_id': conversationId,
        'call_id': callId,
        'account_id': accountId,
        'device_id': deviceId,
        'kind': kind,
        'data': data,
      });

  /// Adds the call to the conversation history.
  Future<void> recordCall({
    required String conversationId,
    required String callId,
    required String callerAccountId,
    required String status,
    required int durationMs,
    required int startedAt,
    bool dropped = false,
  }) =>
      call('record_call', {
        'conversation_id': conversationId,
        'call_id': callId,
        'caller_account_id': callerAccountId,
        'status': status,
        'duration_ms': durationMs,
        'started_at': startedAt,
        // An answered call whose connection was lost ("Call dropped").
        if (dropped) 'dropped': true,
      });

  // --- call log (Calls tab; crates/chat-core/src/engine/call_log.rs) -----------------------

  /// Newest first; [filter] "missed" keeps the missed calls only.
  Future<List<CallLogEntry>> callLog({String filter = 'all'}) async =>
      (await _list('call_log', {'filter': filter})).map(CallLogEntry.fromJson).toList();

  Future<int> callLogUnseen() async => _unseen(await call('call_log_unseen'));

  /// The Calls tab was opened: the missed calls so far are seen (on our other devices too).
  Future<int> callLogMarkSeen() async => _unseen(await call('call_log_mark_seen'));

  /// Deletes calls from the log and from their chats, on all our devices.
  Future<void> callLogDelete(List<String> messageIds) => call('call_log_delete', {'message_ids': messageIds});

  /// Deletes every call from the log and from the chats, on all our devices.
  Future<void> callLogClear() => call('call_log_clear');

  /// Every group call in progress.
  Future<List<GroupCallInfo>> groupCallsActive() async => (await _list('group_calls_active')).map(GroupCallInfo.fromJson).toList();

  static int _unseen(Object? v) => v is Map && v['unseen'] is num ? (v['unseen'] as num).toInt() : 0;

  /// Anonymous rating of a one-to-one call that just ended: 1..5 [stars], whether it was a
  /// [video] call, what went wrong ([issues], the codes of kCallRatingIssues in
  /// state/call_rating.dart; empty for a good call) and the app's [version]. Nothing about the
  /// peer or the call itself is sent.
  /// [stats]: the call's technical statistics (state/call_stats.dart), only when the person
  /// ticked "Include technical call statistics".
  Future<void> callFeedback({required int stars, required bool video, required List<String> issues, required String version, Map<String, Object?>? stats}) =>
      call('call_feedback', {'stars': stars, 'video': video, 'issues': issues, 'version': version, 'stats': ?stats});

  /// STUN / TURN servers for WebRTC (`{urls, username?, credential?}` maps).
  Future<List<Json>> getIceServers() async {
    final r = await _obj('get_ice_servers');
    return (r['ice_servers'] as List? ?? const []).whereType<Map>().map(Json.from).toList();
  }

  /// The same servers, asked ahead of a call that may never happen (one that still rings): the
  /// server counts nothing.
  Future<List<Json>> prepareIceServers() async {
    final r = await _obj('prepare_ice_servers');
    return (r['ice_servers'] as List? ?? const []).whereType<Map>().map(Json.from).toList();
  }

  /// Unlinks this device on the server and wipes all local data.
  Future<void> logout() => call('logout');

  // --- accounts saved on this phone (local profiles, chat_core::profiles) ------
  // Opening or closing a profile swaps the core under the app: the session state is reloaded
  // afterwards (state/profiles.dart).
  Future<List<ProfileCard>> listProfiles() async => (await _list('profiles_list')).map(ProfileCard.fromJson).toList();
  Future<void> openProfile({required String id, required String password, bool remember = false}) =>
      call('profile_open', {'id': id, 'password': password, 'remember': remember});
  Future<void> openProfileByNumber({required String number, required String password, bool remember = false}) =>
      call('profile_open_by_number', {'number': number, 'password': password, 'remember': remember});
  /// Opens a profile with "remember the password" on, without a password ("password_required" otherwise).
  Future<void> openProfileAuto(String id) => call('profile_open_auto', {'id': id});
  /// App start: opens the most recent profile with "remember the password" on (once per run).
  Future<bool> autoOpenProfiles() async => (await _obj('profiles_auto_open'))['opened'] == true;
  /// "Remember the password on this phone" (opt-in, per profile; engine/local_lock.rs): on, the
  /// database key is kept in the phone's secret store (iOS Keychain, Android Keystore) and the
  /// account opens at startup without the password.
  Future<void> setAutoUnlock({required bool enabled, String? password}) =>
      call('set_auto_unlock', {'enabled': enabled, 'password': ?password});
  /// Quick switch to an account opened with its password since the app started
  /// (error "password_required" otherwise).
  Future<void> switchProfile(String id) => call('profile_switch', {'id': id});
  /// Locks the active account (it stays on this phone, logged in) and starts a blank profile.
  Future<void> closeProfile() => call('profile_close');
  /// Deletes the local data of a profile that is not active (forgotten password).
  Future<void> forgetProfile(String id) => call('profile_forget', {'id': id});
  /// Remote wipe: deletes the saved accounts this phone was removed from; returns their ids.
  Future<List<String>> checkRevoked() async =>
      ((await _obj('profiles_check_revoked'))['wiped'] as List? ?? const []).map((e) => '$e').toList();
  Future<CurrentProfile> currentProfile() async => CurrentProfile.fromJson(await _obj('profile_current'));
  Future<void> setProfileVisible(bool visible) => call('profile_set_visible', {'visible': visible});

  // --- connection (chat-core proxy.rs) ----------------------------------------
  // The user's own SOCKS5 proxy: one setting for this phone, usable before logging in.
  Future<ProxySettings> proxyGet() async => ProxySettings.fromJson(await _obj('proxy_get'));
  /// Saves and applies at once (everything reconnects). [req]: proxyRequest (state/proxy.dart).
  Future<ProxySettings> proxySet(Json req) async => ProxySettings.fromJson(await _obj('proxy_set', req));
  /// Whether the server answers through the proxy as entered, saved or not. Without
  /// [serverUrl]: the server of the open account. Errors: the proxy_* codes.
  Future<void> proxyTest(Json req, {String? serverUrl}) => call('proxy_test', {...req, 'server_url': ?serverUrl});

  // --- protection under pressure (chat-core guard.rs) -------------------------
  /// The app lock: checks the account password and, at the same time, the emergency password
  /// (which unlocks too, after deleting the hidden accounts on this phone). Wrong passwords
  /// count towards "delete after wrong passwords".
  Future<AppUnlock> appLockUnlock(String password) async => AppUnlock.fromJson(await _obj('app_lock_unlock', {'password': password}));
  /// The app lock was opened with biometrics: the count of wrong passwords starts again.
  Future<void> appLockBiometricOk() => call('app_lock_biometric_ok');
  Future<GuardSettings> guardGet() async => GuardSettings.fromJson(await _obj('guard_get'));
  /// Sets or replaces the emergency password; [password] is the account password (proof).
  Future<void> guardSetDuress({required String password, required String duress}) =>
      call('guard_set_duress', {'password': password, 'duress': duress});
  Future<void> guardClearDuress(String password) => call('guard_clear_duress', {'password': password});
  /// What the emergency password deletes from the account that stays open: every conversation
  /// ([all]) or only its disappearing and view-once messages.
  Future<GuardSettings> guardSetDuressAll({required String password, required bool all}) async =>
      GuardSettings.fromJson(await _obj('guard_set_duress_all', {'password': password, 'all': all}));
  Future<GuardSettings> guardSetAttempts({required String password, required int maxAttempts, required String wipe}) async =>
      GuardSettings.fromJson(await _obj('guard_set_attempts', {'password': password, 'max_attempts': maxAttempts, 'wipe': wipe}));
  /// When this account, if hidden, closes by itself (kept in its own encrypted data).
  Future<HiddenClose> getHiddenClose() async => HiddenClose.fromJson(await _obj('get_hidden_close'));
  Future<HiddenClose> setHiddenClose(String policy) async => HiddenClose.fromJson(await _obj('set_hidden_close', {'policy': policy}));
  /// Masks the voice in a WAV recording (base64); returns a 16 kHz mono WAV (base64).
  /// Runs in the core (crates/chat-core/src/voice_mask.rs), works without an account.
  Future<String> maskVoice(String wavBase64) async => '${(await _obj('voice_mask', {'data_base64': wavBase64}))['data_base64']}';
  Future<String> getConnectionState() async => '${await call('get_connection_state')}';

  // --- device linking by QR code ---------------------------------------------
  // New device shows the code:   linkCreate -> show QR -> linkWait (resolves when approved).
  // New device scans a code:     linkClaim(link) -> linkWait.
  // Existing device scans:       linkInspect(link) -> confirm device name -> linkApprove(link).
  // Existing device shows code:  linkOffer -> show QR -> linkOfferWait (device name) -> confirm -> linkApprove().
  Future<String> linkCreate({required String serverUrl, required String deviceName}) async =>
      '${await call('link_create', {'server_url': serverUrl, 'device_name': deviceName})}';
  Future<void> linkClaim({required String link, required String deviceName}) =>
      call('link_claim', {'link': link, 'device_name': deviceName});
  Future<AccountInfo> linkWait() async => AccountInfo.fromJson(await _obj('link_wait'));
  Future<void> linkCancel() => call('link_cancel');
  Future<String> linkOffer() async => '${await call('link_offer')}';
  Future<String> linkOfferWait() async => '${await call('link_offer_wait')}';
  /// Verification code both screens show (after linkClaim / linkOfferWait).
  Future<String?> linkCode() async {
    final v = await call('link_code');
    return v == null ? null : '$v';
  }
  Future<String> linkInspect(String link) async => '${await call('link_inspect', {'link': link})}';
  Future<void> linkApprove({String? link}) => call('link_approve', {'link': ?link});

  /// Checks the account password locally (app lock).
  Future<bool> verifyPassword(String password) async => (await call('verify_password', {'password': password})) == true;

  /// The user confirmed the recovery phrase; the core forgets it.
  Future<void> confirmMnemonicSaved() => call('confirm_mnemonic_saved');

  // --- account ----------------------------------------------------------------
  Future<AccountDetails> getAccountDetails() async => AccountDetails.fromJson(await _obj('get_account_details'));
  Future<void> changePassword({required String oldPassword, required String newPassword}) =>
      call('change_password', {'old_password': oldPassword, 'new_password': newPassword});
  Future<void> deleteAccount(String password, {String? reason, String? comment}) =>
      call('delete_account', {'password': password, 'reason': reason, 'comment': comment});
  Future<List<String>> revealMnemonic(String password) async =>
      ((await call('reveal_mnemonic', {'password': password})) as List).map((e) => '$e').toList();
  Future<PrivacySettings> setPrivacy({String? lastSeen, bool? readReceipts, bool? typingIndicators, MessagesFrom? messagesFrom}) async =>
      PrivacySettings.fromJson(await _obj('set_privacy', {
        'last_seen': ?lastSeen,
        'read_receipts': ?readReceipts,
        'typing_indicators': ?typingIndicators,
        'messages_from': ?messagesFrom?.name,
      }));
  /// Do not disturb (synced to our other devices): its end in ms, 0 = off.
  Future<int> getDnd() async => _dndUntil(await _obj('get_dnd'));
  /// `until`: end (ms), 0 = off, [kDndForever] = until turned off. Returns the stored end.
  Future<int> setDnd(int until) async => _dndUntil(await _obj('set_dnd', {'until': until}));
  /// Call privacy settings (synced to our other devices).
  Future<CallSettings> getCallSettings() async => CallSettings.fromJson(await _obj('get_call_settings'));
  /// Absent fields stay as they are. Returns the stored settings.
  Future<CallSettings> setCallSettings({bool? allowCalls, bool? relayOnly, LowData? lowData, CallsFrom? callsFrom}) async =>
      CallSettings.fromJson(await _obj('set_call_settings', {
        'allow_calls': ?allowCalls,
        'relay_only': ?relayOnly,
        'low_data': ?lowData?.name,
        'calls_from': ?callsFrom?.name,
      }));
  // --- messages between phones nearby (crates/chat-core/src/engine/nearby.rs) -----
  /// This device only (not synced).
  Future<NearbySettings> getNearbySettings() async => NearbySettings.fromJson(await _obj('get_nearby_settings'));
  /// Absent fields stay as they are. A change closes the links that are open.
  Future<NearbySettings> setNearbySettings({bool? enabled, NearbyVisibility? visibility}) async =>
      NearbySettings.fromJson(await _obj('set_nearby_settings', {'enabled': ?enabled, 'visibility': ?visibility?.name}));
  /// A link opened; [outgoing]: we connected to the other phone. False: the core does not take it.
  Future<bool> nearbyLinkOpened(String linkId, {required bool outgoing}) async =>
      (await _obj('nearby_link_opened', {'link_id': linkId, 'outgoing': outgoing}))['accepted'] == true;
  Future<void> nearbyLinkData(String linkId, Uint8List data) => call('nearby_link_data', {'link_id': linkId, 'data': base64Encode(data)});
  Future<void> nearbyLinkClosed(String linkId) => call('nearby_link_closed', {'link_id': linkId});
  Future<List<NearbyPeer>> getNearbyPeers() async => (await _list('get_nearby_peers')).map(NearbyPeer.fromJson).toList();
  /// Auto-answer of this device (not synced).
  Future<AutoAnswerSettings> getAutoAnswer() async => AutoAnswerSettings.fromJson(await _obj('get_auto_answer'));
  /// Needs the account password every time, also to turn it off. Absent fields stay as they
  /// are; [accounts] replaces the whole list. Errors: invalid_password, invalid_input (more than
  /// [AutoAnswerSettings.maxAccounts], our own account, a blocked one), not_found (no identity
  /// key known yet for an account).
  Future<AutoAnswerSettings> setAutoAnswer({
    required String password,
    bool? enabled,
    AutoAnswerWho? who,
    bool? video,
    List<String>? accounts,
  }) async =>
      AutoAnswerSettings.fromJson(await _obj('set_auto_answer', {
        'password': password,
        'enabled': ?enabled,
        'who': ?who?.name,
        'video': ?video,
        'accounts': ?accounts,
      }));
  /// Media retention period (synced to our other devices).
  Future<MediaSettings> getMediaSettings() async => MediaSettings.fromJson(await _obj('get_media_settings'));
  /// Absent fields stay as they are; [rule]: one kind's Wi-Fi and/or mobile data rule.
  Future<MediaSettings> setMediaSettings({bool? highQuality, String? kind, bool? wifi, bool? cellular}) async =>
      MediaSettings.fromJson(await _obj('set_media_settings', {
        'high_quality': ?highQuality,
        if (kind != null) 'auto_download': {kind: {'wifi': ?wifi, 'cellular': ?cellular}},
      }));
  /// Tells the core whether this phone is on mobile data now (for the auto-download rules).
  Future<MediaSettings> setNetworkMetered(bool metered) async => MediaSettings.fromJson(await _obj('set_network_metered', {'metered': metered}));
  Future<MediaRetention> getMediaRetention() async => MediaRetention.fromJson(await _obj('get_media_retention'));
  /// 1, 7, 14 or 30 days (anything else is refused); older media is erased at once.
  Future<MediaRetention> setMediaRetention(int days) async => MediaRetention.fromJson(await _obj('set_media_retention', {'days': days}));
  /// Timer of the chats we start and groups we create (seconds, 0 = off; synced to our other devices).
  Future<int> getDefaultDisappearing() async => _defaultTimer(await _obj('get_default_disappearing'));
  /// One of the offered timers (anything else is refused); existing chats keep their own.
  Future<int> setDefaultDisappearing(int seconds) async => _defaultTimer(await _obj('set_default_disappearing', {'seconds': seconds}));
  /// Chat folders (tabs of the chat list; synced to our other devices).
  Future<ChatFolders> getChatFolders() async => ChatFolders.fromJson(await _obj('get_chat_folders'));
  /// Replaces the whole list, in its order. Too many folders or a bad one are refused.
  Future<ChatFolders> setChatFolders(List<ChatFolder> folders) async =>
      ChatFolders.fromJson(await _obj('set_chat_folders', {'folders': [for (final f in folders) f.toJson()]}));
  /// Notification profiles (synced to our other devices).
  Future<NotificationProfiles> getNotificationProfiles() async => NotificationProfiles.fromJson(await _obj('get_notification_profiles'));
  /// Replaces the whole list, in its order. Too many profiles or a bad one are refused.
  Future<NotificationProfiles> setNotificationProfiles(List<NotificationProfile> profiles) async =>
      NotificationProfiles.fromJson(await _obj('set_notification_profiles', {'profiles': [for (final p in profiles) p.toJson()]}));
  /// Turns a profile on until [until] (ms; kProfileForever = until turned off; -1 = until the end
  /// of its schedule), or every profile off ([profileId] null).
  Future<NotificationProfiles> setNotificationProfileActive(String? profileId, int until) async =>
      NotificationProfiles.fromJson(await _obj('set_notification_profile_active', {'profile_id': profileId, 'until': until}));
  /// Reading a chat without read receipts (this device only).
  Future<void> setReadIncognito(String conversationId, bool on) => call('set_read_incognito', {'conversation_id': conversationId, 'on': on});
  /// Removes stray and too old media files of the core now.
  Future<MediaCheck> runMediaCheck() async => MediaCheck.fromJson(await _obj('run_media_check'));

  /// Room taken on this device, by kind and by chat.
  Future<StorageUsage> storageUsage() async => StorageUsage.fromJson(await _obj('storage_usage'));

  /// Deletes downloaded media from this device; the messages stay and show it as not downloaded.
  /// All the given filters must match; none: everything that can be downloaded again ("clear
  /// cache"). [conversationIds]: an empty list means none. [categories]: photos, videos, voice,
  /// files, other (leftovers). [before]: messages from before this moment (ms), for "older than".
  /// [includePermanent]: also files that cannot be downloaded again (warn the user first).
  /// [dryRun]: only tells what would be freed.
  Future<StorageCleared> storageClear({
    List<String>? conversationIds,
    List<String>? categories,
    int? before,
    bool includePermanent = false,
    bool dryRun = false,
  }) async =>
      StorageCleared.fromJson(await _obj('storage_clear', {
        'conversation_ids': ?conversationIds,
        'categories': ?categories,
        'before': ?before,
        if (includePermanent) 'include_permanent': true,
        if (dryRun) 'dry_run': true,
      }));
  Future<void> setBackupEnabled(bool enabled) => call('set_backup_enabled', {'enabled': enabled});
  Future<void> requestPhoneCode(String phone) => call('request_phone_code', {'phone': phone});
  Future<void> verifyPhone({required String phone, required String code}) => call('verify_phone', {'phone': phone, 'code': code});
  Future<void> removePhone() => call('remove_phone');

  // Confirming the number by a code sent from it (crates/chat-core/src/engine/phone_confirm.rs).
  Future<PhoneConfirmOffer> phoneConfirmAvailable() async => PhoneConfirmOffer.fromJson(await _obj('phone_confirm_available'));
  /// Asks for a code for [phone] (E.164); one asked for before no longer counts. [lang]: the app's
  /// language, for the message the server may answer the code with.
  Future<PhoneConfirmTicket> phoneConfirmStart(String phone, {required String lang}) async =>
      PhoneConfirmTicket.fromJson(await _obj('phone_confirm_start', {'phone': phone, 'lang': lang}));
  Future<PhoneConfirmProgress> phoneConfirmStatus() async => PhoneConfirmProgress.fromJson(await _obj('phone_confirm_status'));
  Future<void> phoneConfirmCancel() => call('phone_confirm_cancel');
  Future<void> setDiscoverable(bool discoverable) => call('set_discoverable', {'discoverable': discoverable});

  /// After how many days without any connection the server deletes the account (0 = never).
  Future<void> setInactiveDeletion(int days) => call('set_inactive_deletion', {'days': days});
  Future<List<DeviceInfo>> listDevices() async => (await _list('list_devices')).map(DeviceInfo.fromJson).toList();
  Future<void> unlinkDevice(int deviceId) => call('unlink_device', {'device_id': deviceId});
  Future<void> renameDevice(String name) => call('rename_device', {'name': name});

  // --- account security (crates/chat-core/src/engine/security.rs) ----------------
  /// Devices added to the account since this one joined (event: device_alerts).
  Future<List<NewDeviceAlert>> deviceAlerts() async => (await _list('device_alerts')).map(NewDeviceAlert.fromJson).toList();
  Future<void> dismissDeviceAlerts() => call('dismiss_device_alerts');

  /// Whether to say that another account confirmed our phone number (event: phone_moved).
  Future<bool> phoneMoved() async => await call('phone_moved') == true;
  Future<void> dismissPhoneMoved() => call('dismiss_phone_moved');
  /// After `login` failed with "approval_required": resolves once another device approved
  /// (errors: "login_denied", "gone" = expired or cancelled).
  Future<AccountInfo> loginWaitApproval() async => AccountInfo.fromJson(await _obj('login_wait_approval'));
  Future<void> loginCancelApproval() => call('login_cancel_approval');
  Future<List<LoginRequestInfo>> listLoginRequests() async => (await _list('list_login_requests')).map(LoginRequestInfo.fromJson).toList();
  Future<void> answerLoginRequest(String id, bool approve) => call('answer_login_request', {'id': id, 'approve': approve});
  Future<void> setLoginApproval(bool enabled) => call('set_login_approval', {'enabled': enabled});
  // Two-step verification (authenticator app): totpSetup gives a new key, which becomes active
  // only once totpEnable confirms it with a code; totpDisable asks for a current code.
  Future<TotpSetup> totpSetup() async => TotpSetup.fromJson(await _obj('totp_setup'));
  Future<void> totpEnable(String code) => call('totp_enable', {'code': code});
  Future<void> totpDisable(String code) => call('totp_disable', {'code': code});
  /// Reports an account to the server and (by default) blocks it. [includeMessages] also sends
  /// the last 20 messages of the conversation with it, for the operator to read.
  Future<Contact> reportSpam(String accountId, {bool block = true, String? reason, String? comment, bool includeMessages = false}) async =>
      Contact.fromJson(await _obj('report_spam', {
        'account_id': accountId,
        'block': block,
        'reason': reason,
        'comment': comment,
        'include_messages': includeMessages,
      }));

  // --- key transparency (crates/chat-core/src/engine/keytrans.rs) -------------------
  Future<KtOverview> ktStatus() async => KtOverview.fromJson(await _obj('kt_status'));
  /// Checks the contact's key against the log now when it was not verified yet.
  Future<KtContactStatus> ktContactStatus(String accountId) async =>
      KtContactStatus.fromJson(await _obj('kt_contact_status', {'account_id': accountId}));
  Future<KtOverview> ktCheckNow() async => KtOverview.fromJson(await _obj('kt_check_now'));
  Future<void> ktDismissAlerts() => call('kt_dismiss_alerts');

  // --- notices from the server operator ----------------------------------------
  Future<NoticeList> listNotices() async => NoticeList.fromJson(await _obj('list_notices'));
  /// Returns the unread count left (0).
  Future<int> markNoticesRead() async {
    final v = await call('mark_notices_read');
    return v is Map && v['unread'] is num ? (v['unread'] as num).toInt() : 0;
  }

  /// Downloads the notice's video and returns the notice with its local path.
  Future<Notice> downloadNoticeMedia(int id) async => Notice.fromJson(await _obj('download_notice_media', {'id': id}));

  Future<void> deleteNotice(int id) => call('delete_notice', {'id': id});

  /// Registers the push token of this device: [provider] "fcm" (FCM registration token) or
  /// "apns_voip" (iOS PushKit token, calls only; an empty token removes it).
  Future<void> setPushToken({required String provider, required String token}) =>
      call('set_push_token', {'provider': provider, 'token': token});

  /// This account's push tag on this phone (pushes carry it as `p`).
  Future<String> pushTag() async => (await call('push_tag')) as String;

  /// When a reminder (a name of [a-z0-9_], at most 32) was last shown, kept in the local database.
  Future<int?> reminderShownAt(String name) async => (await call('reminder_shown_at', {'name': name})) as int?;
  Future<void> markReminderShown(String name) => call('mark_reminder_shown', {'name': name});

  /// A push arrived: connect now (or check the open socket) and fetch what waits.
  Future<void> pushWake() => call('push_wake');

  /// The system says whether the phone has a network; true again while it had one: another took
  /// over (engine/net.rs).
  Future<void> setNetworkAvailable(bool available) => call('set_network_available', {'available': available});

  /// The app went to the background without a call in progress (true) or came back (false):
  /// in the background the core closes its connection and relies on pushes (engine/net.rs).
  Future<void> setBackground(bool background) => call('set_background', {'background': background});

  /// The user is at this device (app in the foreground) or not: the account shows online only
  /// while one of its devices is active (engine/net.rs).
  Future<void> setPresenceActive(bool active) => call('set_presence_active', {'active': active});

  // --- profile ----------------------------------------------------------------
  Future<Profile> getProfile() async => Profile.fromJson(await _obj('get_profile'));

  /// [avatarPath] "" removes the avatar; [avatarDataBase64] sets it from image bytes (camera).
  Future<Profile> setProfile({String? name, String? about, String? avatarPath, String? avatarDataBase64}) async =>
      Profile.fromJson(await _obj('set_profile', {
        'name': ?name,
        'about': ?about,
        'avatar_path': ?avatarPath,
        'avatar_data_base64': ?avatarDataBase64,
      }));

  /// Sets (or removes, with null) the public @username. Errors with "conflict" when taken.
  Future<String?> setUsername(String? username) async {
    final v = await call('set_username', {'username': username});
    return v is String ? v : null;
  }

  // --- contacts ---------------------------------------------------------------
  Future<List<Contact>> listContacts() async => (await _list('list_contacts')).map(Contact.fromJson).toList();
  Future<Contact> getContact(String accountId) async => Contact.fromJson(await _obj('get_contact', {'account_id': accountId}));
  Future<Contact> addContactByNumber(String number, {String? name}) async =>
      Contact.fromJson(await _obj('add_contact_by_number', {'number': number, 'name': ?name}));
  /// Finds an account by 16-digit number or @username (null when there is none).
  Future<FoundAccount?> findAccount(String query) async {
    final v = await call('find_account', {'query': query});
    return v is Map ? FoundAccount.fromJson(Json.from(v)) : null;
  }

  /// Adds a contact by account number or @username.
  Future<Contact> addContactByQuery(String query, {String? name}) async =>
      Contact.fromJson(await _obj('add_contact_by_query', {'query': query, 'name': ?name}));

  /// Blocked contacts.
  Future<List<Contact>> listBlocked() async => (await _list('list_blocked')).map(Contact.fromJson).toList();

  Future<Contact> renameContact(String accountId, String? name) async =>
      Contact.fromJson(await _obj('rename_contact', {'account_id': accountId, 'name': name}));
  Future<Contact> setBlocked(String accountId, bool blocked) async =>
      Contact.fromJson(await _obj('set_blocked', {'account_id': accountId, 'blocked': blocked}));

  /// Imports a .vcf or .csv address book file and matches phone numbers on the server.
  Future<ContactImportResult> importContacts(String path) async =>
      ContactImportResult.fromJson(await _obj('import_contacts', {'path': path}));

  /// Payload of the "add me" QR code: `chatapp://add?n=<number>&s=<server_url>&k=<key fingerprint>`.
  Future<String> getMyContactLink() async => '${await call('get_my_contact_link')}';
  /// Adds a contact from a scanned/pasted link: number link or username link.
  /// Adds the contact of a contact link. [fromCamera]: the code was just read with the camera
  /// (only then is the contact verified, when the key in the code matches); a pasted link or a
  /// code read from a picture is not. Error `key_mismatch`: the key is wrong, nobody was added.
  Future<Contact> addContactFromLink(String link, {bool fromCamera = false}) async =>
      Contact.fromJson(await _obj('add_contact_from_link', {'link': link, 'source': fromCamera ? 'camera' : 'other'}));

  /// Adds the person of a contact card in a message: the core checks the card's key
  /// (`key_mismatch`) and notes who introduced them.
  Future<Contact> addSharedContact(String messageId, String accountId) async =>
      Contact.fromJson(await _obj('add_shared_contact', {'message_id': messageId, 'account_id': accountId}));

  /// Username link / QR (no account number inside); created on first use, null without a username.
  Future<UsernameLink?> getUsernameLink() async {
    final v = await call('get_username_link');
    return v is Map ? UsernameLink.fromJson(Json.from(v)) : null;
  }

  /// New username link; links shared before stop working.
  Future<UsernameLink?> resetUsernameLink() async {
    final v = await call('reset_username_link');
    return v is Map ? UsernameLink.fromJson(Json.from(v)) : null;
  }

  /// Our aliases (extra @names that lead to this account) and the server's limit.
  Future<AliasList> listAliases() async => AliasList.fromJson(await _obj('list_aliases'));

  /// Adds an alias. Errors: "invalid_input", "conflict" (taken), "alias_limit".
  /// [name]: the optional display name of the alias (public, at most 64 characters).
  Future<AliasList> addAlias(String alias, {String? name}) async =>
      AliasList.fromJson(await _obj('add_alias', {'alias': alias, if (name != null && name.isNotEmpty) 'name': name}));

  /// Sets the display name of an alias of ours; null or empty removes it.
  Future<AliasList> setAliasName(String alias, String? name) async =>
      AliasList.fromJson(await _obj('set_alias_name', {'alias': alias, 'name': name == null || name.isEmpty ? null : name}));

  /// Removes an alias; the name stays reserved for this account for 30 days.
  Future<AliasList> removeAlias(String alias) async => AliasList.fromJson(await _obj('remove_alias', {'alias': alias}));

  /// The shareable link / QR payload that leads to this account through [alias].
  Future<UsernameLink> getAliasLink(String alias) async => UsernameLink.fromJson(await _obj('get_alias_link', {'alias': alias}));

  /// The account a username link leads to (without adding it).
  Future<FoundAccount> resolveUsernameLink(String link) async =>
      FoundAccount.fromJson(await _obj('resolve_username_link', {'link': link}));
  Future<SafetyNumber> getSafetyNumber(String accountId) async =>
      SafetyNumber.fromJson(await _obj('get_safety_number', {'account_id': accountId}));
  Future<Contact> setVerified(String accountId, bool verified) async =>
      Contact.fromJson(await _obj('set_verified', {'account_id': accountId, 'verified': verified}));
  Future<void> watchPresence(List<String> accountIds) => call('watch_presence', {'account_ids': accountIds});

  // --- conversations ----------------------------------------------------------
  Future<List<Conversation>> listConversations() async => (await _list('list_conversations')).map(Conversation.fromJson).toList();
  Future<Conversation> getConversation(String id) async => Conversation.fromJson(await _obj('get_conversation', {'conversation_id': id}));

  /// Opens (or creates) the direct conversation with an account.
  Future<Conversation> openDirectConversation(String accountId) async =>
      Conversation.fromJson(await _obj('open_direct_conversation', {'account_id': accountId}));

  /// Opens (or creates) "Note to Self": messages to our own linked devices only.
  Future<Conversation> openNoteToSelf() async => Conversation.fromJson(await _obj('open_note_to_self'));

  /// Accepts a message request, or joins a group we were added to by a stranger.
  Future<Conversation> acceptConversation(String conversationId) async =>
      Conversation.fromJson(await _obj('accept_conversation', {'conversation_id': conversationId}));
  Future<Conversation> setConversationSettings(String conversationId, ConversationSettingsPatch patch) async =>
      Conversation.fromJson(await _obj('set_conversation_settings', {'conversation_id': conversationId, ...patch.toJson()}));
  Future<void> setDraft(String conversationId, String? draft) => call('set_draft', {'conversation_id': conversationId, 'draft': draft});

  /// Deletes the local conversation and its messages (does not leave groups).
  Future<void> deleteConversation(String conversationId) => call('delete_conversation', {'conversation_id': conversationId});
  Future<void> clearConversation(String conversationId) => call('clear_conversation', {'conversation_id': conversationId});

  /// Group admins only: clears the history for every member (the group stays).
  /// Clearing for everyone and wiping require the account password (checked by the core).
  Future<void> clearGroupForEveryone(String conversationId, String password) =>
      call('clear_group_for_everyone', {'conversation_id': conversationId, 'password': password});
  /// Direct chat: deleted on both sides (the peer applies it when online). Group: our messages for everyone.
  /// Confirmed by the app's own question, without the password.
  Future<void> deleteConversationForEveryone(String conversationId) =>
      call('delete_conversation_for_everyone', {'conversation_id': conversationId});
  /// Every conversation, here and for the other side of each one.
  /// Opens the password-locked local database (app start).
  Future<void> unlock(String password) => call('unlock', {'password': password});
  /// Locks the local data with the (checked) account password, or re-locks it with a new one.
  Future<void> protectLocalData(String password) => call('protect_local_data', {'password': password});
  /// Forgotten password: deletes all local data (emits logged_out with "local_reset").
  /// Without a password only while the data is locked; once unlocked the core requires it.
  Future<void> resetLocalData([String? password]) => call('reset_local_data', password == null ? null : {'password': password});
  /// Decrypted bytes of one of our media files (they are encrypted at rest).
  Future<Uint8List> readMedia(String path) async => base64Decode(await call('read_media', {'path': path}) as String);
  /// Writes a decrypted copy of one of our media files to [dest].
  Future<void> exportMedia(String path, String dest) => call('export_media', {'path': path, 'dest': dest});
  Future<void> wipeAllConversations(String password) => call('wipe_all_conversations', {'password': password});
  /// Temporary mode: conversations live in memory only and are gone after a restart.
  Future<bool> getTemporaryMode() async => await call('get_temporary_mode', null) == true;
  Future<void> setTemporaryMode(bool enabled) => call('set_temporary_mode', {'enabled': enabled});

  // --- bots (not end-to-end encrypted; see BotInfo) ---------------------------
  Future<BotInfo> botFind(String username) async => BotInfo.fromJson(await _obj('bot_find', {'username': username}));
  Future<Conversation> botOpen(String botId) async => Conversation.fromJson(await _obj('bot_open', {'bot_id': botId}));
  Future<Conversation> botStart(String botId) async => Conversation.fromJson(await _obj('bot_start', {'bot_id': botId}));
  Future<Conversation> botStop(String botId) async => Conversation.fromJson(await _obj('bot_stop', {'bot_id': botId}));
  Future<void> botPress(String messageId, String data) => call('bot_press', {'message_id': messageId, 'data': data});

  /// Sends a poll (features/polls): a question with 2-12 options, in a direct chat or a group.
  Future<Message> pollSend(String conversationId, String question, List<String> options, {bool multi = false, String? replyTo, bool silent = false}) async =>
      Message.fromJson(await _obj('poll_send', {'conversation_id': conversationId, 'question': question, 'options': options, 'multi': multi, 'reply_to': replyTo, if (silent) 'silent': true}));

  /// Our vote on a poll (replaces the earlier one, on every device); [] withdraws it.
  Future<Message> pollVote(String messageId, List<String> options) async =>
      Message.fromJson(await _obj('poll_vote', {'message_id': messageId, 'options': options}));

  /// Closes a poll of ours.
  Future<Message> pollClose(String messageId) async => Message.fromJson(await _obj('poll_close', {'message_id': messageId}));

  /// Starts sharing this device's position live with a chat for [durationSecs] (900, 3600 or
  /// 28800); see features/conversation/live_location.dart.
  Future<Message> liveLocationStart(String conversationId, double lat, double lng, {double? accuracy, required int durationSecs, bool silent = false}) async =>
      Message.fromJson(await _obj('live_location_start',
          {'conversation_id': conversationId, 'lat': lat, 'lng': lng, 'accuracy': accuracy, 'duration_secs': durationSecs, if (silent) 'silent': true}));

  /// This device's position for a live location it started; false: throttled by the core.
  Future<bool> liveLocationUpdate(String messageId, double lat, double lng, {double? accuracy}) async =>
      (await call('live_location_update', {'message_id': messageId, 'lat': lat, 'lng': lng, 'accuracy': accuracy})) == true;

  /// Stops one of our live locations (from any of our devices).
  Future<Message> liveLocationStop(String messageId, {bool keepLast = false}) async =>
      Message.fromJson(await _obj('live_location_stop', {'message_id': messageId, 'keep_last': keepLast}));

  /// Our live locations still running (on any of our devices).
  Future<List<ActiveLiveLocation>> liveLocationsActive() async =>
      (await _list('live_locations_active')).map(ActiveLiveLocation.fromJson).toList();

  /// What our server says about its map tiles.
  Future<MapInfo> mapInfo() async => MapInfo.fromJson(await _obj('map_info'));

  /// One map tile (PNG) through our server, anonymously.
  Future<Uint8List> mapTile(int z, int x, int y) async => base64Decode('${await call('map_tile', {'z': z, 'x': x, 'y': y})}');

  /// A new group with the same members and rules; [name] defaults to the same name.
  Future<Conversation> cloneGroup(String conversationId, {String? name}) async =>
      Conversation.fromJson(await _obj('clone_group', {'conversation_id': conversationId, 'name': name}));

  /// Answers a structured request we received (features/prompts). Final.
  Future<Message> promptAnswer(String messageId, List<String> options, String? text) async =>
      Message.fromJson(await _obj('prompt_answer', {'message_id': messageId, 'options': options, 'text': text}));
  Future<List<OwnedBot>> botsList() async => (await _list('bots_list')).map(OwnedBot.fromJson).toList();

  /// The new bot with its token (shown once).
  Future<OwnedBot> botCreate({required String username, required String name, String about = ''}) async {
    final j = await _obj('bot_create', {'username': username, 'name': name, 'about': about});
    return OwnedBot.fromJson(Json.from(j['bot'] as Map)).withToken(j['token'] as String?);
  }

  Future<String> botResetToken(String botId) async => (await call('bot_reset_token', {'bot_id': botId})) as String;
  Future<void> botDelete(String botId) => call('bot_delete', {'bot_id': botId});
  Future<List<BotSubscriber>> botSubscribers(String botId) async =>
      (await _list('bot_subscribers', {'bot_id': botId})).map(BotSubscriber.fromJson).toList();
  Future<void> botSendTest(String botId, String chatId, String text) => call('bot_send_test', {'bot_id': botId, 'chat_id': chatId, 'text': text});

  // --- messages ---------------------------------------------------------------
  /// Newest first when [before] is omitted; returns up to [limit] messages older than [before].
  /// [sessionId]: only that session's messages (features/sessions).
  Future<List<Message>> getMessages(String conversationId, {int? before, int? limit, String? sessionId}) async =>
      (await _list('get_messages', {'conversation_id': conversationId, 'before': ?before, 'limit': ?limit, 'session_id': ?sessionId}))
          .map(Message.fromJson)
          .toList();
  Future<Message> sendMessage({
    required String conversationId,
    String? text,
    String? replyTo,
    List<OutgoingAttachment>? attachments,
    Location? location,
    List<String>? contactIds,
    List<Mention>? mentions,
    // The mention of everyone in the text: group admins only, and not too often.
    EveryoneMention? everyone,
    bool viewOnce = false,
    // View-once only: seconds it stays visible once opened (kVisibleForChoices).
    int? visibleFor,
    // "I want to talk to a human" (a peer's virtual assistant answers this chat).
    bool wantsHuman = false,
    // Without sound: the recipients are notified, but their devices make no sound.
    bool silent = false,
  }) async =>
      Message.fromJson(await _obj('send_message', {
        'conversation_id': conversationId,
        'text': ?text,
        'reply_to': ?replyTo,
        if (attachments != null && attachments.isNotEmpty) 'attachments': attachments.map((a) => a.toJson()).toList(),
        'location': ?location?.toJson(),
        if (contactIds != null && contactIds.isNotEmpty) 'contact_ids': contactIds,
        if (mentions != null && mentions.isNotEmpty) 'mentions': mentions.map((m) => m.toJson()).toList(),
        'everyone': ?everyone?.toJson(),
        if (viewOnce) 'view_once': true,
        if (visibleFor != null && visibleFor > 0) 'visible_for': visibleFor,
        if (wantsHuman) 'wants_human': true,
        if (silent) 'silent': true,
      }));

  /// Schedules a message to be sent from this device at [sendAt] (ms); kept encrypted here
  /// until then (crates/chat-core/src/engine/scheduled.rs).
  Future<ScheduledMessage> scheduleMessage(
    String conversationId, {
    required int sendAt,
    String? text,
    String? replyTo,
    List<OutgoingAttachment>? attachments,
    List<Mention>? mentions,
    // The mention of everyone in the text: group admins only, and not too often.
    EveryoneMention? everyone,
    // Without sound for the recipients when it goes.
    bool silent = false,
  }) async =>
      ScheduledMessage.fromJson(await _obj('schedule_message', {
        'conversation_id': conversationId,
        'send_at': sendAt,
        'text': ?text,
        'reply_to': ?replyTo,
        if (attachments != null && attachments.isNotEmpty) 'attachments': attachments.map((a) => a.toJson()).toList(),
        if (mentions != null && mentions.isNotEmpty) 'mentions': mentions.map((m) => m.toJson()).toList(),
        'everyone': ?everyone?.toJson(),
        if (silent) 'silent': true,
      }));
  Future<List<ScheduledMessage>> listScheduledMessages(String conversationId) async =>
      (await _list('list_scheduled_messages', {'conversation_id': conversationId})).map(ScheduledMessage.fromJson).toList();

  /// Changes the time and/or the text; what is null stays.
  Future<ScheduledMessage> updateScheduledMessage(String id, {int? sendAt, String? text}) async =>
      ScheduledMessage.fromJson(await _obj('update_scheduled_message', {'id': id, 'send_at': ?sendAt, 'text': ?text}));
  Future<Message> sendScheduledNow(String id) async => Message.fromJson(await _obj('send_scheduled_now', {'id': id}));
  Future<void> deleteScheduledMessage(String id) => call('delete_scheduled_message', {'id': id});

  // Stories (crates/chat-core/src/engine/stories.rs).
  Future<Stories> storiesFeed() async => Stories.fromJson(await _obj('stories_feed'));
  /// [kind]: "photo" (with [photoPath]), "video" (with [video]: the file, its picture size and a
  /// still frame) or "text". [background]: "#rrggbb". When it completes the core has its own copy of
  /// the photo or video, without its metadata. [publicFor]: for every user of the
  /// server, for that many seconds ([Stories.publicDurations]); null: for our contacts, a day.
  Future<Story> storyPost({required String kind, String? text, String? background, String? link, String? photoPath, ({String path, int? width, int? height, String? thumbnail})? video, int? publicFor}) async =>
      Story.fromJson(await _obj('story_post', {
        'kind': kind,
        'text': ?text,
        'background': ?background,
        'link': ?link,
        if (photoPath != null) 'photo': {'path': photoPath},
        if (video != null) 'video': {'path': video.path, 'width': ?video.width, 'height': ?video.height, 'thumbnail': ?video.thumbnail},
        if (publicFor != null) ...{'audience': 'everyone', 'duration_seconds': publicFor},
      }));
  /// Sends again one of ours that failed.
  Future<Story> storyRetry(String storyId) async => Story.fromJson(await _obj('story_retry', {'story_id': storyId}));
  Future<void> storyDelete(String storyId) => call('story_delete', {'story_id': storyId});
  Future<Story> storyDownload(String storyId) async => Story.fromJson(await _obj('story_download', {'story_id': storyId}));
  Future<void> storyMarkSeen(String storyId) => call('story_mark_seen', {'story_id': storyId});
  Future<Story> storyLike(String storyId, bool liked) async => Story.fromJson(await _obj('story_like', {'story_id': storyId, 'liked': liked}));
  /// The private message that was sent.
  Future<Message> storyReply(String storyId, String text) async => Message.fromJson(await _obj('story_reply', {'story_id': storyId, 'text': text}));
  Future<StoryViewers> storyViewers(String storyId) async => StoryViewers.fromJson(await _obj('story_viewers', {'story_id': storyId}));

  /// Opens incoming view-once media (once): marks it opened everywhere and returns the
  /// attachment with its local path. Call [viewOnceDone] when the viewer closes.
  Future<Attachment> openViewOnce(String messageId) async =>
      Attachment.fromJson(await _obj('open_view_once', {'message_id': messageId}));
  /// The view-once viewer closed: the core securely deletes the media (or the text).
  Future<void> viewOnceDone(String messageId) => call('view_once_done', {'message_id': messageId});
  /// Opens an incoming view-once text (once): marks it opened everywhere and returns the text.
  /// Call [viewOnceDone] when the viewer closes.
  Future<ViewOnceText> openViewOnceText(String messageId) async =>
      ViewOnceText.fromJson(await _obj('open_view_once_text', {'message_id': messageId}));
  /// A screenshot ("screenshot") or a screen recording ("recording") was seen while this chat
  /// was on screen ([viewOnce]: a view-once message was open). Returns whether the chat was told
  /// (crates/chat-core/src/engine/screen_capture.rs decides).
  Future<bool> reportScreenCapture(String conversationId, String kind, {bool viewOnce = false}) async =>
      (await call('report_screen_capture', {'conversation_id': conversationId, 'kind': kind, 'view_once': viewOnce})) == true;
  Future<Message> editMessage(String messageId, String text, {List<Mention> mentions = const [], EveryoneMention? everyone}) async => Message.fromJson(
      await _obj('edit_message', {'message_id': messageId, 'text': text, 'mentions': mentions.map((m) => m.toJson()).toList(), 'everyone': ?everyone?.toJson()}));
  /// Every version of an edited message, oldest first (empty if it was never edited).
  Future<List<EditVersion>> getEditHistory(String messageId) async =>
      (await _list('get_edit_history', {'message_id': messageId})).map(EditVersion.fromJson).toList();
  // Pinned and starred messages (this device only).
  /// [seconds]: 86400, 604800 or 2592000; null unpins.
  Future<Message> pinMessage(String messageId, int? seconds) async =>
      Message.fromJson(await _obj('pin_message', {'message_id': messageId, 'seconds': seconds}));
  Future<Message> starMessage(String messageId, bool starred) async =>
      Message.fromJson(await _obj('star_message', {'message_id': messageId, 'starred': starred}));
  /// Uncovers the photos and videos of a message sent behind a spoiler, on this phone.
  Future<Message> revealSpoiler(String messageId) async =>
      Message.fromJson(await _obj('reveal_spoiler', {'message_id': messageId}));
  Future<List<Message>> pinnedMessages(String conversationId) async =>
      (await _list('pinned_messages', {'conversation_id': conversationId})).map(Message.fromJson).toList();
  Future<List<Message>> starredMessages() async => (await _list('starred_messages')).map(Message.fromJson).toList();
  Future<void> deleteMessage(String messageId, {required bool forEveryone}) =>
      call('delete_message', {'message_id': messageId, 'for_everyone': forEveryone});
  Future<Message> react(String messageId, String? emoji) async =>
      Message.fromJson(await _obj('react', {'message_id': messageId, 'emoji': emoji}));
  Future<void> forwardMessages(List<String> messageIds, List<String> conversationIds, {bool silent = false}) =>
      call('forward_messages', {'message_ids': messageIds, 'conversation_ids': conversationIds, if (silent) 'silent': true});
  /// Marks the messages read (with the usual receipts) and takes back "marked as unread". Works
  /// from the list too: the chat need not be open.
  Future<void> markRead(String conversationId) => call('mark_read', {'conversation_id': conversationId});

  /// Shows the chat as unread ([Conversation.markedUnread]) on all our devices until it is opened
  /// or marked read. Private: messages, counts and receipts stay as they are.
  Future<void> markUnread(String conversationId) => call('mark_unread', {'conversation_id': conversationId});
  Future<void> sendTyping(String conversationId, bool typing) =>
      call('send_typing', {'conversation_id': conversationId, 'typing': typing});
  Future<Message> retryMessage(String messageId) async => Message.fromJson(await _obj('retry_message', {'message_id': messageId}));
  Future<MessageInfo> getMessageInfo(String messageId) async =>
      MessageInfo.fromJson(await _obj('get_message_info', {'message_id': messageId}));
  Future<void> downloadAttachment(String messageId, String attachmentId) =>
      call('download_attachment', {'message_id': messageId, 'attachment_id': attachmentId});

  /// Asks our other devices for an attachment this device cannot download (gone from the
  /// server, or older than this device); progress shows on the attachment (`backfill`).
  Future<void> requestAttachmentFromDevices(String messageId, String attachmentId) =>
      call('request_attachment_from_devices', {'message_id': messageId, 'attachment_id': attachmentId});

  /// Keeps a frame taken on this device ([thumbnail], a data: URL) for a video that has none
  /// (services/video_frame.dart); the updated message follows as an event.
  Future<void> setAttachmentThumbnail(String messageId, String attachmentId, String thumbnail) =>
      call('set_attachment_thumbnail', {'message_id': messageId, 'attachment_id': attachmentId, 'thumbnail': thumbnail});

  // --- local backups (engine/backup.rs) -----------------------------------------
  Future<LocalBackupSettings> localBackupSettings() async => LocalBackupSettings.fromJson(await _obj('local_backup_settings'));
  /// [folder] / [platformFolder]: "" forgets it.
  Future<LocalBackupSettings> localBackupSetSettings({
    String? folder,
    String? schedule,
    int? keep,
    bool? includeMedia,
    bool? purgeOnEmergency,
    String? platformFolder,
  }) async =>
      LocalBackupSettings.fromJson(await _obj('local_backup_set_settings', {
        'folder': ?folder,
        'schedule': ?schedule,
        'keep': ?keep,
        'include_media': ?includeMedia,
        'purge_on_emergency': ?purgeOnEmergency,
        'platform_folder': ?platformFolder,
      }));
  Future<LocalBackupResult> localBackupRun() async => LocalBackupResult.fromJson(await _obj('local_backup_run'));
  /// When a backup file was made (ms); throws "backup_wrong_account" / "not_a_backup".
  Future<int> localBackupInspect(String path) async => _intOf((await _obj('local_backup_inspect', {'path': path}))['created_at']);
  /// Checks the whole file, then restores it; returns (messages, media) restored.
  Future<(int, int)> localBackupRestore(String path) async {
    final r = await _obj('local_backup_restore', {'path': path});
    return (_intOf(r['messages']), _intOf(r['media']));
  }

  static int _intOf(Object? v) => v is num ? v.toInt() : 0;

  /// Copies a decrypted attachment to a user chosen path.
  Future<void> saveAttachment(String messageId, String attachmentId, String destPath) =>
      call('save_attachment', {'message_id': messageId, 'attachment_id': attachmentId, 'dest_path': destPath});

  /// Writes a conversation to [destPath]: [text] (the transcript, util/chat_export.dart) as it
  /// is, or with [archive] a ZIP holding the transcript ([textName]) and [media] in a "media"
  /// folder. The file is not encrypted: only on the user's explicit request. Returns how many
  /// media files were left out (not on this device, erased, view-once, deleted, expired).
  Future<int> exportConversation({
    required String conversationId,
    required String destPath,
    required String text,
    bool archive = false,
    String? textName,
    List<Map<String, dynamic>> media = const [],
  }) async {
    final r = await _obj('export_conversation', {
      'conversation_id': conversationId,
      'dest_path': destPath,
      'text': text,
      'archive': archive,
      'text_name': ?textName,
      'media': media,
    });
    return (r['media_skipped'] as num?)?.toInt() ?? 0;
  }
  Future<List<Message>> searchMessages(String query, {String? conversationId, int? limit}) async =>
      (await _list('search_messages', {'query': query, 'conversation_id': ?conversationId, 'limit': ?limit}))
          .map(Message.fromJson)
          .toList();

  /// Media gallery of a conversation. [kind] is "media" or "files".
  Future<List<Message>> listMedia(String conversationId, String kind, {int? limit}) async =>
      (await _list('list_media', {'conversation_id': conversationId, 'kind': kind, 'limit': ?limit}))
          .map(Message.fromJson)
          .toList();

  // --- sessions in direct conversations (features/sessions) ----------------------
  /// Turns sessions on or off for a direct conversation. The first time, the messages so far
  /// become the "Earlier conversation" session; nothing is ever deleted.
  Future<Conversation> sessionsSetEnabled(String conversationId, bool enabled) async =>
      Conversation.fromJson(await _obj('sessions_set_enabled', {'conversation_id': conversationId, 'enabled': enabled}));

  /// Sessions with messages plus the current one, pinned first, then the most recent. [query]
  /// keeps those whose title or a message contains it.
  Future<List<Session>> sessionsList(String conversationId, {String? query}) async {
    final q = query?.trim();
    return (await _list('sessions_list', {'conversation_id': conversationId, if (q != null && q.isNotEmpty) 'query': q}))
        .map(Session.fromJson)
        .toList();
  }

  /// A new empty session becomes the current one (nothing changes when it already is empty).
  Future<Conversation> sessionNew(String conversationId) async =>
      Conversation.fromJson(await _obj('session_new', {'conversation_id': conversationId}));

  /// Makes [sessionId] the current session.
  Future<Conversation> sessionOpen(String conversationId, String sessionId) async =>
      Conversation.fromJson(await _obj('session_open', {'conversation_id': conversationId, 'session_id': sessionId}));

  /// [title]: 1-80 characters after trimming; a title typed by the user is never replaced by the agent's.
  Future<Session> sessionRename(String sessionId, String title) async =>
      Session.fromJson(await _obj('session_rename', {'session_id': sessionId, 'title': title}));

  Future<Session> sessionPin(String sessionId, bool pinned) async =>
      Session.fromJson(await _obj('session_pin', {'session_id': sessionId, 'pinned': pinned}));

  /// Deletes a session and its messages on our devices (the other side keeps its copy). The
  /// conversation comes back with its current session, a new one when the deleted was current.
  Future<Conversation> sessionDelete(String sessionId) async =>
      Conversation.fromJson(await _obj('session_delete', {'session_id': sessionId}));

  // --- AI agents ------------------------------------------------------------------
  /// Asks the agent at the other end of a direct conversation to stop what it is doing (with
  /// the current session when sessions are on). Not stored, not shown.
  Future<void> agentStop(String conversationId) => call('agent_stop', {'conversation_id': conversationId});

  // --- groups -----------------------------------------------------------------
  /// The group for a call with exactly these people (found, or created with [name]).
  Future<Conversation> groupForCall({required List<String> accountIds, required String name}) async =>
      Conversation.fromJson(await _obj('group_for_call', {'account_ids': accountIds, 'name': name}));
  Future<Conversation> createGroup({
    required String name,
    String? description,
    required List<String> memberAccountIds,
    String? avatarPath,
    GroupSettings? settings,
  }) async =>
      Conversation.fromJson(await _obj('create_group', {
        'name': name,
        'description': ?description,
        'member_account_ids': memberAccountIds,
        'avatar_path': ?avatarPath,
        'settings': ?settings?.toJson(),
      }));
  // --- scheduled conferences (crates/chat-core/src/engine/conferences.rs) -------
  /// Creates a conference: a group made for it, with its invite link on. [startsAt]: UTC ms;
  /// [recording]: "none" | "creator" | "all".
  Future<Conference> createConference({
    required String title,
    required int startsAt,
    required int durationMin,
    String recording = 'none',
  }) async =>
      Conference.fromJson(await _obj('create_conference', {
        'title': title,
        'starts_at': startsAt,
        'duration_min': durationMin,
        'recording': recording,
      }));
  /// Our conferences, soonest first.
  Future<List<Conference>> listConferences() async => (await _list('list_conferences')).map(Conference.fromJson).toList();
  /// The conference of a group conversation, null when it is an ordinary group.
  Future<Conference?> getConference(String conversationId) async {
    final r = await call('get_conference', {'conversation_id': conversationId});
    return r is Map ? Conference.fromJson(Json.from(r)) : null;
  }
  /// Admins only.
  Future<Conference> cancelConference(String conversationId) async =>
      Conference.fromJson(await _obj('cancel_conference', {'conversation_id': conversationId}));

  // Call links (crates/chat-core/src/engine/call_links.rs).
  /// Creates the call link's group (only us in it) and its link. [expiresAt]: UTC ms, null: none.
  Future<CallLink> createCallLink({required String name, bool approval = true, int? expiresAt}) async =>
      CallLink.fromJson(await _obj('create_call_link', {'name': name, 'approval': approval, 'expires_at': expiresAt}));
  /// The call links we are in, newest first.
  Future<List<CallLink>> listCallLinks() async => (await _list('list_call_links')).map(CallLink.fromJson).toList();
  Future<CallLink?> getCallLink(String conversationId) async {
    final r = await call('get_call_link', {'conversation_id': conversationId});
    return r is Map ? CallLink.fromJson(Json.from(r)) : null;
  }
  /// Admins: rename, approval, expiry ([clearExpiry]: it stops expiring).
  Future<CallLink> updateCallLink(String conversationId, {String? name, bool? approval, int? expiresAt, bool clearExpiry = false}) async =>
      CallLink.fromJson(await _obj('update_call_link', {
        'conversation_id': conversationId,
        'name': ?name,
        'approval': ?approval,
        'expires_at': ?expiresAt,
        'clear_expiry': clearExpiry,
      }));
  /// Admins: a new link (the old one stops working; whoever we turned away may ask again).
  Future<CallLink> resetCallLink(String conversationId) async => CallLink.fromJson(await _obj('reset_call_link', {'conversation_id': conversationId}));
  /// Admins: false revokes the link, true makes a new one.
  Future<CallLink> setCallLinkOn(String conversationId, bool on) async =>
      CallLink.fromJson(await _obj('set_call_link_on', {'conversation_id': conversationId, 'on': on}));
  /// Leaves it (an admin also ends the link for everyone).
  Future<void> deleteCallLink(String conversationId) => call('delete_call_link', {'conversation_id': conversationId});

  // Group invite links.
  Future<GroupInfo> setGroupInvite(String conversationId, {required bool enabled, bool? approval, bool reset = false}) async =>
      GroupInfo.fromJson(await _obj('set_group_invite', {
        'conversation_id': conversationId,
        'enabled': enabled,
        'approval': ?approval,
        'reset': reset,
      }));
  /// Makes the group public under [name] (anyone finds it by that name and joins with its
  /// invite link), or private again with null: the name is released, the link stays. Admins.
  Future<GroupInfo> setGroupPublic(String conversationId, String? name) async =>
      GroupInfo.fromJson(await _obj('set_group_public', {'conversation_id': conversationId, 'name': name}));
  Future<InvitePreview> previewGroupInvite(String link) async => InvitePreview.fromJson(await _obj('preview_group_invite', {'link': link}));
  Future<JoinResult> joinGroupByLink(String link) async => JoinResult.fromJson(await _obj('join_group_by_link', {'link': link}));
  Future<void> cancelJoinRequest(String groupId) => call('cancel_join_request', {'group_id': groupId});
  Future<List<JoinRequest>> groupJoinRequests(String conversationId) async =>
      (await _list('group_join_requests', {'conversation_id': conversationId})).map(JoinRequest.fromJson).toList();
  Future<GroupInfo> approveJoinRequest(String conversationId, String accountId) async =>
      GroupInfo.fromJson(await _obj('approve_join_request', {'conversation_id': conversationId, 'account_id': accountId}));
  Future<GroupInfo> rejectJoinRequest(String conversationId, String accountId) async =>
      GroupInfo.fromJson(await _obj('reject_join_request', {'conversation_id': conversationId, 'account_id': accountId}));

  /// Admins: accounts that can't rejoin by link (removed by an admin, or request rejected).
  Future<List<GroupBan>> groupBans(String conversationId) async =>
      (await _list('group_bans', {'conversation_id': conversationId})).map(GroupBan.fromJson).toList();
  Future<GroupInfo> unbanGroupMember(String conversationId, String accountId) async =>
      GroupInfo.fromJson(await _obj('unban_group_member', {'conversation_id': conversationId, 'account_id': accountId}));

  Future<GroupInfo> getGroupInfo(String conversationId) async =>
      GroupInfo.fromJson(await _obj('get_group_info', {'conversation_id': conversationId}));

  /// [avatarPath] "" removes the avatar.
  Future<GroupInfo> updateGroup(
    String conversationId, {
    String? name,
    String? description,
    String? avatarPath,
    GroupSettings? settings,
  }) async =>
      GroupInfo.fromJson(await _obj('update_group', {
        'conversation_id': conversationId,
        'name': ?name,
        'description': ?description,
        'avatar_path': ?avatarPath,
        'settings': ?settings?.toJson(),
      }));
  Future<GroupInfo> addGroupMembers(String conversationId, List<String> accountIds) async =>
      GroupInfo.fromJson(await _obj('add_group_members', {'conversation_id': conversationId, 'account_ids': accountIds}));
  /// [deleteMessages]: also delete everything the member sent to the group, for everyone.
  Future<GroupInfo> removeGroupMember(String conversationId, String accountId, {bool deleteMessages = false}) async =>
      GroupInfo.fromJson(await _obj('remove_group_member',
          {'conversation_id': conversationId, 'account_id': accountId, 'delete_messages': deleteMessages}));

  /// A member's label ("🎤 Host"); null or empty removes it. Our own, or anyone's as an admin.
  Future<GroupInfo> setMemberLabel(String conversationId, String accountId, String? label) async =>
      GroupInfo.fromJson(await _obj('set_member_label', {'conversation_id': conversationId, 'account_id': accountId, 'label': label}));
  Future<GroupInfo> setLabelsAdminsOnly(String conversationId, bool adminsOnly) async =>
      GroupInfo.fromJson(await _obj('set_labels_admins_only', {'conversation_id': conversationId, 'admins_only': adminsOnly}));

  /// Ends the group for good (admins).
  Future<GroupInfo> endGroup(String conversationId) async =>
      GroupInfo.fromJson(await _obj('end_group', {'conversation_id': conversationId}));

  /// Leaves an ended group and deletes its chat.
  Future<void> deleteEndedGroup(String conversationId) => call('delete_ended_group', {'conversation_id': conversationId});
  Future<GroupInfo> setGroupAdmin(String conversationId, String accountId, bool admin) async =>
      GroupInfo.fromJson(await _obj('set_group_admin', {'conversation_id': conversationId, 'account_id': accountId, 'admin': admin}));
  Future<void> leaveGroup(String conversationId) => call('leave_group', {'conversation_id': conversationId});
}
