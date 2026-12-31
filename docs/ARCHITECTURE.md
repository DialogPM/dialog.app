# Architecture and security model

## Components

```
┌──────────────── Tauri app ────────────────┐          ┌──────── Server ────────┐
│ React + Mantine UI  (app/src)             │          │ Go HTTP + WebSocket     │
│        │ invoke / events                  │  HTTPS   │   ├─ MySQL (accounts,   │
│ Tauri shell (app/src-tauri)               │ ───────► │   │  keys, queues,      │
│        │                                  │   WSS    │   │  groups, vault)     │
│ chat-core (crates/chat-core)              │          │   └─ MinIO (encrypted   │
│   libsignal · SQLCipher · sync · media    │          │      attachments)       │
└───────────────────────────────────────────┘          └─────────────────────────┘
```

`chat-core` owns all logic: protocol, storage, networking, sync. It runs on a dedicated
thread (libsignal's store traits are `!Send`) and is driven through `Core::run`. The UI is a
pure view that calls commands (`app/src/lib/backend.ts`) and listens to events. The same core
will be reused by the mobile apps (Tauri mobile).

## Accounts and keys

```
recovery phrase (BIP39, 24 words) = 256-bit account secret
  ├─ HKDF "identity" → Signal identity key pair (Curve25519) — stable for the account
  ├─ HKDF "recovery" → Ed25519 key; its public key is registered on the server
  ├─ HKDF "vault"    → AES-256-GCM key for the encrypted vault
  └─ HKDF "profile"  → profile key (encrypts name/about/avatar)

password → Argon2id(salt, 64 MiB, t=3) → auth_key (sent) ‖ wrap_key (never sent)
  wrapped_account_key = AES-256-GCM(wrap_key, account secret)   (stored on the server)
```

* **Registration:** the client generates the phrase and all keys, the server assigns a random
  16-digit number. The server stores `sha256(auth_key)`, the wrapped account key, the public
  identity key and the recovery public key.
* **Login on a new device:** pre-login returns the KDF salt (a deterministic fake one for
  unknown numbers), login with `auth_key` returns the wrapped key; the device unwraps the
  account secret locally and derives the identity. Each device has its own registration id,
  signed pre-key, Kyber pre-keys and one-time pre-keys, all signed by the account identity.
  A server cannot add a device that others would talk to, because it cannot sign pre-keys.
* **Recovery:** the client signs a server challenge with the recovery key derived from the
  phrase, and sets a new password. All other devices are logged out.
* **Password change** re-wraps the same secret; nothing else changes.
* **Deletion** asks why first. The answer travels in the deletion request, so the server knows at
  that moment whose it is, but it keeps it without the account: the reason, the comment, the day,
  the system of the app and a range for the account's age (`server-rs/src/api/deletion_reasons.rs`),
  for 12 months. A bad or missing answer never stops the deletion.

## Messaging

* 1:1: every message is encrypted separately for every device of the recipient and for the
  sender's other devices (sync copy). The server checks that the device list is complete
  (409 missing/extra, 410 stale) so clients learn about new devices immediately.
* Groups: membership is kept on the server (needed for fan-out and permissions) but the name,
  description and avatar key are encrypted with a group key shared pairwise. Messages use
  Sender Keys: one encryption per message, distributed once per device via 1:1 sessions.
  When a member leaves or is removed, every sender starts a new sender-key chain, and the
  removing admin rotates the group key.
* Group invite links (`engine/invites.rs`): the link carries a 16-byte secret the server
  never sees. From it the clients derive a token (the server stores its hash) and a key for
  an encrypted preview (name, description, and the group key when no approval is needed).
  With approval, the request carries the requester's name and profile key encrypted with the
  same key, and the approving admin sends the group key pairwise. The secret is kept in the
  encrypted group metadata so every admin can show the link; removing a member replaces it.
* Deleting an active group chat only clears its history on this device (the group stays);
  only admins can clear the history for every member (an end-to-end `GroupHistoryCleared`
  message that receivers accept only from an admin).
* @mentions are UTF-16 ranges inside the message; text formatting (`*bold*`, `_italic_`,
  `~strike~`, `` `code` ``) is display-only, with the same parser on desktop and mobile. A tap
  on a mention opens that person's profile from what the device already holds (the group's
  members, our contacts); it never asks the server.
* "@everyone" (`engine/everyone.rs`, API.md §7) is another range inside the message. Each
  receiver checks that the sender is an admin of the group and how long ago everyone was last
  mentioned; the server sees an ordinary message.
* Stories (`engine/stories.rs`, API.md §7) are pairwise messages too, one per contact, kept apart
  from the chats and erased after 24 hours; see "Stories" below.
* Payloads are JSON inside the Signal ciphertext, padded to 160-byte blocks.
* Delivery / read receipts, typing, edits, deletes and reactions are all end-to-end
  encrypted messages; the server only sees opaque envelopes.
* Decryption failures trigger a resend request (the sender re-sends the same message id,
  receivers de-duplicate).
* Attachments: AES-256-CBC + HMAC-SHA256 with a random key per file, uploaded to MinIO through
  the server; the key and digest travel inside the encrypted message. A transfer that broke off
  goes on where it was (`engine/attachment_transfer.rs`, API.md §10): of an upload only the key,
  IV and server id are kept, of a download only the ciphertext, and nothing is decrypted before
  the digest of the whole is right.

## Multi-device sync (vault)

Contacts (local names, blocks, profile keys), group keys, conversation settings and, if
enabled, message history are stored on the server as records encrypted with the vault key.
Record ids are HMACs, so the server cannot link records to conversations. A newly linked
device downloads the vault and gets the history (media stays downloadable while the server
keeps it, 30 days by default). Disappearing messages are never written to the vault.

## Local storage

* SQLCipher database (`chat.db`), encrypted with a random 32-byte key.
* Once logged in, that key is locked with the **account password**: `chat.db.lock` holds it
  sealed (AES-256-GCM) with `Argon2id("chatapp/local-db\0" || password, local salt)`. The
  salt is random, generated on the device and never sent anywhere, and the domain prefix
  differs from the server derivation, so nothing the server stores helps to open the file.
  At start the engine runs on an empty in-memory database until `unlock(password)`; without
  the password the files on disk cannot be decrypted. Changing the password only re-wraps
  the key. A password changed on another device is detected (`GET /v1/account` returns the
  current kdf) and the app asks for the new one (`protect_local_data`). Forgotten password:
  `reset_local_data` deletes the local data; history comes back from the encrypted vault
  after login or recovery.
* Before the first login (and right after linking a device, until the password is entered)
  the data lives only in memory, under a per-run key; it is written to disk, already
  encrypted, when it is locked with the password.
* The OS keystore is used for one thing, and only if the user turns it on: "Remember the
  password on this device" (per profile, off by default) saves the database key in the
  system's secret store (macOS Keychain, Windows Credential Manager, Linux Secret Service,
  iOS Keychain `AfterFirstUnlockThisDeviceOnly` without iCloud sync, Android Keystore), so the
  profile opens at startup without the password. `chat.db.auto` next to the database then
  holds only the name of that entry. Turning the option off, logging out or deleting the
  profile deletes the entry. A system without a secret store (a Linux session without a
  keyring service) cannot turn the option on; the key is never written to a file instead
  (`chat_core::secrets`, `engine/local_lock.rs`).
* **Several accounts on one device (desktop and mobile).** Each account (profile) has its own data
  directory, `<data dir>/profiles/<random id>/` (an account from before profiles stays in the
  data directory itself). `profiles.json` lists them for the start screen with only a label,
  the last 4 digits and the server host (nothing for profiles hidden from the start screen),
  plus a salted Argon2id hash of the account number to open hidden ones by their full number;
  never a password or key. One profile is active per process: the app starts on a blank
  profile (the start screen), and opening a profile starts a core on its directory, unlocks it
  with the password, swaps it in and shuts the previous core down (`crates/chat-core/src/
  profiles.rs`, shared by the Tauri shell and the mobile bridge, which routes the profile
  commands through its generic `invoke`). On phones, the account of a version before profiles
  stays in the app data directory as the profile "default" (nothing is moved). Only the active
  profile is connected, so messages, calls and local notifications come only from it; the other
  accounts stay logged in but offline (their messages wait on the server). Push for inactive
  profiles is not handled: a push token registered by an account stays with its server, so a
  push may still show the generic "New message" notification without saying for which account.
  "Switch account" keeps the account and its data (locked); "Log out" unlinks this device and
  deletes its data, and warns first when it is the account's only device.
* **Media files** (attachments, voice notes, avatars) are **encrypted at rest** in `media/` (and
  `media-temp/` in temporary mode).
  - **Format:** 64 KiB AES-256-GCM chunks; see `media_crypto.rs`.
  - **Key:** a random media key stored in the password-locked database.
  - **Interrupted downloads:** `<attachment id>.down.part` holds the ciphertext as the server sent
    it (encrypted with the attachment's own key, not the media key), for at most 7 days and
    300 MB in all; it goes with its message and with the rest of `media/`.
  - **Reading:** the UI asks the core for the decrypted bytes (only the requested range for
    audio/video seeking).
  - **Exceptions:** the user's own "save as", and, on mobile, short-lived copies for the share
    sheet and the audio player, kept in the private cache and removed after use and at start.
  - **Deletion:** a message's files are deleted with it (expiry, deletion, wiping), unless a
    forwarded copy still uses them. A sweep every 10 minutes deletes files nothing references.
    Files from older versions are encrypted at the first start.
* Temporary mode keeps conversations, messages, reactions, receipts, the outbox and pins/stars
  in SQLite TEMP tables (memory only) and deletes their media on exit and at start.
* Pinned (24 h / 7 days / 30 days, at most 3 per chat) and starred (7 days) messages are kept
  on this device only, never sent or backed up; they expire on their own and go with their
  message.

## Proxy

The user may enter their own SOCKS5 proxy (`crates/chat-core/src/proxy.rs`), off by default. It is
one setting per device, usable before logging in, so it lies next to the list of profiles
(`proxy.json`, readable by its owner only) and outside the databases locked with a password: the
proxy's own password is not encrypted, and the apps say so. Only the local user sets it, through
commands that no message, link or server answer reaches; the server is told nothing about it.

- With it on, everything the core sends goes through it: HTTP (attachments, key transparency, map
  tiles, assistant providers) and the WebSocket. The server's name goes to the proxy unresolved,
  TLS runs end to end inside the tunnel, and the updater of the desktop app uses the same route.
  Assistant providers on this computer itself (loopback addresses) are reached directly.
- It fails closed. When the proxy does not answer there is no direct connection, and the
  connection state says why (`proxy_unreachable`, `proxy_auth_failed`,
  `proxy_server_unreachable`). A setting that cannot be read blocks every connection until it is
  saved again. A change breaks off what is under way over the old route.
- Not covered: the media of calls and direct file transfers (WebRTC, TURN), pushes (Apple's and
  Google's own connections), links opened in the browser. Crash reports of the desktop app are
  not sent while the proxy is on. The web client has no such setting (a browser gives a page no
  say in how it connects), nor has the watch app.

## Stories

A photo or a text, with an optional link, for the author's contacts, for 24 hours.

* **Delivery.** One end-to-end encrypted message per contact, over the same sealed path as any 1:1
  message, and one encrypted attachment for all of them whose key is inside those messages. There is
  no story object on the server, no list of friends and no endpoint that takes one. The price is one envelope per
  contact; they wait in the outbox behind every ordinary message.
* **The operator's switch.** Off by default (admin setting `stories_enabled`). The apps then hide the
  tab and refuse to post; what is already on a device stays there, unseen, until it ends.
* **Audience.** The people of direct chats that both sides accepted: the author accepted the chat, and
  holds the other's profile key, which is only given on accepting. Blocked accounts, bots and people
  met only in groups are out. A chosen list later is a change on the author's device only.
* **The end.** Every device erases a story and its photo 24 hours after it was made (never later than
  24 hours after the server got it, whatever the author's clock says), at start and on a timer. The
  server is told how long to keep each piece (`ttl_seconds`): undelivered envelopes and the photo go
  within about a day. The author can take a story back sooner; an app that does not cooperate, or a
  picture of the screen, cannot be prevented.
* **Seen and liked.** Told only to the author, encrypted like the rest. Seeing follows the read
  receipts setting in both directions.
* **Ids.** A story's id belongs to its author: a device finds a story by both, so one that reuses
  another author's id neither replaces that story nor keeps it out.
* **Blocking.** The account that is blocked is told that our current stories were taken back.
* **What the server is told.** 5 to 60 minutes after a story is out, the author's app reports that this
  account posted one and its kind (text, photo, link), so that the operator can see how much stories
  are used and by whom. The endpoint has no place for anything else. The server keeps the day, not the
  time, for 90 days, erased with the account.
* **What the server can tell besides.** Not what a story says. No envelope says which others belong
  to the same story: each copy has a time of its own on the outside, up to 10 minutes back, and the
  time the story was made is only inside the encryption. But `ttl_seconds` and `no_push` set those
  envelopes apart from messages, the copies are about the same size, the photo is uploaded by an
  identified account like any attachment, and the copies leave one IP address one after the other, next
  to the one for the author's own devices, which is identified as always. So a server that
  records who connects from where and when can still guess that an account posted a story, to how many
  people and to whom. It cannot tell the accounts that viewed or liked from the envelopes themselves
  (they are sealed), only guess from IP address and timing.

### Public stories

Accounts the operator marks can also post for every user of the server, from 1 hour to 7 days
(`engine/public_stories.rs`, `server-rs/src/api/stories.rs`, API.md §7). Such a story is a public
announcement, not a message: the server stores it once, readable, with the key of its photo.

* **Whose words they are.** The body is signed with the author's identity key. The app checks it with the
  key it pinned for that account or, for someone it does not know, the directory's key once the key
  transparency log confirms it, and drops what does not verify. So the server can hide a public story or
  hand out an old one that has not ended, but cannot write or change one. For an account never met on a
  server without the log this is trust on first use, as for messages. The right to post is the server's
  to enforce: the signature says who wrote it, not that the operator chose them.
* **Reaching people.** Connected apps get an event and read the list again within half a minute, each at
  a moment of its own; the others read it on connecting. An app says which list it has, and is not sent
  the same one again. No push, no envelope per person.
* **Views.** An app with read receipts on reports a view once; the server counts an account once by an
  HMAC of story and account, kept until the story ends. The operator and the author see a number; who
  viewed is not shown to anyone. It is not unknowable to the server: it sees, as with any request, which
  account asks at that moment, and with its secret it can work out whether a given account is counted.
* **The end.** The server erases the story, its marks and its photo when it ends, when the author or the
  operator deletes it, and with the account; that a deleted photo was uploaded, and its size, stay for
  the rest of its first day, for the daily quota. When the operator takes the right away, the
  account's current stories are no longer handed out.

## Phone confirmation by inbound message

Optional and off by default (API.md §2). The user sends a one-time code from the number being confirmed
to the operator's number in a messenger; the provider's signed webhook tells the server the sending
number and the text. For 10 minutes the server keeps the claimed number and an HMAC of the code under the
server secret, then stores the number exactly as after an SMS code. It takes only messages sent to the
number the apps show, since one provider account can have several. The provider learns that this phone number wrote
to the operator, when, and the code; it learns neither the account nor its name. If the operator set the
provider's access token, the server then sends one message through the provider to the number it has just
confirmed, saying that it is confirmed: from it the provider also learns that this number now belongs to
an account of this server, and the language of the app. If a confirmed number sends a code again, the
server answers, at most once an hour, that it is already confirmed, which tells the provider that this is
still so. No other message is sent, and nobody else is answered. The language of the last confirmation stays
with the number for this. The confirmation is
as strong as the provider's word for the sending number, and, as with any code, someone who persuades
the owner of a number to send a code they were given gets that number confirmed on their own account.
Against that, the message the app writes says that sending it links the number to an account and not to
send it unasked; a link made by someone else can still carry the code alone, or other words. An account
whose number another one confirmed is told so in its apps.

## What the server knows

Account number, creation time, devices (name, platform, last seen), public keys, group
membership, the recipient and time of every message (for 1:1 messages between contacts, not
the sender: see "Sealed sender"), who sends to which group, attachment sizes, that an account
posted a story, its kind and the day (90 days), public stories, the
optional verified phone number (and its hash for discovery; the operator sees the number in the admin
app), IP addresses. It does not know
message contents, names, avatars, group names, contacts' local names or passwords.

## Identity pinning (malicious server / interception)

An account's Signal identity key is derived from its recovery phrase: it never changes (not
on password change, not on recovery) and every device of the account uses it. Clients
therefore pin it on first contact and refuse any device that presents another key, instead
of Signal's default "trust the new key and show a notice":

* sending to such an account fails (`untrusted_identity`, no retries) and the conversation
  shows a red warning; messages from such a device are dropped;
* our own account's devices must present our own identity key, so a device injected into
  our account receives nothing (not even sync messages);
* pins travel with the contact records of the encrypted vault, so a newly linked device does
  not have to trust the server for contacts it already knows.

So a compromised server (or someone who intercepted a login over plain HTTP) cannot read
messages by adding a device; it can only block delivery. First contact is trust-on-first-use;
comparing safety numbers in person removes that last gap. Covered by
`crates/chat-core/tests/evil_server.rs` (identity swap and device injection with a fully
valid attacker bundle).

Over plain HTTP an observer still sees metadata (who talks to whom, when, sizes, IPs) and
the device token (which allows deleting queued messages, not reading them): production
servers belong behind HTTPS.

## Sealed sender

1:1 messages hide the sender from the server, as in Signal:

* The server signs a 24-hour **sender certificate** for each device (account id, device id,
  identity key) with a key certified by its **trust root** (XEdDSA, libsignal's
  `sealed_sender.proto` format; `GET /v1/certificate/delivery`). The trust root is published
  in `/v1/info`.
* The sender wraps the normal Signal message with libsignal's sealed sender v1: the sender's
  identity and certificate are encrypted to the recipient's identity key. The envelope
  (type 6) is delivered through `PUT /v1/sealed/messages/{account}` **without** the sender's
  token, on a separate connection pool, so the server stores it with no source.
* To limit abuse, delivery requires the recipient's **unidentified access key**
  (HKDF of the recipient's profile key, 16 bytes), which only their contacts know. Pre-key
  bundles can be fetched the same way (`GET /v1/sealed/keys/...`), so starting a session does
  not reveal the pair either. A refused key (or no profile key yet) falls back to identified
  delivery.
* The recipient checks the certificate against the trust root, that the certificate's identity
  key is the key that sealed the message (libsignal), and then decrypts the inner message as
  usual, so identity pinning still applies.

## Known limitations / roadmap

* Sealed sender covers 1:1 messages between contacts that know each other's profile key.
  Group messages, messages to our own devices and the first message to a stranger are still
  identified. The server also sees the sending IP address and timing.
* Contact discovery by phone uses plain SHA-256 hashes; phone numbers are low-entropy, so a
  malicious server could reverse them. It is optional and off by default.
* Group calls are peer to peer (mesh, at most 8 devices) unless the server runs the media
  server for large calls (docs/SFU.md, up to 50): media there stays end-to-end encrypted
  frame by frame, but the media server sees who is connected to which room, from which IP
  address, and the sizes and timing of the (encrypted) streams.
* The server runs as a single instance (WebSocket routing and presence are in-process).
