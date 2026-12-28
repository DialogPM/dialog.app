// The findings of "Why am I not getting messages?" (features/settings/delivery_page.dart): what
// the phone (services/delivery_check.dart) and the app say, turned into a list of checks.

import '../core/models.dart';
import '../services/delivery_check.dart';

enum DeliveryStatus {
  /// Holds back messages or calls.
  problem,

  /// Worth knowing: may delay them, is the user's own choice, or cannot be read by the app.
  note,
  ok,
}

/// How pushes reach this phone.
enum DeliveryPush {
  /// The server has this device's push token.
  ok,

  /// Push works here but the server does not have the token (yet).
  unregistered,

  /// No Google services: the app stays connected by itself (services/keep_alive.dart).
  noGoogle,

  /// This build has no push.
  unavailable,
}

/// What the button of a finding does.
enum DeliveryAction {
  notifications,
  messagesChannel,
  callsChannel,
  battery,
  appInfo,
  dataSaver,
  fullScreen,
  doNotDisturb,
  vendor,
  // Settings of the app itself.
  showNotifications,
  appDndOff,
  profileOff,
}

/// What the app itself knows.
class DeliveryApp {
  const DeliveryApp({
    required this.connection,
    this.push = DeliveryPush.ok,
    this.showNotifications = true,
    this.dnd = false,
    this.profile,
    this.mutedChats = 0,
  });

  /// See [ConnectionState].
  final ConnectionState connection;
  final DeliveryPush push;

  /// "Show notifications" in the app's settings.
  final bool showNotifications;

  /// The app's own do not disturb is on.
  final bool dnd;

  /// Name of the notification profile that is on.
  final String? profile;
  final int mutedChats;
}

/// One check. [title] and [text] are translation keys, both given [args].
class DeliveryFinding {
  const DeliveryFinding(this.status, this.title, this.text, {this.action, this.args = const {}});

  final DeliveryStatus status;
  final String title;
  final String text;
  final DeliveryAction? action;
  final Map<String, Object> args;
}

const _k = 'mobile.delivery';
const _fine = '$_k.fine';

/// The checks: problems first, then notes, then what is fine. What the phone could not tell is
/// left out.
List<DeliveryFinding> deliveryFindings(DeliverySystem s, DeliveryApp a) {
  final out = <DeliveryFinding>[];
  void add(DeliveryStatus status, String title, String text, {DeliveryAction? action, Map<String, Object> args = const {}}) =>
      out.add(DeliveryFinding(status, title, text, action: action, args: args));

  /// A setting that must be [good]; nothing when unknown.
  void check(bool? good, String title, String bad, DeliveryAction? action, {String fine = _fine, DeliveryStatus status = DeliveryStatus.problem}) {
    if (good == null) return;
    good ? add(DeliveryStatus.ok, title, fine) : add(status, title, bad, action: action);
  }

  void channel(ChannelState? c, String title, DeliveryAction action) {
    if (c == null) return;
    check(c == ChannelState.ok, title, c == ChannelState.off ? '$_k.channelOff' : '$_k.channelSilent', action);
  }

  switch (a.connection) {
    case 'online':
      add(DeliveryStatus.ok, '$_k.connection', _fine);
    case 'connecting':
      add(DeliveryStatus.note, '$_k.connection', 'connection.connecting');
    default:
      add(DeliveryStatus.problem, '$_k.connection', connectionKey(a.connection));
  }
  check(s.notifications, 'settings.notifications.title', 'mobile.notificationsDenied', DeliveryAction.notifications);
  check(a.showNotifications, 'mobile.notifications', 'mobile.notificationsHint', DeliveryAction.showNotifications);
  // With every notification blocked, the kinds of notifications say nothing more.
  if (s.notifications != false) {
    channel(s.messagesChannel, '$_k.messages', DeliveryAction.messagesChannel);
    channel(s.callsChannel, 'call.incomingTitle', DeliveryAction.callsChannel);
    check(s.style, '$_k.style', '$_k.styleOff', DeliveryAction.notifications);
  }
  switch (a.push) {
    case DeliveryPush.ok:
      add(DeliveryStatus.ok, 'mobile.push', 'mobile.pushOn');
    case DeliveryPush.unregistered:
      add(DeliveryStatus.problem, 'mobile.push', '$_k.tokenMissing');
    case DeliveryPush.noGoogle:
      add(DeliveryStatus.note, 'mobile.push', 'mobile.pushNoGoogle');
    case DeliveryPush.unavailable:
      add(DeliveryStatus.problem, 'mobile.push', 'mobile.pushOff');
  }
  check(s.batteryExempt, 'mobile.battery.row', 'mobile.battery.limited', DeliveryAction.battery, fine: 'mobile.battery.exempt');
  check(_not(s.backgroundRestricted), '$_k.background', '$_k.backgroundOff', DeliveryAction.appInfo);
  check(_not(s.dataSaver), '$_k.dataSaver', '$_k.dataSaverOn', DeliveryAction.dataSaver);
  check(s.fullScreen, 'mobile.autoAnswer.fullScreenTitle', '$_k.fullScreenOff', DeliveryAction.fullScreen);
  check(s.backgroundRefresh, '$_k.refresh', '$_k.refreshOff', DeliveryAction.appInfo);
  // iOS has no page an app may open for Low Power Mode.
  check(_not(s.lowPower), '$_k.lowPower', '$_k.lowPowerOn', null, status: DeliveryStatus.note);
  check(_not(s.doNotDisturb), '$_k.phoneDnd', '$_k.phoneDndOn', DeliveryAction.doNotDisturb);
  check(!a.dnd, 'dnd.title', 'dnd.hint', DeliveryAction.appDndOff);
  final profile = a.profile;
  if (profile == null) {
    add(DeliveryStatus.ok, 'notifProfiles.title', _fine);
  } else {
    add(DeliveryStatus.problem, 'notifProfiles.title', '$_k.profileOn', action: DeliveryAction.profileOff, args: {'name': profile});
  }
  if (a.mutedChats > 0) add(DeliveryStatus.note, '$_k.muted', 'settings.notifications.mutedHint', args: {'count': a.mutedChats});
  final vendor = s.vendor;
  if (vendor != null) add(DeliveryStatus.note, '$_k.vendor', '$_k.vendorText', action: DeliveryAction.vendor, args: {'brand': vendor});
  return [
    for (final status in DeliveryStatus.values) ...out.where((f) => f.status == status),
  ];
}

bool? _not(bool? v) => v == null ? null : !v;
