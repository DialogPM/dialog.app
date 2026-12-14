// Data types shared with the Rust core. They mirror app/src/lib/types.ts (and the serde structs
// of chat-core) 1:1; JSON field names are snake_case. Timestamps are milliseconds since the epoch.

typedef Json = Map<String, dynamic>;

String? _str(Object? v) => v?.toString();
int _int(Object? v, [int fallback = 0]) => v is num ? v.toInt() : (v is String ? int.tryParse(v) ?? fallback : fallback);
int? _intOrNull(Object? v) => v is num ? v.toInt() : (v is String ? int.tryParse(v) : null);
double _double(Object? v) => v is num ? v.toDouble() : (v is String ? double.tryParse(v) ?? 0 : 0);
bool _bool(Object? v) => v == true;
List<T> _list<T>(Object? v, T Function(Json) f) =>
    v is List ? v.whereType<Map>().map((e) => f(Json.from(e))).toList() : <T>[];
List<String> _strings(Object? v) => v is List ? v.map((e) => e.toString()).toList() : <String>[];
Json? _map(Object? v) => v is Map ? Json.from(v) : null;

/// An alias name (`via_alias`): only a non-empty string counts; an older core leaves it out.
String? _alias(Object? v) => v is String && v.trim().isNotEmpty ? v.trim() : null;

/// The operator's badge label (`official`): only a non-empty string counts. The core sends it
/// only after checking the operator's signature; an older core leaves the field out.
String? _official(Object? v) {
  final s = v is String ? v.trim() : null;
  return s == null || s.isEmpty ? null : s;
}

class ServerInfo {
  final String url;
  final String name;
  final String version;
  final bool registrationEnabled;
  final bool phoneVerificationEnabled;
  final int maxAttachmentBytes;
  final int maxDevices;

  /// Newest version of this app the server announces ("1.2.3"), null when none.
  final String? clientLatest;

  /// Versions older than this must update before the app can be used.
  final String? clientMin;

  const ServerInfo({
    required this.url,
    required this.name,
    required this.version,
    required this.registrationEnabled,
    required this.phoneVerificationEnabled,
    required this.maxAttachmentBytes,
    required this.maxDevices,
    this.clientLatest,
    this.clientMin,
  });

  factory ServerInfo.fromJson(Json j) => ServerInfo(
        url: _str(j['url']) ?? '',
        name: _str(j['name']) ?? '',
        version: _str(j['version']) ?? '',
        registrationEnabled: _bool(j['registration_enabled']),
        phoneVerificationEnabled: _bool(j['phone_verification_enabled']),
        maxAttachmentBytes: _int(j['max_attachment_bytes']),
        maxDevices: _int(j['max_devices']),
        clientLatest: _str(j['client_latest']),
        clientMin: _str(j['client_min']),
      );
}

class AccountInfo {
  final String accountId;

  /// 16-digit account number, without spaces.
  final String number;
  final int deviceId;
  final String serverUrl;

  const AccountInfo({required this.accountId, required this.number, required this.deviceId, required this.serverUrl});

  factory AccountInfo.fromJson(Json j) => AccountInfo(
        accountId: _str(j['account_id']) ?? '',
        number: _str(j['number']) ?? '',
        deviceId: _int(j['device_id']),
        serverUrl: _str(j['server_url']) ?? '',
      );
}

class AppState {
  /// "no_account" | "ready" | "locked" (local data waits for the account password)
  final String status;
  final AccountInfo? account;
  final String defaultServerUrl;

  /// Recovery phrase of a just-created account not yet confirmed by the user.
  final List<String>? pendingMnemonic;

  /// The account has a seed passphrase ("25th word"): recovery needs it besides the words.
  final bool seedPassphrase;

  /// The local database is locked with the account password.
  final bool localProtected;

  /// "Remember the password on this phone" is on: the data opens at startup without it.
  final bool autoUnlock;

  /// The key saved for it is still the file of an older version, in clear: the phone's secret
  /// store has not taken it over yet.
  final bool autoUnlockPlain;

  const AppState({required this.status, this.account, required this.defaultServerUrl, this.pendingMnemonic, this.seedPassphrase = false, this.localProtected = false, this.autoUnlock = false, this.autoUnlockPlain = false});

  bool get ready => status == 'ready';

  factory AppState.fromJson(Json j) => AppState(
        status: _str(j['status']) ?? 'no_account',
        account: _map(j['account']) == null ? null : AccountInfo.fromJson(_map(j['account'])!),
        defaultServerUrl: _str(j['default_server_url']) ?? '',
        pendingMnemonic: j['pending_mnemonic'] is List ? _strings(j['pending_mnemonic']) : null,
        seedPassphrase: _bool(j['seed_passphrase']),
        localProtected: _bool(j['local_protected']),
        autoUnlock: _bool(j['auto_unlock']),
        autoUnlockPlain: _bool(j['auto_unlock_plain']),
      );
}

class RegisterResult {
  final AccountInfo account;

  /// 24 BIP39 words. Shown to the user exactly once.
  final List<String> mnemonic;

  /// A seed passphrase was set; it is not part of the words shown.
  final bool seedPassphrase;

  const RegisterResult({required this.account, required this.mnemonic, this.seedPassphrase = false});

  factory RegisterResult.fromJson(Json j) => RegisterResult(
        account: AccountInfo.fromJson(_map(j['account']) ?? {}),
        mnemonic: _strings(j['mnemonic']),
        seedPassphrase: _bool(j['seed_passphrase']),
      );
}

/// "connecting" | "online" | "offline"
typedef ConnectionState = String;

class Profile {
  final String name;
  final String about;
  final String? avatarPath;

  /// Our own official badge (set by the server operator), null for ordinary accounts.
  final String? official;

  const Profile({required this.name, required this.about, this.avatarPath, this.official});

  factory Profile.fromJson(Json j) => Profile(
        name: _str(j['name']) ?? '',
        about: _str(j['about']) ?? '',
        avatarPath: _str(j['avatar_path']),
        official: _official(j['official']),
      );
}

class Contact {
  final String accountId;
  final String number;
  final String? profileName;
  final String? localName;

  /// Best name to show: local_name ?? profile_name ?? formatted number.
  final String displayName;
  final String? about;
  final String? avatarPath;
  final String? phone;
  final bool blocked;
  final bool verified;

  /// Badge label of an account the server operator marked as official (signature checked by
  /// the core), null otherwise. Not the same as [verified] (safety number compared by the user).
  final String? official;

  /// The alias of ours through which this person found us (without "@"); null when they
  /// reached us any other way.
  final String? viaAlias;

  /// The display name WE gave that alias of ours (what this person saw); null when it has none.
  final String? viaAliasName;

  /// The alias of THEIRS through which we found them (without "@"), and the name they gave it.
  /// [displayName] already takes the name into account.
  final String? foundAlias;
  final String? foundAliasName;

  /// How their key came to be trusted (core engine/trust.rs); null: only the server's word.
  final TrustOrigin? trustOrigin;

  const Contact({
    required this.accountId,
    required this.number,
    this.profileName,
    this.localName,
    required this.displayName,
    this.about,
    this.avatarPath,
    this.phone,
    required this.blocked,
    required this.verified,
    this.official,
    this.viaAlias,
    this.viaAliasName,
    this.foundAlias,
    this.foundAliasName,
    this.trustOrigin,
  });

  factory Contact.fromJson(Json j) => Contact(
        accountId: _str(j['account_id']) ?? '',
        number: _str(j['number']) ?? '',
        profileName: _str(j['profile_name']),
        localName: _str(j['local_name']),
        displayName: _str(j['display_name']) ?? '',
        about: _str(j['about']),
        avatarPath: _str(j['avatar_path']),
        phone: _str(j['phone']),
        blocked: _bool(j['blocked']),
        verified: _bool(j['verified']),
        official: _official(j['official']),
        viaAlias: _alias(j['via_alias']),
        viaAliasName: _alias(j['via_alias']) == null ? null : _alias(j['via_alias_name']),
        foundAlias: _alias(j['found_alias']),
        foundAliasName: _alias(j['found_alias']) == null ? null : _alias(j['found_alias_name']),
        trustOrigin: j['trust_origin'] is Map ? TrustOrigin.fromJson((j['trust_origin'] as Map).cast<String, dynamic>()) : null,
      );
}

/// How a contact's key came to be trusted. [kind]: "scanned" (their code read with the camera,
/// key matched: verified), "compared" (safety numbers compared: verified), "introduced" (added
/// from a contact card [byName] sent, key matched: not verified).
class TrustOrigin {
  final String kind;
  final String? byAccountId;
  final String? byName;
  final int at;

  const TrustOrigin({required this.kind, this.byAccountId, this.byName, this.at = 0});

  factory TrustOrigin.fromJson(Json j) => TrustOrigin(
        kind: _str(j['kind']) ?? '',
        byAccountId: _str(j['by_account_id']),
        byName: _str(j['by_name']),
        at: _intOrNull(j['at']) ?? 0,
      );
}

/// "text" | "image" | "video" | "file" | "voice" | "location" | "system"
typedef MessageKind = String;

/// "pending" | "sent" | "delivered" | "read" | "failed"
typedef MessageStatus = String;

class MessagePreview {
  final String id;
  final MessageKind kind;
  final String? text;
  final String? senderName;
  final bool outgoing;
  final MessageStatus status;
  final int sentAt;
  final bool deleted;

  /// For system messages: the event (chat list text).
  final SystemEvent? system;

  /// View-once photo/video (chat list shows a placeholder, never a caption).
  final bool viewOnce;

  /// The media was erased by the retention period (engine/retention.rs): placeholder text.
  final bool mediaExpired;

  /// A structured request: its state ("open" | "answered" | "cancelled" | "expired");
  /// [text] is then the question alone.
  final String? prompt;

  /// A poll (features/polls): [text] is then its question alone.
  final bool poll;

  const MessagePreview({
    required this.id,
    required this.kind,
    this.text,
    this.senderName,
    required this.outgoing,
    required this.status,
    required this.sentAt,
    required this.deleted,
    this.system,
    this.viewOnce = false,
    this.mediaExpired = false,
    this.prompt,
    this.poll = false,
  });

  factory MessagePreview.fromJson(Json j) => MessagePreview(
        id: _str(j['id']) ?? '',
        kind: _str(j['kind']) ?? 'text',
        text: _str(j['text']),
        senderName: _str(j['sender_name']),
        outgoing: _bool(j['outgoing']),
        status: _str(j['status']) ?? 'sent',
        sentAt: _int(j['sent_at']),
        deleted: _bool(j['deleted']),
        system: _map(j['system']) == null ? null : SystemEvent.fromJson(_map(j['system'])!),
        viewOnce: _bool(j['view_once']),
        mediaExpired: _bool(j['media_expired']),
        prompt: _str(j['prompt']),
        poll: _bool(j['poll']),
      );
}

class Conversation {
  final String id;

  /// "direct" | "group"
  final String kind;
  final String title;
  final String? avatarPath;
  final String? peerAccountId;
  final String? peerNumber;
  final String? groupId;
  final int? memberCount;
  final bool isAdmin;
  final bool left;
  final MessagePreview? lastMessage;
  final int unreadCount;

  /// Unread messages that @mention us.
  final int unreadMentions;

  /// null = not muted, -1 = muted forever, otherwise ms timestamp.
  final int? mutedUntil;
  final bool archived;
  final bool pinned;
  final int disappearingSeconds;

  /// Screenshot notices (a chat setting, crates/chat-core/src/engine/screen_capture.rs): a
  /// screenshot of disappearing messages here is announced in the chat where the device can
  /// tell. View-once messages are announced whatever this says.
  final bool screenshotNotices;
  final bool blocked;
  final String? draft;
  final int updatedAt;

  /// false: a message request (a stranger wrote first) or a group a stranger added us to.
  /// Until accepted nothing is downloaded or acknowledged and calls do not ring.
  final bool accepted;

  /// Direct chats: the peer is in our contacts (calls with anyone else are relayed).
  final bool peerIsContact;

  /// Direct chats: the peer's official badge label (checked by the core), null otherwise and
  /// for groups.
  final String? official;

  /// Direct chats whose peer is a bot (not end-to-end encrypted, text only); null otherwise.
  final BotInfo? bot;

  /// Direct chats: the alias of ours through which the peer found us (without "@"); null when
  /// they reached us any other way, and for groups.
  final String? viaAlias;

  /// The display name WE gave that alias (what the peer saw); null when it has none.
  final String? viaAliasName;

  /// Our own virtual assistant's state here: "ai" | "escalated" | "human"; null when it never
  /// engaged (always null on a phone in practice: the state lives on the desktop that runs it).
  final String? assistantMode;

  /// Direct chats: the latest incoming message carries an assistant label (the peer's virtual
  /// assistant answers us): header status, "I want to talk to a human" chip.
  final bool peerAssistant;

  /// Direct chats: the alias of the PEER's through which we found them (without "@"); null
  /// otherwise and for groups. [title] is already the right name.
  final String? foundAlias;

  /// Sessions are on here (features/sessions): the chat shows one session at a time.
  final bool sessionsEnabled;

  /// The current session while [sessionsEnabled], null otherwise.
  final Session? session;

  /// Direct chats: the "/" commands the peer (an AI agent) announced; empty when none. A Bot
  /// API bot keeps its own in [bot].
  final List<BotCommand> commands;

  const Conversation({
    required this.id,
    required this.kind,
    required this.title,
    this.avatarPath,
    this.peerAccountId,
    this.peerNumber,
    this.groupId,
    this.memberCount,
    required this.isAdmin,
    required this.left,
    this.lastMessage,
    required this.unreadCount,
    this.unreadMentions = 0,
    this.mutedUntil,
    required this.archived,
    required this.pinned,
    required this.disappearingSeconds,
    this.screenshotNotices = true,
    required this.blocked,
    this.draft,
    required this.updatedAt,
    this.accepted = true,
    this.peerIsContact = false,
    this.official,
    this.bot,
    this.viaAlias,
    this.viaAliasName,
    this.foundAlias,
    this.assistantMode,
    this.peerAssistant = false,
    this.sessionsEnabled = false,
    this.session,
    this.commands = const [],
  });

  bool get isGroup => kind == 'group';

  /// Sessions can be turned on: direct chats with an ordinary account (people and AI agents),
  /// never groups or Bot API bots.
  bool get canHaveSessions => !isGroup && bot == null;

  /// The session whose messages the chat shows, null when it shows the whole conversation.
  Session? get openSession => sessionsEnabled ? session : null;

  /// Shown as a message request / group invite (accept, block or delete).
  bool get isRequest => !accepted && !left && !blocked;

  /// A direct chat with nothing to show in the chat list: no message, no draft, not pinned
  /// (opened and never written to, emptied by its timer, or deleted by the other side).
  bool get isEmptyChat => !isGroup && lastMessage == null && (draft == null || draft!.isEmpty) && !pinned && !sessionsEnabled;

  bool isMuted([int? now]) {
    final m = mutedUntil;
    if (m == null) return false;
    if (m == -1) return true;
    return m > (now ?? DateTime.now().millisecondsSinceEpoch);
  }

  /// Timestamp used to sort the chat list.
  int get sortTime => lastMessage?.sentAt ?? updatedAt;

  factory Conversation.fromJson(Json j) => Conversation(
        id: _str(j['id']) ?? '',
        kind: _str(j['kind']) ?? 'direct',
        title: _str(j['title']) ?? '',
        avatarPath: _str(j['avatar_path']),
        peerAccountId: _str(j['peer_account_id']),
        peerNumber: _str(j['peer_number']),
        groupId: _str(j['group_id']),
        memberCount: _intOrNull(j['member_count']),
        isAdmin: _bool(j['is_admin']),
        left: _bool(j['left']),
        lastMessage: _map(j['last_message']) == null ? null : MessagePreview.fromJson(_map(j['last_message'])!),
        unreadCount: _int(j['unread_count']),
        unreadMentions: _int(j['unread_mentions']),
        mutedUntil: _intOrNull(j['muted_until']),
        archived: _bool(j['archived']),
        pinned: _bool(j['pinned']),
        disappearingSeconds: _int(j['disappearing_seconds']),
        screenshotNotices: j['screenshot_notices'] != false,
        blocked: _bool(j['blocked']),
        draft: _str(j['draft']),
        updatedAt: _int(j['updated_at']),
        accepted: j['accepted'] != false,
        peerIsContact: _bool(j['peer_is_contact']),
        // A group never carries a badge, whatever the payload says.
        official: _str(j['kind']) == 'group' ? null : _official(j['official']),
        bot: _map(j['bot']) == null ? null : BotInfo.fromJson(_map(j['bot'])!),
        viaAlias: _str(j['kind']) == 'group' ? null : _alias(j['via_alias']),
        viaAliasName: _str(j['kind']) == 'group' || _alias(j['via_alias']) == null ? null : _alias(j['via_alias_name']),
        foundAlias: _str(j['kind']) == 'group' ? null : _alias(j['found_alias']),
        assistantMode: switch (_str(j['assistant_mode'])) { final m? when const ['ai', 'escalated', 'human'].contains(m) => m, _ => null },
        peerAssistant: _str(j['kind']) != 'group' && _bool(j['peer_assistant']),
        sessionsEnabled: _bool(j['sessions_enabled']),
        session: _bool(j['sessions_enabled']) && _map(j['session']) != null ? Session.fromJson(_map(j['session'])!) : null,
        commands: _str(j['kind']) == 'group' ? const [] : _botCommands(j['commands']),
      );
}

/// One session of a direct conversation (features/sessions): a fresh start inside the same
/// chat, with its own title and messages.
class Session {
  final String id;
  final String conversationId;

  /// "" = not titled yet: the UI shows "New session", or "Earlier conversation" when [legacy].
  final String title;

  /// "auto" | "agent" | "user"
  final String titleSource;
  final bool pinned;

  /// The session holding the messages from before sessions were turned on.
  final bool legacy;
  final int createdAt;

  /// Time of its latest message (ms).
  final int updatedAt;
  final int messageCount;
  final int unreadCount;

  /// First line of the latest message; with a search query, the text around the match (null
  /// when the title matched).
  final String? snippet;
  final bool current;

  const Session({
    required this.id,
    required this.conversationId,
    this.title = '',
    this.titleSource = 'auto',
    this.pinned = false,
    this.legacy = false,
    this.createdAt = 0,
    this.updatedAt = 0,
    this.messageCount = 0,
    this.unreadCount = 0,
    this.snippet,
    this.current = false,
  });

  factory Session.fromJson(Json j) => Session(
        id: _str(j['id']) ?? '',
        conversationId: _str(j['conversation_id']) ?? '',
        title: _str(j['title'])?.trim() ?? '',
        titleSource: switch (_str(j['title_source'])) { final s? when s == 'agent' || s == 'user' => s, _ => 'auto' },
        pinned: _bool(j['pinned']),
        legacy: _bool(j['legacy']),
        createdAt: _int(j['created_at']),
        updatedAt: _int(j['updated_at']),
        messageCount: _int(j['message_count']),
        unreadCount: _int(j['unread_count']),
        snippet: switch (_str(j['snippet'])?.trim()) { final s? when s.isNotEmpty => s, _ => null },
        current: _bool(j['current']),
      );
}

class Attachment {
  final String id;
  final String mime;
  final String fileName;
  final int size;
  final int? width;
  final int? height;
  final int? durationMs;

  /// Normalized 0..1 amplitudes for voice notes (<= 64 values).
  final List<double>? waveform;

  /// Tiny blurred preview (data: URL), available before download.
  final String? thumbnail;

  /// Decrypted local file.
  final String? localPath;

  /// "pending" | "downloading" | "done" | "failed" | "expired" (erased by the retention period:
  /// only kind, type, size and, for documents, the name remain).
  final String downloadState;
  final double? progress;

  /// When the retention erased the media (ms); null while it is available.
  final int? expiredAt;

  const Attachment({
    required this.id,
    required this.mime,
    required this.fileName,
    required this.size,
    this.width,
    this.height,
    this.durationMs,
    this.waveform,
    this.thumbnail,
    this.localPath,
    required this.downloadState,
    this.progress,
    this.expiredAt,
  });

  bool get isImage => mime.startsWith('image/');
  /// Erased by the retention period: a placeholder, no download / save / forward.
  bool get isExpired => downloadState == 'expired' || expiredAt != null;
  bool get isVideo => mime.startsWith('video/');

  factory Attachment.fromJson(Json j) => Attachment(
        id: _str(j['id']) ?? '',
        mime: _str(j['mime']) ?? 'application/octet-stream',
        fileName: _str(j['file_name']) ?? '',
        size: _int(j['size']),
        width: _intOrNull(j['width']),
        height: _intOrNull(j['height']),
        durationMs: _intOrNull(j['duration_ms']),
        waveform: j['waveform'] is List ? (j['waveform'] as List).map(_double).toList() : null,
        thumbnail: _str(j['thumbnail']),
        localPath: _str(j['local_path']),
        downloadState: _str(j['download_state']) ?? 'pending',
        progress: j['progress'] is num ? (j['progress'] as num).toDouble() : null,
        expiredAt: _intOrNull(j['expired_at']),
      );
}

/// A contact card shared in a message. `name` is the person's own profile name.
class SharedContact {
  final String accountId;
  final String number;
  final String name;

  /// Fingerprint of the key the sender has for this person; null from older senders.
  final String? keyFp;

  const SharedContact({required this.accountId, required this.number, required this.name, this.keyFp});

  factory SharedContact.fromJson(Json j) => SharedContact(
      accountId: _str(j['account_id']) ?? '', number: _str(j['number']) ?? '', name: _str(j['name']) ?? '', keyFp: _str(j['key_fp']));
}

class Location {
  final double lat;
  final double lng;
  final String? name;
  final String? address;

  const Location({required this.lat, required this.lng, this.name, this.address});

  factory Location.fromJson(Json j) =>
      Location(lat: _double(j['lat']), lng: _double(j['lng']), name: _str(j['name']), address: _str(j['address']));

  Json toJson() => {'lat': lat, 'lng': lng, 'name': name, 'address': address};
}

class Reaction {
  final String emoji;
  final String accountId;
  final String senderName;
  final bool isMe;

  const Reaction({required this.emoji, required this.accountId, required this.senderName, required this.isMe});

  factory Reaction.fromJson(Json j) => Reaction(
        emoji: _str(j['emoji']) ?? '',
        accountId: _str(j['account_id']) ?? '',
        senderName: _str(j['sender_name']) ?? '',
        isMe: _bool(j['is_me']),
      );
}

class QuotedMessage {
  final String id;
  final String senderName;
  final MessageKind kind;
  final String? text;
  final String? thumbnail;

  const QuotedMessage({required this.id, required this.senderName, required this.kind, this.text, this.thumbnail});

  factory QuotedMessage.fromJson(Json j) => QuotedMessage(
        id: _str(j['id']) ?? '',
        senderName: _str(j['sender_name']) ?? '',
        kind: _str(j['kind']) ?? 'text',
        text: _str(j['text']),
        thumbnail: _str(j['thumbnail']),
      );
}

class SystemEvent {
  /// group_created, group_member_added, group_member_removed, group_member_left, group_renamed,
  /// group_avatar_changed, group_admin_granted, group_admin_revoked, disappearing_changed,
  /// identity_changed, contact_joined
  final String type;
  final String? actorName;
  final List<String> targetNames;
  final String? value;

  const SystemEvent({required this.type, this.actorName, required this.targetNames, this.value});

  factory SystemEvent.fromJson(Json j) => SystemEvent(
        type: _str(j['type']) ?? '',
        actorName: _str(j['actor_name']),
        targetNames: _strings(j['target_names']),
        value: _str(j['value']),
      );
}

class Message {
  final String id;
  final String conversationId;
  final String senderAccountId;
  final String senderName;
  final bool outgoing;
  final MessageKind kind;
  final String? text;
  final List<Attachment> attachments;
  final Location? location;
  final List<SharedContact> contacts;
  final QuotedMessage? replyTo;
  final List<Reaction> reactions;
  final MessageStatus status;

  /// Outgoing only: why the message is still pending or failed. "no_devices": the recipient
  /// has no connected device right now (it is sent when they are back); "account_gone": the
  /// recipient account was deleted.
  final String? statusReason;
  final int sentAt;
  final int receivedAt;
  final int? editedAt;
  final bool deleted;
  final bool forwarded;
  final int? expiresAt;
  final SystemEvent? system;

  /// @mentions inside [text] (UTF-16 ranges, "@" included).
  final List<Mention> mentions;

  /// We are mentioned.
  final bool mentionsMe;

  /// Pinned in its chat (this device only) until this time (ms).
  final int? pinnedUntil;

  /// Starred (this device only, for a week).
  final bool starred;

  /// View-once message: "unopened" | "opened" | "expired"; null for ordinary messages.
  /// View-once media never carries a local path or thumbnail (see [Backend.openViewOnce]); a
  /// view-once text (no attachments) never carries [text] (see [Backend.openViewOnceText]).
  final String? viewOnce;

  /// View-once only: once opened it is visible for at most this many seconds; null: until closed.
  final int? visibleFor;

  /// A bot's message: the rows of buttons under it (empty for everything else).
  final List<List<BotButton>> buttons;

  /// Written by a virtual assistant: "reply" | "notice" (the introduction); null for a person.
  /// Incoming: the peer's assistant; outgoing: ours (it runs on our desktop).
  final String? assistant;

  /// The sender pressed "I want to talk to a human".
  final bool wantsHuman;

  /// A structured request (features/prompts): the message is shown as a card with the
  /// question and its options; [text] holds the same as plain text. Null for everything else.
  final Prompt? prompt;

  /// The session it belongs to (features/sessions); null: none (with sessions on, such
  /// messages belong to the "Earlier conversation" session).
  final String? sessionId;

  /// A poll (features/polls): shown as a card with its options and votes; [text] holds the
  /// question and options as plain text. Null for everything else.
  final Poll? poll;

  /// Deleted for everyone by a group admin, not by its author: the admin's name ("You" for us).
  final String? deletedBy;

  /// A live location (features/conversation/live_location.dart): [location] is its latest
  /// position, null once it ended without the sender leaving the last one. Null otherwise.
  final LiveLocationView? liveLocation;

  bool get isAssistantReply => assistant == 'reply';
  bool get isAssistantNotice => assistant == 'notice';

  bool get isViewOnce => viewOnce != null;

  const Message({
    required this.id,
    required this.conversationId,
    required this.senderAccountId,
    required this.senderName,
    required this.outgoing,
    required this.kind,
    this.text,
    this.attachments = const [],
    this.location,
    this.contacts = const [],
    this.replyTo,
    this.reactions = const [],
    required this.status,
    this.statusReason,
    required this.sentAt,
    required this.receivedAt,
    this.editedAt,
    required this.deleted,
    required this.forwarded,
    this.expiresAt,
    this.system,
    this.mentions = const [],
    this.mentionsMe = false,
    this.pinnedUntil,
    this.starred = false,
    this.viewOnce,
    this.visibleFor,
    this.buttons = const [],
    this.assistant,
    this.wantsHuman = false,
    this.prompt,
    this.sessionId,
    this.poll,
    this.deletedBy,
    this.liveLocation,
  });

  factory Message.fromJson(Json j) => Message(
        id: _str(j['id']) ?? '',
        conversationId: _str(j['conversation_id']) ?? '',
        senderAccountId: _str(j['sender_account_id']) ?? '',
        senderName: _str(j['sender_name']) ?? '',
        outgoing: _bool(j['outgoing']),
        kind: _str(j['kind']) ?? 'text',
        text: _str(j['text']),
        attachments: _list(j['attachments'], Attachment.fromJson),
        location: _map(j['location']) == null ? null : Location.fromJson(_map(j['location'])!),
        contacts: _list(j['contacts'], SharedContact.fromJson),
        replyTo: _map(j['reply_to']) == null ? null : QuotedMessage.fromJson(_map(j['reply_to'])!),
        reactions: _list(j['reactions'], Reaction.fromJson),
        status: _str(j['status']) ?? 'sent',
        statusReason: _str(j['status_reason']),
        sentAt: _int(j['sent_at']),
        receivedAt: _int(j['received_at']),
        editedAt: _intOrNull(j['edited_at']),
        deleted: _bool(j['deleted']),
        forwarded: _bool(j['forwarded']),
        expiresAt: _intOrNull(j['expires_at']),
        system: _map(j['system']) == null ? null : SystemEvent.fromJson(_map(j['system'])!),
        mentions: _list(j['mentions'], Mention.fromJson),
        mentionsMe: _bool(j['mentions_me']),
        pinnedUntil: _intOrNull(j['pinned_until']),
        starred: _bool(j['starred']),
        viewOnce: _str(j['view_once']),
        visibleFor: _intOrNull(j['visible_for']),
        buttons: _botButtons(j['buttons']),
        assistant: switch (_str(j['assistant'])) { final a? when a == 'reply' || a == 'notice' => a, _ => null },
        wantsHuman: _bool(j['wants_human']),
        prompt: Prompt.fromJson(_map(j['prompt'])),
        sessionId: switch (_str(j['session_id'])) { final s? when s.isNotEmpty => s, _ => null },
        poll: Poll.fromJson(_map(j['poll'])),
        deletedBy: _str(j['deleted_by']),
        liveLocation: LiveLocationView.fromJson(_map(j['live_location'])),
      );
}

/// A live location as shown (crates/chat-core/src/engine/live_location.rs).
class LiveLocationView {
  /// When it ends by itself (ms).
  final int until;

  /// When the position shown was taken (the sender's clock, ms).
  final int updatedAt;

  /// Accuracy of that position in metres, when known.
  final double? accuracy;
  final bool active;

  /// When it ended (stopped or expired); null while active.
  final int? endedAt;

  /// Ended with the last position left in the chat.
  final bool kept;

  /// Ours, and this device sends its positions.
  final bool thisDevice;

  const LiveLocationView({required this.until, required this.updatedAt, this.accuracy, required this.active, this.endedAt, this.kept = false, this.thisDevice = false});

  /// Still running now (its end may have passed since the core said so).
  bool get running => active && until > DateTime.now().millisecondsSinceEpoch;

  static LiveLocationView? fromJson(Json? j) => j == null
      ? null
      : LiveLocationView(
          until: _int(j['until']),
          updatedAt: _int(j['updated_at']),
          accuracy: j['accuracy'] is num ? (j['accuracy'] as num).toDouble() : null,
          active: _bool(j['active']),
          endedAt: _intOrNull(j['ended_at']),
          kept: _bool(j['kept']),
          thisDevice: _bool(j['this_device']),
        );
}

/// One of our live locations still running, on any of our devices.
class ActiveLiveLocation {
  final String messageId;
  final String conversationId;
  final String conversationName;
  final int until;

  /// Started on this device: it sends the positions. Otherwise another of our devices does,
  /// and this one can only stop it.
  final bool thisDevice;

  const ActiveLiveLocation({required this.messageId, required this.conversationId, required this.conversationName, required this.until, required this.thisDevice});

  factory ActiveLiveLocation.fromJson(Json j) => ActiveLiveLocation(
        messageId: _str(j['message_id']) ?? '',
        conversationId: _str(j['conversation_id']) ?? '',
        conversationName: _str(j['conversation_name']) ?? '',
        until: _int(j['until']),
        thisDevice: _bool(j['this_device']),
      );
}

/// Map tiles through our own server (docs/API.md "Map tiles").
class MapInfo {
  /// Without tiles the app shows no map, only the coordinates.
  final bool available;
  final int maxZoom;
  final String attribution;

  const MapInfo({required this.available, required this.maxZoom, required this.attribution});

  factory MapInfo.fromJson(Json j) =>
      MapInfo(available: _bool(j['available']), maxZoom: _int(j['max_zoom']), attribution: _str(j['attribution']) ?? '');
}

class PollVoter {
  final String accountId;
  final String name;

  const PollVoter({required this.accountId, required this.name});
}

class PollOption {
  final String id;
  final String label;
  final int votes;

  /// Who chose it (votes are visible to everyone in the chat).
  final List<PollVoter> voters;

  const PollOption({required this.id, required this.label, this.votes = 0, this.voters = const []});
}

/// A poll (crates/chat-core/src/engine/polls.rs): one current vote per person, changed or
/// withdrawn while it is open; only its author closes it.
class Poll {
  final String question;
  final bool multi;
  final List<PollOption> options;
  final bool closed;

  /// People with a current vote.
  final int voters;

  /// Ids of the options we chose (empty: we have not voted).
  final List<String> myChoice;

  /// We wrote it (only the author closes it).
  final bool mine;

  const Poll({required this.question, this.multi = false, this.options = const [], this.closed = false, this.voters = 0, this.myChoice = const [], this.mine = false});

  static Poll? fromJson(Json? j) {
    if (j == null) return null;
    final question = _str(j['question']) ?? '';
    final options = _list(j['options'], (o) => PollOption(
          id: _str(o['id']) ?? '',
          label: _str(o['label']) ?? '',
          votes: _int(o['votes']),
          voters: _list(o['voters'], (v) => PollVoter(accountId: _str(v['account_id']) ?? '', name: _str(v['name']) ?? '')),
        )).where((o) => o.id.isNotEmpty).toList();
    if (question.isEmpty || options.length < 2) return null;
    return Poll(
      question: question,
      multi: _bool(j['multi']),
      options: options,
      closed: _bool(j['closed']),
      voters: _int(j['voters']),
      myChoice: _strings(j['my_choice']),
      mine: _bool(j['mine']),
    );
  }
}

class PromptOption {
  final String id;

  /// Empty for an unlabeled "approve" / "deny": the app shows its own words.
  final String label;

  const PromptOption({required this.id, required this.label});
}

class PromptAnswer {
  /// Ids of the chosen options.
  final List<String> options;
  final String? text;
  final int at;

  const PromptAnswer({required this.options, this.text, required this.at});
}

/// A question with options, sent by a program (the agent SDK) and answered in the app.
class Prompt {
  /// "confirm" | "single" | "multi" | "text"
  final String kind;

  /// The question.
  final String text;
  final List<PromptOption> options;

  /// The answer may carry free text next to (or instead of) the options.
  final bool allowText;
  final int? expiresAt;

  /// "open" | "answered" | "cancelled" | "expired"
  final String state;
  final PromptAnswer? answer;

  const Prompt({required this.kind, required this.text, this.options = const [], this.allowText = false, this.expiresAt, required this.state, this.answer});

  /// The state at [now] (ms): an open request past its deadline is expired, whatever was stored.
  String stateAt(int now) => state == 'open' && expiresAt != null && expiresAt! <= now ? 'expired' : state;

  /// Null for anything that is not a request this app can show (then the message stays text).
  static Prompt? fromJson(Json? j) {
    if (j == null) return null;
    final kind = _str(j['kind']);
    final state = _str(j['state']);
    final text = _str(j['text']) ?? '';
    if (!const ['confirm', 'single', 'multi', 'text'].contains(kind) || !const ['open', 'answered', 'cancelled', 'expired'].contains(state) || text.isEmpty) return null;
    final a = _map(j['answer']);
    return Prompt(
      kind: kind!,
      text: text,
      options: _list(j['options'], (o) => PromptOption(id: _str(o['id']) ?? '', label: _str(o['label']) ?? '')).where((o) => o.id.isNotEmpty).toList(),
      allowText: _bool(j['allow_text']),
      expiresAt: _intOrNull(j['expires_at']),
      state: state!,
      answer: a == null ? null : PromptAnswer(options: _strings(a['options']), text: _str(a['text']), at: _int(a['at'])),
    );
  }
}

class Mention {
  final String accountId;
  final int start;
  final int length;

  const Mention({required this.accountId, required this.start, required this.length});

  factory Mention.fromJson(Json j) => Mention(accountId: _str(j['account_id']) ?? '', start: _int(j['start']), length: _int(j['length']));

  Json toJson() => {'account_id': accountId, 'start': start, 'length': length};
}

class MessageReceipt {
  final String accountId;
  final String displayName;
  final String? avatarPath;
  final MessageStatus status;
  final int? deliveredAt;
  final int? readAt;

  const MessageReceipt({
    required this.accountId,
    required this.displayName,
    this.avatarPath,
    required this.status,
    this.deliveredAt,
    this.readAt,
  });

  factory MessageReceipt.fromJson(Json j) => MessageReceipt(
        accountId: _str(j['account_id']) ?? '',
        displayName: _str(j['display_name']) ?? '',
        avatarPath: _str(j['avatar_path']),
        status: _str(j['status']) ?? 'sent',
        deliveredAt: _intOrNull(j['delivered_at']),
        readAt: _intOrNull(j['read_at']),
      );
}

class MessageInfo {
  final Message message;
  final List<MessageReceipt> receipts;

  const MessageInfo({required this.message, required this.receipts});

  factory MessageInfo.fromJson(Json j) => MessageInfo(
        message: Message.fromJson(_map(j['message']) ?? {}),
        receipts: _list(j['receipts'], MessageReceipt.fromJson),
      );
}

/// One version of an edited message (oldest first; the last one is the current text).
class EditVersion {
  final String text;
  final int at;

  const EditVersion({required this.text, required this.at});

  factory EditVersion.fromJson(Json j) => EditVersion(text: _str(j['text']) ?? '', at: _int(j['at']));
}

class GroupSettings {
  final bool onlyAdminsSend;
  final bool onlyAdminsEdit;

  /// Disappearing timer of the whole group (admins only), 0 = off.
  final int disappearingSeconds;

  /// Members (not admins) see only how many members there are.
  final bool hideMembers;

  /// "number" | "first_name" (profile name required, only its first word is shown).
  final String memberNames;

  const GroupSettings({
    required this.onlyAdminsSend,
    required this.onlyAdminsEdit,
    this.disappearingSeconds = 0,
    this.hideMembers = false,
    this.memberNames = 'number',
  });

  bool get firstNames => memberNames == 'first_name';

  factory GroupSettings.fromJson(Json j) => GroupSettings(
        onlyAdminsSend: _bool(j['only_admins_send']),
        onlyAdminsEdit: _bool(j['only_admins_edit']),
        disappearingSeconds: _int(j['disappearing_seconds']),
        hideMembers: _bool(j['hide_members']),
        memberNames: _str(j['member_names']) ?? 'number',
      );

  Json toJson() => {
        'only_admins_send': onlyAdminsSend,
        'only_admins_edit': onlyAdminsEdit,
        'disappearing_seconds': disappearingSeconds,
        'hide_members': hideMembers,
        'member_names': memberNames,
      };

  GroupSettings copyWith({bool? onlyAdminsSend, bool? onlyAdminsEdit, bool? hideMembers, String? memberNames}) => GroupSettings(
        onlyAdminsSend: onlyAdminsSend ?? this.onlyAdminsSend,
        onlyAdminsEdit: onlyAdminsEdit ?? this.onlyAdminsEdit,
        disappearingSeconds: disappearingSeconds,
        hideMembers: hideMembers ?? this.hideMembers,
        memberNames: memberNames ?? this.memberNames,
      );
}

class GroupMember {
  final String accountId;
  final String number;
  final String displayName;
  final String? avatarPath;

  /// "admin" | "member"
  final String role;
  final bool isMe;

  /// Confirmed end to end by an admin (false: only the server lists this member).
  final bool verified;

  const GroupMember({
    required this.accountId,
    required this.number,
    required this.displayName,
    this.avatarPath,
    required this.role,
    required this.isMe,
    this.verified = true,
  });

  bool get isAdmin => role == 'admin';

  factory GroupMember.fromJson(Json j) => GroupMember(
        accountId: _str(j['account_id']) ?? '',
        number: _str(j['number']) ?? '',
        displayName: _str(j['display_name']) ?? '',
        avatarPath: _str(j['avatar_path']),
        role: _str(j['role']) ?? 'member',
        isMe: _bool(j['is_me']),
        verified: j['verified'] == null || _bool(j['verified']),
      );
}

/// A scheduled conference: an ordinary group plus conference data in its encrypted metadata
/// (crates/chat-core/src/engine/conferences.rs). People join with the group's invite link; its
/// call is the group call.
class Conference {
  final String conversationId;
  final String groupId;
  final String title;

  /// UTC milliseconds.
  final int startsAt;
  final int durationMin;
  final int endsAt;

  /// From when the call can be started by anyone (the creator can start it any time).
  final int opensAt;

  /// "none" | "creator" | "all": who may record the call.
  final String recording;
  final String? createdBy;

  /// We created it.
  final bool mine;
  final bool cancelled;

  /// "upcoming" | "open" | "ended" | "cancelled", as of when the core answered.
  final String state;

  /// The invite link (admins only, while the link is on).
  final String? link;
  final int memberCount;
  final int maxPeople;

  /// This device may record (never on phones in this version; shown only).
  final bool canRecord;

  const Conference({
    required this.conversationId,
    this.groupId = '',
    required this.title,
    required this.startsAt,
    required this.durationMin,
    required this.endsAt,
    required this.opensAt,
    this.recording = 'none',
    this.createdBy,
    this.mine = false,
    this.cancelled = false,
    this.state = 'upcoming',
    this.link,
    this.memberCount = 0,
    this.maxPeople = 8,
    this.canRecord = false,
  });

  factory Conference.fromJson(Json j) {
    final startsAt = _int(j['starts_at']);
    final durationMin = _int(j['duration_min']);
    final cancelled = _bool(j['cancelled']);
    return Conference(
      conversationId: _str(j['conversation_id']) ?? '',
      groupId: _str(j['group_id']) ?? '',
      title: _str(j['title']) ?? '',
      startsAt: startsAt,
      durationMin: durationMin,
      endsAt: _int(j['ends_at'], startsAt + durationMin * 60000),
      opensAt: _int(j['opens_at'], startsAt),
      recording: _str(j['recording']) ?? 'none',
      createdBy: _str(j['created_by']),
      mine: _bool(j['mine']),
      cancelled: cancelled,
      state: _str(j['state']) ?? (cancelled ? 'cancelled' : 'upcoming'),
      link: _str(j['link']),
      memberCount: _int(j['member_count']),
      maxPeople: _int(j['max_people'], 8),
      canRecord: _bool(j['can_record']),
    );
  }
}

/// The conference part of an invite preview (what the link leads to, before joining).
class ConferenceInvite {
  final int startsAt;
  final int durationMin;
  final int endsAt;
  final String recording;
  final bool cancelled;
  final bool ended;
  final bool full;
  final int maxPeople;

  const ConferenceInvite({
    required this.startsAt,
    required this.durationMin,
    required this.endsAt,
    this.recording = 'none',
    this.cancelled = false,
    this.ended = false,
    this.full = false,
    this.maxPeople = 8,
  });

  /// Joining is refused: cancelled, over, or no place left.
  bool get closed => cancelled || ended || full;

  factory ConferenceInvite.fromJson(Json j) {
    final startsAt = _int(j['starts_at']);
    final durationMin = _int(j['duration_min']);
    return ConferenceInvite(
      startsAt: startsAt,
      durationMin: durationMin,
      endsAt: _int(j['ends_at'], startsAt + durationMin * 60000),
      recording: _str(j['recording']) ?? 'none',
      cancelled: _bool(j['cancelled']),
      ended: _bool(j['ended']),
      full: _bool(j['full']),
      maxPeople: _int(j['max_people'], 8),
    );
  }
}

/// "A conference starts soon / now" (event `conference_reminder`, emitted while the core runs).
class ConferenceReminder {
  final String conversationId;
  final String groupId;
  final String title;
  final int startsAt;

  /// "soon" (10 minutes before the start) | "start".
  final String kind;

  const ConferenceReminder({required this.conversationId, this.groupId = '', required this.title, required this.startsAt, required this.kind});

  factory ConferenceReminder.fromJson(Json j) => ConferenceReminder(
        conversationId: _str(j['conversation_id']) ?? '',
        groupId: _str(j['group_id']) ?? '',
        title: _str(j['title']) ?? '',
        startsAt: _int(j['starts_at']),
        kind: _str(j['kind']) ?? 'soon',
      );
}

class GroupInfo {
  final String conversationId;
  final String groupId;
  final String name;
  final String description;
  final String? avatarPath;
  /// Only ourselves when the member list is hidden from us.
  final List<GroupMember> members;
  final int memberCount;
  final bool membersHidden;

  /// "admin" | "member" | null
  final String? myRole;
  final GroupSettings settings;
  final String? createdBy;
  final int createdAt;

  /// The invite link (admins only; null when there is none).
  final String? inviteLink;

  /// Joining with the link needs an admin's approval.
  final bool inviteApproval;

  /// Pending join requests (admins only).
  final int joinRequests;

  /// The group is a scheduled conference.
  final Conference? conference;

  const GroupInfo({
    required this.conversationId,
    required this.groupId,
    required this.name,
    required this.description,
    this.avatarPath,
    required this.members,
    this.memberCount = 0,
    this.membersHidden = false,
    this.myRole,
    required this.settings,
    this.createdBy,
    required this.createdAt,
    this.inviteLink,
    this.inviteApproval = false,
    this.joinRequests = 0,
    this.conference,
  });

  factory GroupInfo.fromJson(Json j) => GroupInfo(
        conversationId: _str(j['conversation_id']) ?? '',
        groupId: _str(j['group_id']) ?? '',
        name: _str(j['name']) ?? '',
        description: _str(j['description']) ?? '',
        avatarPath: _str(j['avatar_path']),
        members: _list(j['members'], GroupMember.fromJson),
        memberCount: _int(j['member_count']),
        membersHidden: _bool(j['members_hidden']),
        myRole: _str(j['my_role']),
        settings: GroupSettings.fromJson(_map(j['settings']) ?? {}),
        createdBy: _str(j['created_by']),
        createdAt: _int(j['created_at']),
        inviteLink: _str(j['invite_link']),
        inviteApproval: _bool(j['invite_approval']),
        joinRequests: _int(j['join_requests']),
        conference: _map(j['conference']) == null ? null : Conference.fromJson(_map(j['conference'])!),
      );
}

/// What an invite link leads to, before joining.
class InvitePreview {
  final String groupId;
  final String name;
  final String description;
  final int memberCount;
  final bool approval;
  final bool isMember;
  final bool requested;

  /// An admin removed us (or rejected our request): joining by link is refused.
  final bool banned;
  final String? conversationId;

  /// The link leads to a scheduled conference.
  final ConferenceInvite? conference;

  const InvitePreview({
    required this.groupId,
    required this.name,
    required this.description,
    required this.memberCount,
    required this.approval,
    required this.isMember,
    required this.requested,
    this.banned = false,
    this.conversationId,
    this.conference,
  });

  factory InvitePreview.fromJson(Json j) => InvitePreview(
        groupId: _str(j['group_id']) ?? '',
        name: _str(j['name']) ?? '',
        description: _str(j['description']) ?? '',
        memberCount: _int(j['member_count']),
        approval: _bool(j['approval']),
        isMember: _bool(j['is_member']),
        requested: _bool(j['requested']),
        banned: _bool(j['banned']),
        conversationId: _str(j['conversation_id']),
        conference: _map(j['conference']) == null ? null : ConferenceInvite.fromJson(_map(j['conference'])!),
      );
}

class JoinResult {
  /// "joined" | "requested" | "member"
  final String status;
  final String? conversationId;
  final String groupId;

  const JoinResult({required this.status, this.conversationId, required this.groupId});

  factory JoinResult.fromJson(Json j) =>
      JoinResult(status: _str(j['status']) ?? '', conversationId: _str(j['conversation_id']), groupId: _str(j['group_id']) ?? '');
}

class JoinRequest {
  final String accountId;
  final String name;
  final String? avatarPath;
  final int requestedAt;

  const JoinRequest({required this.accountId, required this.name, this.avatarPath, required this.requestedAt});

  factory JoinRequest.fromJson(Json j) => JoinRequest(
        accountId: _str(j['account_id']) ?? '',
        name: _str(j['name']) ?? '',
        avatarPath: _str(j['avatar_path']),
        requestedAt: _int(j['requested_at']),
      );
}

/// An account an admin removed (or whose join request was rejected): it can't rejoin by link.
class GroupBan {
  final String accountId;
  final String displayName;
  final String? avatarPath;
  final String bannedBy;
  final int bannedAt;

  const GroupBan({required this.accountId, required this.displayName, this.avatarPath, required this.bannedBy, required this.bannedAt});

  factory GroupBan.fromJson(Json j) => GroupBan(
        accountId: _str(j['account_id']) ?? '',
        displayName: _str(j['display_name']) ?? '',
        avatarPath: _str(j['avatar_path']),
        bannedBy: _str(j['banned_by']) ?? '',
        bannedAt: _int(j['banned_at']),
      );
}

class DeviceInfo {
  final int deviceId;
  final String name;

  /// "desktop" | "android" | "ios" | "web" | "cli"
  final String platform;
  final int createdAt;
  final int lastSeenAt;
  final bool current;

  const DeviceInfo({
    required this.deviceId,
    required this.name,
    required this.platform,
    required this.createdAt,
    required this.lastSeenAt,
    required this.current,
  });

  factory DeviceInfo.fromJson(Json j) => DeviceInfo(
        deviceId: _int(j['device_id']),
        name: _str(j['name']) ?? '',
        platform: _str(j['platform']) ?? 'desktop',
        createdAt: _int(j['created_at']),
        lastSeenAt: _int(j['last_seen_at']),
        current: _bool(j['current']),
      );
}

/// An account saved on this phone (local profile), as listed on the start screen. Hidden
/// profiles are never listed (opened by their full number).
class ProfileCard {
  final String id;
  final String? label;
  final String? last4;
  final String? serverHost;
  final int lastUsed;

  /// Opened with its password since the app started: switching to it needs no password.
  final bool unlocked;

  /// "Remember the password on this phone" is on: opens without a password.
  final bool autoUnlock;

  /// The account in use now.
  final bool active;

  const ProfileCard({required this.id, this.label, this.last4, this.serverHost, this.lastUsed = 0, this.unlocked = false, this.autoUnlock = false, this.active = false});

  factory ProfileCard.fromJson(Json j) => ProfileCard(
        id: _str(j['id']) ?? '',
        label: _str(j['label']),
        last4: _str(j['last4']),
        serverHost: _str(j['server_host']),
        lastUsed: _int(j['last_used']),
        unlocked: j['unlocked'] == true,
        autoUnlock: j['auto_unlock'] == true,
        active: j['active'] == true,
      );
}

/// The active profile: whether it is saved on this phone yet and shown on the start screen.
class CurrentProfile {
  final bool registered;
  final bool visible;
  const CurrentProfile({required this.registered, required this.visible});

  factory CurrentProfile.fromJson(Json j) => CurrentProfile(registered: _bool(j['registered']), visible: j['visible'] != false);
}

/// The device's guard as the settings show it (chat-core guard.rs): never whether an emergency
/// password is set.
class GuardSettings {
  /// Delete after this many wrong passwords in a row; 0 = off.
  final int maxAttempts;

  /// "hidden" | "all"
  final String wipe;
  final List<int> options;
  const GuardSettings({required this.maxAttempts, required this.wipe, required this.options});

  factory GuardSettings.fromJson(Json j) => GuardSettings(
        maxAttempts: (j['max_attempts'] as num?)?.toInt() ?? 0,
        wipe: j['wipe'] == 'all' ? 'all' : 'hidden',
        options: (j['options'] as List? ?? const [0]).whereType<num>().map((n) => n.toInt()).toList(),
      );
}

/// Answer of the app lock (`app_lock_unlock`). [closed]: the open (hidden) account was deleted,
/// the app is back on the start screen.
class AppUnlock {
  final bool unlocked;
  final bool closed;
  const AppUnlock({required this.unlocked, required this.closed});

  factory AppUnlock.fromJson(Json j) => AppUnlock(unlocked: j['unlocked'] == true, closed: j['closed'] == true);
}

/// When an open hidden account closes by itself (chat-core engine/sensitive.rs):
/// "bg0" | "bg60" | "bg300" | "lock" | "manual".
class HiddenClose {
  final String policy;
  final List<String> options;
  const HiddenClose({required this.policy, required this.options});

  factory HiddenClose.fromJson(Json j) =>
      HiddenClose(policy: '${j['policy'] ?? 'bg60'}', options: (j['options'] as List? ?? const []).map((e) => '$e').toList());
}

class PrivacySettings {
  /// "everyone" | "nobody" (server-enforced)
  final String lastSeen;
  final bool readReceipts;
  final bool typingIndicators;

  const PrivacySettings({required this.lastSeen, required this.readReceipts, required this.typingIndicators});

  factory PrivacySettings.fromJson(Json j) => PrivacySettings(
        lastSeen: _str(j['last_seen']) ?? 'everyone',
        readReceipts: j['read_receipts'] != false,
        typingIndicators: j['typing_indicators'] != false,
      );
}

class AccountDetails {
  final AccountInfo account;

  /// Public @username (lower case, without "@"), if set.
  final String? username;
  final String? phone;
  final bool phoneVerified;
  final bool discoverableByPhone;
  final PrivacySettings privacy;
  final bool backupEnabled;

  /// Password changed on another device; the local lock still uses the old one.
  final bool localPasswordOutdated;

  /// The password is below the current rules: ask to change it.
  final bool passwordWeak;

  /// New password logins must be approved on one of the account's devices.
  final bool loginApproval;

  /// The server deletes the account after this many days without any connection from its
  /// devices (0 = never). null: the server does not delete inactive accounts.
  final int? inactiveDeleteDays;

  const AccountDetails({
    required this.account,
    this.username,
    this.phone,
    required this.phoneVerified,
    required this.discoverableByPhone,
    required this.privacy,
    required this.backupEnabled,
    this.localPasswordOutdated = false,
    this.passwordWeak = false,
    this.loginApproval = false,
    this.inactiveDeleteDays,
  });

  factory AccountDetails.fromJson(Json j) => AccountDetails(
        account: AccountInfo.fromJson(_map(j['account']) ?? {}),
        username: _str(j['username']),
        phone: _str(j['phone']),
        phoneVerified: _bool(j['phone_verified']),
        discoverableByPhone: _bool(j['discoverable_by_phone']),
        privacy: PrivacySettings.fromJson(_map(j['privacy']) ?? {}),
        backupEnabled: _bool(j['backup_enabled']),
        localPasswordOutdated: _bool(j['local_password_outdated']),
        passwordWeak: _bool(j['password_weak']),
        loginApproval: _bool(j['login_approval']),
        inactiveDeleteDays: (j['inactive_delete_days'] as num?)?.toInt(),
      );

  AccountDetails copyWith({
    PrivacySettings? privacy,
    bool? backupEnabled,
    String? username,
    bool clearUsername = false,
    bool? localPasswordOutdated,
    bool? loginApproval,
  }) =>
      AccountDetails(
        account: account,
        username: clearUsername ? null : (username ?? this.username),
        phone: phone,
        phoneVerified: phoneVerified,
        discoverableByPhone: discoverableByPhone,
        privacy: privacy ?? this.privacy,
        backupEnabled: backupEnabled ?? this.backupEnabled,
        localPasswordOutdated: localPasswordOutdated ?? this.localPasswordOutdated,
        passwordWeak: passwordWeak,
        loginApproval: loginApproval ?? this.loginApproval,
        inactiveDeleteDays: inactiveDeleteDays,
      );
}

/// A device that joined the account after this one (shown until dismissed).
class NewDeviceAlert {
  final int deviceId;
  final String name;
  final String platform;
  final int createdAt;

  const NewDeviceAlert({required this.deviceId, required this.name, required this.platform, required this.createdAt});

  factory NewDeviceAlert.fromJson(Json j) => NewDeviceAlert(
        deviceId: _int(j['device_id']),
        name: _str(j['name']) ?? '',
        platform: _str(j['platform']) ?? '',
        createdAt: _int(j['created_at']),
      );
}

/// A password login waiting for approval by one of our devices (expires after 10 minutes).
class LoginRequestInfo {
  final String id;
  final String name;
  final String platform;
  final int createdAt;
  final int expiresAt;

  const LoginRequestInfo({required this.id, required this.name, required this.platform, required this.createdAt, required this.expiresAt});

  factory LoginRequestInfo.fromJson(Json j) => LoginRequestInfo(
        id: _str(j['id']) ?? '',
        name: _str(j['name']) ?? '',
        platform: _str(j['platform']) ?? '',
        createdAt: _int(j['created_at']),
        expiresAt: _int(j['expires_at']),
      );
}

/// Shareable username link (`chatapp://u?s=<server>#<key+handle>`), without the account number.
class UsernameLink {
  final String link;
  final String username;

  const UsernameLink({required this.link, required this.username});

  factory UsernameLink.fromJson(Json j) => UsernameLink(link: _str(j['link']) ?? '', username: _str(j['username']) ?? '');
}

/// An account found in the directory (by account number or username).
class FoundAccount {
  final String accountId;
  final String number;
  final String? username;
  final String displayName;
  final String? avatarPath;
  final bool isMe;

  /// Official badge label (checked by the core), null otherwise.
  final String? official;

  /// The looked-up name was an alias of the account ([username] is then that alias).
  final String? viaAlias;

  /// The name the owner gave that alias ([displayName] is then already this name).
  final String? aliasName;

  const FoundAccount({
    required this.accountId,
    required this.number,
    this.username,
    required this.displayName,
    this.avatarPath,
    required this.isMe,
    this.official,
    this.viaAlias,
    this.aliasName,
  });

  factory FoundAccount.fromJson(Json j) => FoundAccount(
        accountId: _str(j['account_id']) ?? '',
        number: _str(j['number']) ?? '',
        username: _str(j['username']),
        displayName: _str(j['display_name']) ?? '',
        avatarPath: _str(j['avatar_path']),
        isMe: _bool(j['is_me']),
        official: _official(j['official']),
        viaAlias: _alias(j['via_alias']),
        aliasName: _alias(j['alias_name']),
      );
}

/// One of our aliases: an extra @name that leads to this same account.
class AliasEntry {
  /// Lower case, without "@".
  final String alias;

  /// The display name the owner gave it (public: whoever finds us through the alias sees it).
  final String? name;
  final int createdAt;

  const AliasEntry({required this.alias, this.name, this.createdAt = 0});

  factory AliasEntry.fromJson(Json j) => AliasEntry(alias: _str(j['alias']) ?? '', name: _alias(j['name']), createdAt: _int(j['created_at']));
}

/// Our aliases and how many the server allows ([limit] null = any number).
class AliasList {
  final List<AliasEntry> aliases;
  final int? limit;

  const AliasList({this.aliases = const [], this.limit});

  /// No more aliases can be added.
  bool get full => limit != null && aliases.length >= limit!;

  factory AliasList.fromJson(Json j) => AliasList(
        aliases: [
          for (final a in (j['aliases'] is List ? j['aliases'] as List : const []))
            if (a is Map && (_str(a['alias']) ?? '').isNotEmpty) AliasEntry.fromJson(Json.from(a)),
        ],
        limit: _intOrNull(j['limit']),
      );
}

class SafetyNumber {
  /// 60 digits in 12 groups of 5, separated by spaces.
  final String digits;

  /// Base64 scannable fingerprint (rendered as a QR code).
  final String qrPayload;
  final bool verified;

  const SafetyNumber({required this.digits, required this.qrPayload, required this.verified});

  List<String> get groups => digits.split(RegExp(r'\s+')).where((g) => g.isNotEmpty).toList();

  factory SafetyNumber.fromJson(Json j) => SafetyNumber(
        digits: _str(j['digits']) ?? '',
        qrPayload: _str(j['qr_payload']) ?? '',
        verified: _bool(j['verified']),
      );
}

class ContactImportResult {
  final int total;
  final int withPhone;
  final int matched;

  /// Phone numbers not checked (past the most one import checks, or the server's daily limit).
  final int unchecked;

  const ContactImportResult({required this.total, required this.withPhone, required this.matched, this.unchecked = 0});

  factory ContactImportResult.fromJson(Json j) => ContactImportResult(
      total: _int(j['total']), withPhone: _int(j['with_phone']), matched: _int(j['matched']), unchecked: _int(j['unchecked']));
}

/// An opened view-once text ([Backend.openViewOnceText]).
class ViewOnceText {
  final String text;

  /// Seconds it stays visible (the viewer counts down); null: until it is closed.
  final int? visibleFor;

  const ViewOnceText({required this.text, this.visibleFor});

  factory ViewOnceText.fromJson(Json j) => ViewOnceText(text: _str(j['text']) ?? '', visibleFor: _intOrNull(j['visible_for']));
}

class Presence {
  final String accountId;
  final bool online;
  final int? lastSeen;

  const Presence({required this.accountId, required this.online, this.lastSeen});

  factory Presence.fromJson(Json j) =>
      Presence(accountId: _str(j['account_id']) ?? '', online: _bool(j['online']), lastSeen: _intOrNull(j['last_seen']));
}

/// A notice from the operator of our server ("maintenance tonight", "update required"). The
/// core keeps only notices whose operator signature checks out. Plain text: [body] is shown as
/// is (line breaks kept), never parsed as markdown or links.
class Notice {
  final int id;
  final String title;
  final String body;
  final int createdAt;
  final int receivedAt;
  final bool read;

  const Notice({required this.id, required this.title, required this.body, required this.createdAt, required this.receivedAt, required this.read});

  Notice markedRead() => Notice(id: id, title: title, body: body, createdAt: createdAt, receivedAt: receivedAt, read: true);

  factory Notice.fromJson(Json j) => Notice(
        id: _int(j['id']),
        title: _str(j['title']) ?? '',
        body: _str(j['body']) ?? '',
        createdAt: _int(j['created_at']),
        receivedAt: _int(j['received_at']),
        read: _bool(j['read']),
      );
}

/// Result of `list_notices`: newest first, with the unread count.
class NoticeList {
  final List<Notice> notices;
  final int unread;

  const NoticeList({required this.notices, required this.unread});

  factory NoticeList.fromJson(Json j) {
    final notices = _list(j['notices'], Notice.fromJson);
    return NoticeList(notices: notices, unread: j['unread'] is num ? _int(j['unread']) : notices.where((n) => !n.read).length);
  }
}

// ---------------------------------------------------------------------------
// Requests
// ---------------------------------------------------------------------------

class OutgoingAttachment {
  /// Either a local file path ...
  final String? path;

  /// ... or inline bytes (voice recordings).
  final String? dataBase64;
  final String fileName;
  final String mime;

  /// "image" | "video" | "file" | "voice"
  final String kind;
  final int? durationMs;
  final List<double>? waveform;
  final int? width;
  final int? height;

  const OutgoingAttachment({
    this.path,
    this.dataBase64,
    required this.fileName,
    required this.mime,
    required this.kind,
    this.durationMs,
    this.waveform,
    this.width,
    this.height,
  });

  Json toJson() => {
        'path': ?path,
        'data_base64': ?dataBase64,
        'file_name': fileName,
        'mime': mime,
        'kind': kind,
        'duration_ms': ?durationMs,
        'waveform': ?waveform,
        'width': ?width,
        'height': ?height,
      };
}

class ConversationSettingsPatch {
  /// Set [setMuted] to write [mutedUntil] (which may be null to unmute).
  final bool setMuted;
  final int? mutedUntil;
  final bool? archived;
  final bool? pinned;
  final int? disappearingSeconds;

  /// Screenshot notices (direct chats: either side; groups: admins).
  final bool? screenshotNotices;

  const ConversationSettingsPatch({
    this.setMuted = false,
    this.mutedUntil,
    this.archived,
    this.pinned,
    this.disappearingSeconds,
    this.screenshotNotices,
  });

  Json toJson() => {
        if (setMuted) 'muted_until': mutedUntil,
        'archived': ?archived,
        'pinned': ?pinned,
        'disappearing_seconds': ?disappearingSeconds,
        'screenshot_notices': ?screenshotNotices,
      };
}

// ---------------------------------------------------------------------------
// Events (Rust -> UI)
// ---------------------------------------------------------------------------

class MessageEvent {
  final String conversationId;
  final Message message;

  /// true only the first time an incoming message is stored (use for notifications).
  final bool isNewIncoming;

  const MessageEvent({required this.conversationId, required this.message, required this.isNewIncoming});

  factory MessageEvent.fromJson(Json j) => MessageEvent(
        conversationId: _str(j['conversation_id']) ?? '',
        message: Message.fromJson(_map(j['message']) ?? {}),
        isNewIncoming: _bool(j['is_new_incoming']),
      );
}

class MessageDeletedEvent {
  final String conversationId;
  final String messageId;

  const MessageDeletedEvent({required this.conversationId, required this.messageId});

  factory MessageDeletedEvent.fromJson(Json j) =>
      MessageDeletedEvent(conversationId: _str(j['conversation_id']) ?? '', messageId: _str(j['message_id']) ?? '');
}

class TypingEvent {
  final String conversationId;
  final String accountId;
  final String senderName;
  final bool typing;

  /// What an AI agent is doing while it works ("Running npm test"); "" = working without
  /// details; null for ordinary typing (people, older apps).
  final String? status;

  const TypingEvent({required this.conversationId, required this.accountId, required this.senderName, required this.typing, this.status});

  factory TypingEvent.fromJson(Json j) => TypingEvent(
        conversationId: _str(j['conversation_id']) ?? '',
        accountId: _str(j['account_id']) ?? '',
        senderName: _str(j['sender_name']) ?? '',
        typing: _bool(j['typing']),
        status: j['status'] is String ? (j['status'] as String).trim() : null,
      );
}

class LoggedOutEvent {
  /// "device_removed" | "account_deleted" | "logout"
  final String reason;

  const LoggedOutEvent({required this.reason});

  factory LoggedOutEvent.fromJson(Json j) => LoggedOutEvent(reason: _str(j['reason']) ?? 'logout');
}

class HistorySyncEvent {
  final bool done;
  final int records;

  const HistorySyncEvent({required this.done, required this.records});

  factory HistorySyncEvent.fromJson(Json j) => HistorySyncEvent(done: _bool(j['done']), records: _int(j['records']));
}

/// Key transparency: an inconsistency in the server's public key log (shown until dismissed).
/// kind: split_view | fork | rollback | bad_signature | key_mismatch | own_key_mismatch |
/// log_mismatch | log_key_changed (crates/chat-core/src/engine/keytrans.rs).
class KtAlert {
  final String kind;
  final String? accountId;
  final String detail;
  final int at;

  /// Sizes of the two log versions a fork / split view alert compared (from its evidence).
  final int? oursSize;
  final int? theirsSize;

  const KtAlert({required this.kind, this.accountId, required this.detail, required this.at, this.oursSize, this.theirsSize});

  factory KtAlert.fromJson(Json j) {
    int? size(String side) {
      final ev = j['evidence'];
      final head = ev is Map ? ev[side] : null;
      final n = head is Map ? head['tree_size'] : null;
      return n is num ? n.toInt() : null;
    }

    return KtAlert(
      kind: _str(j['kind']) ?? '',
      accountId: _str(j['account_id']),
      detail: _str(j['detail']) ?? '',
      at: _int(j['at']),
      oursSize: size('ours'),
      theirsSize: size('theirs'),
    );
  }
}

/// Key transparency state of this account and of the log. Statuses: verified | pending |
/// alert | unavailable.
class KtOverview {
  final bool enabled;
  final int? treeSize;
  final int? checkedAt;
  final String ownStatus;
  final int monitored;
  final List<KtAlert> alerts;

  const KtOverview({required this.enabled, this.treeSize, this.checkedAt, required this.ownStatus, required this.monitored, required this.alerts});

  factory KtOverview.fromJson(Json j) => KtOverview(
        enabled: _bool(j['enabled']),
        treeSize: _intOrNull(j['tree_size']),
        checkedAt: _intOrNull(j['checked_at']),
        ownStatus: _str(j['own_status']) ?? 'unavailable',
        monitored: _int(j['monitored']),
        alerts: (j['alerts'] is List ? (j['alerts'] as List) : const []).whereType<Map>().map((m) => KtAlert.fromJson(Json.from(m))).toList(),
      );
}

/// Key transparency state of one contact's security key.
class KtContactStatus {
  final String accountId;
  final String status;
  final int? treeSize;
  final int? checkedAt;

  const KtContactStatus({required this.accountId, required this.status, this.treeSize, this.checkedAt});

  factory KtContactStatus.fromJson(Json j) => KtContactStatus(
        accountId: _str(j['account_id']) ?? '',
        status: _str(j['status']) ?? 'unavailable',
        treeSize: _intOrNull(j['tree_size']),
        checkedAt: _intOrNull(j['checked_at']),
      );
}

/// A command a bot offers after "/".
class BotCommand {
  final String command;
  final String description;
  const BotCommand(this.command, this.description);
  factory BotCommand.fromJson(Json j) => BotCommand(_str(j['command']) ?? '', _str(j['description']) ?? '');
}

List<BotCommand> _botCommands(Object? v) =>
    v is List ? v.whereType<Map>().map((m) => BotCommand.fromJson(Json.from(m))).where((c) => c.command.isNotEmpty).toList() : const [];

/// A bot as seen by someone talking to it. Bot conversations are not end-to-end encrypted and
/// carry text only; the bot may write to us only while [state] is "active".
class BotInfo {
  final String id;
  final String username;
  final String name;
  final String about;
  final List<BotCommand> commands;

  /// "none" (never started), "active" or "stopped".
  final String state;

  /// One of our own bots.
  final bool mine;

  /// Its owner deleted it.
  final bool deleted;

  const BotInfo({required this.id, required this.username, required this.name, this.about = '', this.commands = const [], this.state = 'none', this.mine = false, this.deleted = false});

  bool get active => state == 'active' && !deleted;

  factory BotInfo.fromJson(Json j) => BotInfo(
        id: _str(j['id']) ?? '',
        username: _str(j['username']) ?? '',
        name: _str(j['name']) ?? '',
        about: _str(j['about']) ?? '',
        commands: _botCommands(j['commands']),
        state: _str(j['state']) ?? 'none',
        mine: _bool(j['mine']),
        deleted: _bool(j['deleted']),
      );
}

/// One of the bots this account created.
class OwnedBot {
  final String id;
  final String username;
  final String name;
  final String about;
  final int subscribers;

  /// The token, when this device created or reset it (the server keeps only a hash).
  final String? token;

  const OwnedBot({required this.id, required this.username, required this.name, this.about = '', this.subscribers = 0, this.token});

  OwnedBot withToken(String? t) => OwnedBot(id: id, username: username, name: name, about: about, subscribers: subscribers, token: t);
  OwnedBot withSubscribers(int n) => OwnedBot(id: id, username: username, name: name, about: about, subscribers: n, token: token);

  factory OwnedBot.fromJson(Json j) => OwnedBot(
        id: _str(j['id']) ?? '',
        username: _str(j['username']) ?? '',
        name: _str(j['name']) ?? '',
        about: _str(j['about']) ?? '',
        subscribers: _intOrNull(j['subscribers']) ?? 0,
        token: _str(j['token']),
      );
}

/// A chat one of our bots may write to: a chat id, nobody's identity.
class BotSubscriber {
  final String chatId;
  final int since;
  final bool mine;
  const BotSubscriber({required this.chatId, required this.since, this.mine = false});
  factory BotSubscriber.fromJson(Json j) =>
      BotSubscriber(chatId: _str(j['chat_id']) ?? '', since: _intOrNull(j['since']) ?? 0, mine: _bool(j['mine']));
}

/// A button under a bot's message: it tells the bot ([data]) or opens an https link ([url]).
class BotButton {
  final String text;
  final String? data;
  final String? url;
  const BotButton({required this.text, this.data, this.url});
  factory BotButton.fromJson(Json j) => BotButton(text: _str(j['text']) ?? '', data: _str(j['data']), url: _str(j['url']));
}

List<List<BotButton>> _botButtons(Object? v) => v is List
    ? v
        .whereType<List>()
        .map((row) => row.whereType<Map>().map((b) => BotButton.fromJson(Json.from(b))).where((b) => b.text.isNotEmpty && (b.data != null) != (b.url != null)).toList())
        .where((row) => row.isNotEmpty)
        .toList()
    : const [];
