// Local notifications for new incoming messages (while the app runs) and for push messages
// received in the background. Tapping a notification opens its chat. Incoming calls on Android
// use their own channel and a full-screen notification with Answer / Decline.

import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter_local_notifications/flutter_local_notifications.dart';

import 'call_action_tag.dart';
import 'push.dart' show notificationActionBackground;

const _channelId = 'messages';
/// Messages sent without sound. Android 8+ ties sound and vibration to the channel.
const _quietChannelId = 'messages_quiet';
const _callChannelId = 'calls';
/// One call rings at a time.
const _callNotificationId = 2;
/// Notifications that say what goes on right now, not what was received: an incoming call, and
/// the foreground services of the Android app (CallService, TransferService, KeepAliveService
/// and AutoAnswerService.kt).
const _ongoingNotificationIds = {_callNotificationId, 7301, 7302, 7303, 7304};

/// Of the notifications showing on Android, those that opening the app lock clears.
@visibleForTesting
List<ActiveNotification> notificationsToClear(List<ActiveNotification> shown) =>
    [for (final n in shown) if (n.id != null && !_ongoingNotificationIds.contains(n.id)) n];

/// Payload of a notification that opens the list of accounts on this phone.
const kProfilesPayload = 'profiles';
/// Payload of a notice from the server operator: opens the notices page (app/nav.dart). It goes
/// through [Notifications.onOpen] / [Notifications.launchConversation] like a conversation id.
const kNoticesPayload = 'notices';
/// One notification for the server's notices: a newer one replaces it, the page lists them all.
const _noticeNotificationId = 3;

class Notifications {
  Notifications._();

  static final Notifications instance = Notifications._();

  /// Disguised icon with neutral notifications (services/app_icon.dart): every notification
  /// gets this title and text instead of its own. Null: as given.
  static (String, String)? neutral;

  final _plugin = FlutterLocalNotificationsPlugin();
  bool _ready = false;

  /// Called with the conversation id when a notification is tapped.
  void Function(String conversationId)? onOpen;

  /// Conversation of the notification that launched the app, if any.
  String? launchConversation;

  /// Called with the action ("answer", "decline", or "" for a tap) of an incoming-call
  /// notification of ours (services/call_action_tag.dart).
  void Function(String action, String callId)? onCallAction;

  /// Called when a notification for another account on this phone is tapped.
  void Function()? onOpenProfiles;

  /// Incoming-call action that launched the app (action, call id), if any.
  (String, String)? launchCallAction;

  bool get supported => !kIsWeb && (Platform.isAndroid || Platform.isIOS || Platform.isLinux || Platform.isMacOS);

  @visibleForTesting
  void onResponse(NotificationResponse r) {
    final p = r.payload ?? '';
    if (p.startsWith(kCallPayload)) {
      // Any app can send this to our exported activity: without our tag it only opened the app
      // (a ringing call is on screen then, to be answered there).
      final call = CallActionTags.verify(p);
      if (call != null) onCallAction?.call(r.actionId ?? '', call.$1);
    } else if (p == kProfilesPayload) {
      onOpenProfiles?.call();
    } else if (p.isNotEmpty) {
      onOpen?.call(p);
    }
  }

  Future<void> init({String channelName = 'Messages', String callChannelName = 'Calls', String quietChannelName = 'Messages without sound'}) async {
    if (_ready || !supported) return;
    // Linux needs a D-Bus session (headless test machines have none).
    if (Platform.isLinux && (Platform.environment['DBUS_SESSION_BUS_ADDRESS'] ?? '').isEmpty) return;
    await CallActionTags.prepare();
    try {
      await _plugin.initialize(
        settings: InitializationSettings(
          android: const AndroidInitializationSettings('@mipmap/ic_launcher'),
          iOS: const DarwinInitializationSettings(
            requestAlertPermission: false,
            requestBadgePermission: false,
            requestSoundPermission: false,
          ),
          macOS: const DarwinInitializationSettings(),
          linux: const LinuxInitializationSettings(defaultActionName: 'Open'),
        ),
        onDidReceiveNotificationResponse: onResponse,
        // Decline on an incoming-call notification runs without opening the app.
        onDidReceiveBackgroundNotificationResponse: notificationActionBackground,
      );
      final android = _plugin.resolvePlatformSpecificImplementation<AndroidFlutterLocalNotificationsPlugin>();
      await android?.createNotificationChannel(AndroidNotificationChannel(
        _channelId,
        channelName,
        importance: Importance.high,
      ));
      // As visible as the other messages, without sound or vibration.
      await android?.createNotificationChannel(AndroidNotificationChannel(
        _quietChannelId,
        quietChannelName,
        importance: Importance.high,
        playSound: false,
        enableVibration: false,
      ));
      await android?.createNotificationChannel(AndroidNotificationChannel(
        _callChannelId,
        callChannelName,
        importance: Importance.max,
        sound: const UriAndroidNotificationSound('content://settings/system/ringtone'),
        audioAttributesUsage: AudioAttributesUsage.notificationRingtone,
      ));
      final launch = Platform.isAndroid || Platform.isIOS ? await _plugin.getNotificationAppLaunchDetails() : null;
      if (launch?.didNotificationLaunchApp == true) {
        final r = launch!.notificationResponse;
        final p = r?.payload;
        if (p != null && p.startsWith(kCallPayload)) {
          // Checked like in [onResponse].
          final call = CallActionTags.verify(p);
          if (call != null) launchCallAction = (r?.actionId ?? '', call.$1);
        } else if (p != null && p.isNotEmpty && p != kProfilesPayload) {
          // (A notification of another account: the app starts on the accounts list anyway.)
          launchConversation = p;
        }
      }
      _ready = true;
    } catch (e) {
      debugPrint('notifications unavailable: $e');
    }
  }

  /// Asks for the permission to show notifications (Android 13+, iOS).
  Future<bool> requestPermission() async {
    if (!_ready) return false;
    try {
      if (Platform.isAndroid) {
        final android = _plugin.resolvePlatformSpecificImplementation<AndroidFlutterLocalNotificationsPlugin>();
        return await android?.requestNotificationsPermission() ?? true;
      }
      if (Platform.isIOS) {
        final ios = _plugin.resolvePlatformSpecificImplementation<IOSFlutterLocalNotificationsPlugin>();
        return await ios?.requestPermissions(alert: true, badge: true, sound: true) ?? false;
      }
    } catch (_) {}
    return true;
  }

  /// Whether the system allows notifications (null when unknown).
  Future<bool?> enabled() async {
    if (!_ready) return null;
    try {
      if (Platform.isAndroid) {
        return await _plugin.resolvePlatformSpecificImplementation<AndroidFlutterLocalNotificationsPlugin>()?.areNotificationsEnabled();
      }
    } catch (_) {}
    return null;
  }

  int _idFor(String conversationId) => conversationId.hashCode & 0x7fffffff;

  /// [quiet]: the sender asked for no sound; no vibration either.
  Future<void> showMessage({
    required String conversationId,
    required String title,
    required String body,
    bool sound = true,
    bool quiet = false,
  }) async {
    if (quiet) sound = false;
    if (!_ready) return;
    try {
      await _plugin.show(
        id: _idFor(conversationId),
        title: (neutral ?? (title, body)).$1,
        body: (neutral ?? (title, body)).$2,
        payload: conversationId,
        notificationDetails: NotificationDetails(
          android: AndroidNotificationDetails(
            quiet ? _quietChannelId : _channelId,
            'Messages',
            importance: Importance.high,
            priority: Priority.high,
            playSound: sound,
            enableVibration: !quiet,
            category: AndroidNotificationCategory.message,
            // Lock screen: "Dialog" without title or text (the content is shown only once the
            // device is unlocked). With the preview off the content is generic anyway.
            visibility: NotificationVisibility.private,
          ),
          iOS: DarwinNotificationDetails(presentSound: sound, presentAlert: true, presentBanner: true),
          linux: LinuxNotificationDetails(suppressSound: !sound),
        ),
      );
    } catch (e) {
      debugPrint('notification failed: $e');
    }
  }

  /// A notice from the server operator (title names the server, see events.dart).
  Future<void> showNotice({required String title, required String body, bool sound = true}) async {
    if (!_ready) return;
    try {
      await _plugin.show(
        id: _noticeNotificationId,
        title: (neutral ?? (title, body)).$1,
        body: (neutral ?? (title, body)).$2,
        payload: kNoticesPayload,
        notificationDetails: NotificationDetails(
          android: AndroidNotificationDetails(
            _channelId,
            'Messages',
            importance: Importance.high,
            priority: Priority.high,
            playSound: sound,
            visibility: NotificationVisibility.private,
          ),
          iOS: DarwinNotificationDetails(presentSound: sound, presentAlert: true, presentBanner: true),
          linux: LinuxNotificationDetails(suppressSound: !sound),
        ),
      );
    } catch (e) {
      debugPrint('notification failed: $e');
    }
  }

  int _conferenceIdFor(String conversationId) => 'conference:$conversationId'.hashCode & 0x7fffffff;

  /// A conference starts soon or now (state/conferences.dart). The caller decides what [title]
  /// and [body] may say ("notification preview" off: no conference title). Tapping it opens the
  /// conference's conversation; a later reminder of the same conference replaces it.
  Future<void> showConferenceReminder({
    required String conversationId,
    required String title,
    required String body,
    bool sound = true,
  }) async {
    if (!_ready) return;
    try {
      await _plugin.show(
        id: _conferenceIdFor(conversationId),
        title: (neutral ?? (title, body)).$1,
        body: (neutral ?? (title, body)).$2,
        payload: conversationId,
        notificationDetails: NotificationDetails(
          android: AndroidNotificationDetails(
            _channelId,
            'Messages',
            importance: Importance.high,
            priority: Priority.high,
            playSound: sound,
            category: AndroidNotificationCategory.reminder,
            // Lock screen: no title or text until the device is unlocked, like messages.
            visibility: NotificationVisibility.private,
          ),
          iOS: DarwinNotificationDetails(presentSound: sound, presentAlert: true, presentBanner: true),
          linux: LinuxNotificationDetails(suppressSound: !sound),
        ),
      );
    } catch (e) {
      debugPrint('notification failed: $e');
    }
  }

  Future<void> cancelNotices() async {
    if (!_ready) return;
    try {
      await _plugin.cancel(id: _noticeNotificationId);
    } catch (_) {}
  }

  /// Generic notification without content (push in the background, test notification).
  /// [payload]: [kProfilesPayload] opens the accounts on this phone when tapped.
  Future<void> showSimple(String title, String body, {String? payload, bool quiet = false}) async {
    if (!_ready) return;
    try {
      await _plugin.show(
        id: 1,
        title: (neutral ?? (title, body)).$1,
        body: (neutral ?? (title, body)).$2,
        payload: payload,
        notificationDetails: NotificationDetails(
          android: AndroidNotificationDetails(quiet ? _quietChannelId : _channelId, 'Messages',
              importance: Importance.high,
              priority: Priority.high,
              playSound: !quiet,
              enableVibration: !quiet,
              visibility: NotificationVisibility.private),
          iOS: DarwinNotificationDetails(presentSound: quiet ? false : null),
        ),
      );
    } catch (_) {}
  }

  /// Incoming call (Android): rings on the calls channel, full screen over the lock screen,
  /// with Answer (opens the app) and Decline (handled in the background). [title] / [body]
  /// carry no caller identity unless notification previews are on.
  Future<void> showIncomingCall({
    required String callId,
    required String title,
    required String body,
    required String answerLabel,
    required String declineLabel,
  }) async {
    if (!_ready) return;
    try {
      await _plugin.show(
        id: _callNotificationId,
        title: (neutral ?? (title, body)).$1,
        body: (neutral ?? (title, body)).$2,
        payload: CallActionTags.payload(callId),
        notificationDetails: NotificationDetails(
          android: AndroidNotificationDetails(
            _callChannelId,
            'Calls',
            importance: Importance.max,
            priority: Priority.max,
            category: AndroidNotificationCategory.call,
            fullScreenIntent: true,
            ongoing: true,
            autoCancel: false,
            // The caller gives up after 45 s.
            timeoutAfter: 45000,
            audioAttributesUsage: AudioAttributesUsage.notificationRingtone,
            // FLAG_INSISTENT: the ringtone repeats until answered or cancelled.
            additionalFlags: Int32List.fromList(const [4]),
            visibility: NotificationVisibility.private,
            actions: [
              AndroidNotificationAction('decline', declineLabel, cancelNotification: true),
              AndroidNotificationAction('answer', answerLabel, showsUserInterface: true, cancelNotification: true),
            ],
          ),
          iOS: const DarwinNotificationDetails(presentSound: true, presentAlert: true, presentBanner: true),
        ),
      );
    } catch (e) {
      debugPrint('call notification failed: $e');
    }
  }

  Future<void> cancelCall() async {
    if (!_ready) return;
    try {
      await _plugin.cancel(id: _callNotificationId);
    } catch (_) {}
  }

  Future<void> cancelFor(String conversationId) async {
    if (!_ready) return;
    try {
      await _plugin.cancel(id: _idFor(conversationId));
      await _plugin.cancel(id: _conferenceIdFor(conversationId));
    } catch (_) {}
  }

  @visibleForTesting
  set ready(bool v) => _ready = v;

  /// A password (or the biometrics) was given to open an account: what was announced so far goes,
  /// whoever it names. The same whichever password it was, so that neither a notification of
  /// something the emergency password destroyed nor its absence tells anything. A ringing call
  /// and the notifications of running services stay.
  Future<void> clearShown() async {
    if (!_ready) return;
    final android = _plugin.resolvePlatformSpecificImplementation<AndroidFlutterLocalNotificationsPlugin>();
    // iOS: calls ring through CallKit, everything else goes (also the alerts of pushes).
    if (android == null) return cancelAll();
    try {
      for (final n in notificationsToClear(await android.getActiveNotifications())) {
        await android.cancel(id: n.id!, tag: n.tag);
      }
    } catch (_) {
      await cancelAll();
    }
  }

  Future<void> cancelAll() async {
    if (!_ready) return;
    try {
      await _plugin.cancelAll();
    } catch (_) {}
  }
}
