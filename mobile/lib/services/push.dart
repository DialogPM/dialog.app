// Optional push notifications through Firebase Cloud Messaging, plus iOS VoIP pushes for calls
// (services/callkit.dart). Setup: docs/PUSH-SETUP.md.
//
// Firebase is only used when the app was built with a Firebase configuration
// (android/app/google-services.json, ios/Runner/GoogleService-Info.plist). Without it
// Firebase.initializeApp() fails and push is simply disabled: the app still receives messages
// and shows notifications while it runs.
//
// Pushes carry no content by design (no sender, no conversation, no text): only "new_message"
// or "call" (with the call id) and `p`, the push tag of the account on this phone it is for.
// - iOS shows the alert itself, with fixed localized text (loc-keys NEW_MESSAGE /
//   INCOMING_CALL in ios/Runner/*.lproj). A Notification Service Extension could fetch and
//   decrypt first; not done yet (docs/PUSH-SETUP.md).
// - Android gets data-only messages. While the app process runs, the background isolate hands
//   them to the main isolate (port [kPushPortName]) which fetches, decrypts and notifies as
//   usual (honoring previews, muted chats and do-not-disturb; state/push_handling.dart). When
//   the app is not running no account is open, and its data cannot be read without the
//   password: a generic "New message" / "Incoming call" is shown.

import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:isolate';
import 'dart:ui';

import 'package:firebase_core/firebase_core.dart';
import 'package:firebase_messaging/firebase_messaging.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_local_notifications/flutter_local_notifications.dart';
import 'package:path_provider/path_provider.dart';

import '../l10n/i18n.dart';
import 'call_action_tag.dart';
import 'callkit.dart';
import 'keep_alive.dart';
import 'app_icon.dart' show applyNotificationDisguise;
import 'notifications.dart';

/// Name of the main isolate's port for pushes received by the background isolate.
const kPushPortName = 'dialog/push';
/// Name of the main isolate's port for the buttons of an incoming-call notification pressed
/// while the app is in the background. Kept apart from [kPushPortName]: what a push carries is
/// chosen by whoever sends it, and must never be taken for a button the user pressed.
const kCallActionPortName = 'dialog/call-action';
/// Decisions taken while the app was not running (call id -> "decline", with the notification's
/// tag), applied once the account is open (state/push_handling.dart).
const kCallActionsFile = 'call_actions.json';

/// App-wide preferences the background code needs (mirrored in prefs.json by state/prefs.dart).
class PushPrefs {
  const PushPrefs({required this.language, required this.notifications, required this.dndUntil, this.appIcon = 'default', this.neutral = false});

  final String language;
  final bool notifications;
  final int dndUntil;

  /// Disguised icon and "neutral notifications" (services/app_icon.dart).
  final String appIcon;
  final bool neutral;

  bool get dnd => dndUntil > DateTime.now().millisecondsSinceEpoch;

  static Future<PushPrefs> load() async {
    var lang = systemLanguage();
    var notifications = true;
    var dnd = 0;
    var icon = 'default';
    var neutral = false;
    try {
      final dir = await getApplicationSupportDirectory();
      final f = File('${dir.path}/prefs.json');
      if (f.existsSync()) {
        final j = jsonDecode(f.readAsStringSync());
        if (j is Map) {
          if (j['language'] is String) lang = j['language'] as String;
          if (j['notifications'] == false) notifications = false;
          if (j['dndUntil'] is int) dnd = j['dndUntil'] as int;
          if (j['appIcon'] is String) icon = j['appIcon'] as String;
          neutral = j['neutralNotifications'] == true;
        }
      }
    } catch (_) {}
    return PushPrefs(language: lang, notifications: notifications, dndUntil: dnd, appIcon: icon, neutral: neutral);
  }
}

/// Shows what can be shown without an open account: "New message" / "Incoming call", or the
/// "in another account" variants (tapping those opens the accounts on this phone).
Future<void> showGenericPush(Map<String, dynamic> data, PushPrefs p, {bool otherAccount = false}) async {
  // Do not disturb: nothing rings and nothing is shown (like the in-app behavior).
  if (p.dnd) return;
  final lang = p.language;
  await Notifications.instance.init(
    channelName: translate(lang, 'settings.notifications.title'),
    callChannelName: translate(lang, 'call.incomingTitle'),
    quietChannelName: translate(lang, 'mobile.silent.sent'),
  );
  applyNotificationDisguise(lang, p.appIcon, p.neutral);
  if (data['type'] == 'call') {
    final callId = data['call_id'] as String? ?? '';
    if (otherAccount) {
      await Notifications.instance.showSimple(kBrandName, translate(lang, 'mobile.pushOtherAccountCall'), payload: kProfilesPayload);
      return;
    }
    if (callId.isEmpty) return;
    await Notifications.instance.showIncomingCall(
      callId: callId,
      title: kBrandName,
      body: translate(lang, 'call.incomingTitle'),
      answerLabel: translate(lang, 'call.accept'),
      declineLabel: translate(lang, 'call.decline'),
    );
    return;
  }
  if (!p.notifications) return;
  await Notifications.instance.showSimple(
    kBrandName,
    translate(lang, otherAccount ? 'mobile.pushOtherAccount' : 'notifications.hidden'),
    payload: otherAccount ? kProfilesPayload : null,
    // The sender asked for no sound (the server passes on only that).
    quiet: data['type'] == 'new_message' && data['quiet'] == '1',
  );
}

/// Handles data-only push messages while the app is in the background or terminated
/// (Android; a separate isolate).
@pragma('vm:entry-point')
Future<void> firebaseBackgroundHandler(RemoteMessage message) async {
  // Messages with a `notification` block are displayed by the system itself.
  if (message.notification != null) return;
  final data = Map<String, dynamic>.from(message.data);
  // Nothing a push says is an answer or a decline (see [Push.onCallAction]).
  if (data['type'] == 'call_action') return;
  // The app runs: its main isolate knows which account is open and can fetch right away.
  final port = IsolateNameServer.lookupPortByName(kPushPortName);
  if (port != null) {
    port.send(data);
    return;
  }
  try {
    await Firebase.initializeApp();
  } catch (_) {}
  await showGenericPush(data, await PushPrefs.load());
}

/// Notification actions handled without opening the app (Decline on an incoming call).
@pragma('vm:entry-point')
Future<void> notificationActionBackground(NotificationResponse r) async {
  final p = r.payload ?? '';
  if (!p.startsWith(kCallPayload)) return;
  try {
    WidgetsFlutterBinding.ensureInitialized();
    DartPluginRegistrant.ensureInitialized();
  } catch (_) {}
  await CallActionTags.prepare();
  // Only a button of our own notification (services/call_action_tag.dart).
  final call = CallActionTags.verify(p);
  if (call == null) return;
  final (callId, callTag) = call;
  final action = r.actionId ?? '';
  final port = IsolateNameServer.lookupPortByName(kCallActionPortName);
  if (port != null) {
    port.send([action, callId]);
    return;
  }
  if (action != 'decline') return;
  // No account is open: the offer is declined once it is (state/push_handling.dart).
  try {
    final dir = await getApplicationSupportDirectory();
    final f = File('${dir.path}/$kCallActionsFile');
    final m = f.existsSync() ? Map<String, dynamic>.from(jsonDecode(f.readAsStringSync()) as Map) : <String, dynamic>{};
    m[callId] = {'action': 'decline', 'at': DateTime.now().millisecondsSinceEpoch, 'tag': callTag};
    f.writeAsStringSync(jsonEncode(m));
  } catch (_) {}
}

/// Call ids to decline from the content of [kCallActionsFile]: entries with a valid tag and not
/// older than the ring time at [now] (ms). [CallActionTags.prepare] must have completed.
List<String> storedDeclines(Object? m, {required int now}) => [
      if (m is Map)
        for (final MapEntry(key: id, value: v) in m.entries)
          if (id is String && v is Map && v['action'] == 'decline' && v['at'] is int && now - (v['at'] as int) < 120000)
            if (v['tag'] is String && CallActionTags.valid(id, v['tag'] as String)) id,
    ];

/// Waits between the tries of [registerPushToken].
const kPushTokenRetries = [
  Duration(seconds: 2),
  Duration(seconds: 5),
  Duration(seconds: 15),
  Duration(minutes: 1),
  Duration(minutes: 5),
];

/// Gets the device's push token and gives it to [send], trying again for a while. On iOS the
/// token exists only after Apple answered the registration, which at the first start (right
/// after the person allowed notifications) can be later than this call: one try alone left
/// the device without message notifications until the account was opened again, while calls
/// (another token) worked. A [send] that fails (no connection yet) is tried again too.
/// True when the token reached [send].
Future<bool> registerPushToken({
  required bool needsApns,
  required Future<String?> Function() apnsToken,
  required Future<String?> Function() fcmToken,
  required Future<void> Function(String token) send,
  required bool Function() cancelled,
  List<Duration> delays = kPushTokenRetries,
}) async {
  for (var i = 0;; i++) {
    if (cancelled()) return false;
    try {
      if (!needsApns || await apnsToken() != null) {
        final token = await fcmToken();
        if (token != null) {
          await send(token);
          return true;
        }
      }
    } catch (e) {
      debugPrint('push registration failed: $e');
    }
    if (i >= delays.length) return false;
    await Future<void>.delayed(delays[i]);
  }
}

class Push {
  Push._();

  static final Push instance = Push._();

  bool _available = false;
  StreamSubscription<String>? _refreshSub;
  int _registration = 0;
  final _registered = <String>{};
  final _subs = <StreamSubscription<dynamic>>[];
  ReceivePort? _port;
  ReceivePort? _actionPort;
  Map<String, dynamic>? _launchData;

  /// A push reached the running app: [background] is true when it came through the
  /// background isolate.
  void Function(Map<String, dynamic> data, {required bool background})? onData;

  /// A button of an incoming-call notification ("answer", "decline") was pressed while the app
  /// was in the background. Never called for anything a push carried.
  void Function(String action, String callId)? onCallAction;

  /// The user tapped a push notification shown by the system (iOS alerts).
  void Function(Map<String, dynamic> data)? onOpened;

  /// True when Firebase is configured and initialized, and (Android) the phone has the Google
  /// services that deliver its pushes.
  bool get available => _available;

  /// Whether the server took this device's push tokens since the account was opened: the one for
  /// messages and, on iOS, the one for calls.
  bool get registered => _registered.contains('fcm') && (!CallKit.supported || _registered.contains('apns_voip'));

  /// The open account is closed: its registration no longer counts, and is not tried again.
  void sessionEnded() {
    _registration++;
    _registered.clear();
  }

  /// Opens the ports for the background isolate and starts the iOS VoIP bridge: what must be
  /// there before an account opens. Never throws.
  Future<void> init() async {
    if (kIsWeb || !(Platform.isAndroid || Platform.isIOS)) return;
    try {
      openPorts();
    } catch (e) {
      debugPrint('push port: $e');
    }
    try {
      await CallKit.init();
    } catch (e) {
      debugPrint('voip bridge: $e');
    }
    await StayConnected.init();
  }

  Future<void>? _firebase;

  /// Starts Firebase, once, if the platform supports it and a configuration is bundled. Slow on
  /// some phones, so the app does not wait for it: [register] and [launchData] do. Never throws.
  Future<void> startFirebase() => _firebase ??= _startFirebase();

  Future<void> _startFirebase() async {
    if (kIsWeb || !(Platform.isAndroid || Platform.isIOS)) return;
    try {
      await Firebase.initializeApp();
      FirebaseMessaging.onBackgroundMessage(firebaseBackgroundHandler);
      _subs.add(FirebaseMessaging.onMessage.listen((m) => _remote(Map<String, dynamic>.from(m.data), background: false)));
      _subs.add(FirebaseMessaging.onMessageOpenedApp.listen((m) => onOpened?.call(Map<String, dynamic>.from(m.data))));
      final initial = await FirebaseMessaging.instance.getInitialMessage();
      if (initial != null) _launchData = Map<String, dynamic>.from(initial.data);
      // Firebase starts on a phone without Google services too, but no push ever reaches it.
      _available = StayConnected.googleServices;
    } catch (e) {
      debugPrint('push disabled (Firebase not configured): $e');
      _available = false;
    }
  }

  /// The two ports of the main isolate: pushes handed over by the background isolate, and the
  /// buttons of an incoming-call notification. Each takes only its own message shape.
  @visibleForTesting
  void openPorts() {
    final port = ReceivePort();
    IsolateNameServer.removePortNameMapping(kPushPortName);
    IsolateNameServer.registerPortWithName(port.sendPort, kPushPortName);
    port.listen((m) {
      if (m is Map) _remote(Map<String, dynamic>.from(m), background: true);
    });
    _port = port;
    final actions = ReceivePort();
    IsolateNameServer.removePortNameMapping(kCallActionPortName);
    IsolateNameServer.registerPortWithName(actions.sendPort, kCallActionPortName);
    actions.listen((m) {
      if (m is List && m.length == 2 && m[0] is String && m[1] is String) onCallAction?.call(m[0] as String, m[1] as String);
    });
    _actionPort = actions;
  }

  /// Data of a push, from the server through Firebase. The server only sends "new_message"
  /// and "call"; a push that claims to be a pressed notification button is dropped, so that
  /// no push can answer or decline a call.
  void _remote(Map<String, dynamic> data, {required bool background}) {
    if (data['type'] == 'call_action') return;
    onData?.call(data, background: background);
  }

  /// Data of the push notification that launched the app (taken once).
  Future<Map<String, dynamic>?> launchData() async {
    await startFirebase();
    final d = _launchData;
    _launchData = null;
    return d;
  }

  /// Registers this device's push tokens with the server (after an account is opened) and
  /// keeps them updated: the FCM token, and on iOS the PushKit token for calls.
  Future<void> register(Future<void> Function(String provider, String token) sendToken) async {
    final attempt = ++_registration;
    _registered.clear();
    Future<void> send(String provider, String token) async {
      await sendToken(provider, token);
      if (attempt == _registration) _registered.add(provider);
    }

    if (CallKit.supported) {
      CallKit.onToken = (t) => unawaited(send('apns_voip', t).catchError((_) {}));
      final voip = await CallKit.voipToken();
      if (voip != null && voip.isNotEmpty) unawaited(send('apns_voip', voip).catchError((_) {}));
    }
    await startFirebase();
    // Another account was opened meanwhile, or this one closed.
    if (!_available || attempt != _registration) return;
    final m = FirebaseMessaging.instance;
    try {
      await m.requestPermission(alert: true, badge: true, sound: true);
    } catch (e) {
      debugPrint('push permission: $e');
    }
    // Listening before the first try: a token that comes later is still sent.
    await _refreshSub?.cancel();
    _refreshSub = m.onTokenRefresh.listen((t) => unawaited(send('fcm', t).catchError((_) {})));
    await registerPushToken(
      needsApns: Platform.isIOS,
      apnsToken: m.getAPNSToken,
      fcmToken: m.getToken,
      send: (t) => send('fcm', t),
      cancelled: () => attempt != _registration,
    );
  }

  @visibleForTesting
  void dispose() {
    for (final s in _subs) {
      unawaited(s.cancel());
    }
    _subs.clear();
    _port?.close();
    _actionPort?.close();
    IsolateNameServer.removePortNameMapping(kPushPortName);
    IsolateNameServer.removePortNameMapping(kCallActionPortName);
  }
}
