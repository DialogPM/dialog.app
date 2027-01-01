// Preferences kept on this device (like localStorage on desktop): visual direction, theme,
// language, notification options and the per-account app lock (plus its relock delay). Stored as JSON in the app's
// private data directory.

import 'dart:convert';
import 'dart:io';

import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../theme/tokens.dart';

/// "light" | "dark" | "auto" (follows the system), or the style "Monocrom" in one of its two
/// themes: "mono-light" | "mono-dark".
typedef ThemePref = String;

const List<ThemePref> kThemePrefs = ['light', 'dark', 'auto', 'mono-light', 'mono-dark'];

/// Whether [theme] is one of the two themes of the style "Monocrom".
bool isMonoTheme(ThemePref theme) => theme == 'mono-light' || theme == 'mono-dark';

/// Whether [theme] shows dark colors; [systemDark] answers for "auto".
bool isDarkTheme(ThemePref theme, {required bool systemDark}) =>
    theme == 'auto' ? systemDark : theme == 'dark' || theme == 'mono-dark';

/// The other one of light and dark, inside the style in use (the quick toggle of the first screens).
ThemePref toggledTheme(ThemePref theme, {required bool dark}) =>
    isMonoTheme(theme) ? (dark ? 'mono-light' : 'mono-dark') : (dark ? 'light' : 'dark');

const double kMinTextScale = 0.85;
const double kMaxTextScale = 1.3;

/// Launcher icons (services/app_icon.dart) that show the app as itself: the standard one and
/// its colour variants.
const List<String> kColorIcons = ['default', 'black', 'white', 'coral', 'violet'];

/// Launcher icons that show the app as something else, under a neutral name.
const List<String> kDisguiseIcons = ['weather', 'notes', 'calc', 'clock', 'calendar', 'compass'];

/// Every launcher icon, in the order of the chooser.
const List<String> kAppIcons = [...kColorIcons, ...kDisguiseIcons];

/// Whether [icon] is a disguise (neutral notifications go with these only).
bool isDisguiseIcon(String icon) => kDisguiseIcons.contains(icon);

/// App lock "lock again after the app was in the background" choices, in minutes (0 = only at start).
const List<int> kRelockChoicesMinutes = [0, 1, 5, 60];

/// copyWith: a nullable field that is not given keeps its value (null clears it).
const Object _keep = Object();

bool? _optBool(Object? v) => v is bool ? v : null;

Set<String> _codes(Object? v) => v is List ? v.whereType<String>().toSet() : const {};

class Prefs {
  const Prefs({
    this.direction = Direction.a,
    this.theme = 'auto',
    this.language,
    this.notifPreview = false,
    this.notifications = true,
    this.sound = true,
    this.soundInChat = true,
    this.lockedAccounts = const {},
    this.biometricAccounts = const {},
    this.setupPending = const {},
    this.textScale = 1.0,
    this.recentEmoji = const [],
    this.screenSecurity = true,
    this.incognitoKeyboard = true,
    this.batteryAsked = false,
    this.transferNoticeSeen = false,
    this.transferLimit = 0,
    this.voiceMask = false,
    this.callDenoise = false,
    this.callNoCapture = false,
    this.groupCallSpeakerView = false,
    this.relockAfterMinutes = 0,
    this.dndUntil = 0,
    this.callRatingCalls = 0,
    this.callRatingAskedAt = 0,
    this.callRatingTroubleAt = 0,
    this.storeReviewGoodCalls = 0,
    this.storeReviewAskedAt = 0,
    this.appIcon = 'default',
    this.neutralNotifications = false,
    this.accessibilityAnnounced = const {},
    this.callShowCaller,
    this.callSystemHistory,
    this.serverCallShowCaller,
    this.serverCallSystemHistory,
    this.chatSwipe = true,
    this.voiceText = false,
    this.voiceTextAuto = false,
    this.voiceTextDictation = true,
    this.voiceTextMicDictates = false,
    this.voiceTextWifiOnly = true,
    this.voiceTextLang,
    this.voiceTextSpeed,
    this.voiceTextFull,
    this.voiceTextLive,
    this.translateAuto = false,
    this.translateTo,
    this.translateSkip = const {},
    this.translateAlways = const {},
    this.translateOff = const {},
    this.translateAsked = const {},
    this.translateRecent = const [],
    this.translateButton = true,
    this.translateSpeed,
  });

  final Direction direction;
  final ThemePref theme;

  /// null = follow the system language.
  final String? language;

  /// Show the message text in notifications.
  final bool notifPreview;
  final bool notifications;
  final bool sound;
  final bool soundInChat;

  /// Account ids with the app lock enabled.
  final Set<String> lockedAccounts;

  /// Account ids whose app lock may also be opened with the phone's biometrics (off unless
  /// the user turned it on; mobile).
  final Set<String> biometricAccounts;

  /// New accounts whose first-run setup (name, username, appearance) is not done yet.
  final Set<String> setupPending;

  /// Font size (text scale factor, 0.85..1.3).
  final double textScale;

  /// Recently used emoji, most recent first.
  final List<String> recentEmoji;

  /// Block screenshots / screen recording and hide the content in the app switcher.
  final bool screenSecurity;

  /// Ask the keyboard not to learn from what is typed (Android).
  final bool incognitoKeyboard;

  /// The battery optimization exemption was offered once (Android).
  final bool batteryAsked;

  /// What a direct file transfer means was shown once and agreed to (state/transfers.dart).
  final bool transferNoticeSeen;

  /// The speed this device wants its direct file transfers held to, bytes per second (0: none).
  final int transferLimit;

  /// Anonymize the voice in voice messages (features/conversation/voice.dart).
  final bool voiceMask;

  /// AI noise reduction of the microphone in calls (services/voice_fx.dart).
  final bool callDenoise;

  /// One-to-one calls ask to be kept out of captures (state/call_privacy.dart).
  final bool callNoCapture;

  /// Group calls show the active speaker large (else a grid of everyone), as last chosen on
  /// the call screen.
  final bool groupCallSpeakerView;

  /// App lock: lock again after the app was in the background this long (minutes);
  /// 0 = only when the app starts (never while it keeps running).
  final int relockAfterMinutes;

  /// Mirror of the account's do not disturb end (ms, 0 = off; see state/dnd.dart), here so the
  /// background push handler can stay silent without starting the core.
  final int dndUntil;

  /// "Rate the call quality" (state/call_rating.dart): calls that could be rated since the
  /// question was last shown, and when it was last shown (ms, 0 = never).
  final int callRatingCalls;
  final int callRatingAskedAt;
  /// When the rating was last asked after a call that could not connect or dropped (ms, 0 =
  /// never): such calls ask at most once a day (state/call_rating.dart).
  final int callRatingTroubleAt;

  /// Calls rated with five stars so far, and when the store's review card was asked for
  /// (ms, 0 = never; asked once only): state/store_review.dart.
  final int storeReviewGoodCalls;
  final int storeReviewAskedAt;

  /// Launcher icon (services/app_icon.dart): one of [kAppIcons].
  final String appIcon;

  /// With a disguised icon: notifications are titled with the icon's name and say nothing else.
  final bool neutralNotifications;

  /// Apps with accessibility access (package names) the user was already told can read the
  /// screen (Android, state/accessibility_access.dart): each is announced once only.
  final Set<String> accessibilityAnnounced;

  /// "Show who is calling" and "Calls in the phone's call history" as the user chose them (null:
  /// not chosen, the server's default applies, else on; state/call_identity.dart).
  final bool? callShowCaller;
  final bool? callSystemHistory;

  /// The server's defaults for those two (`defaults` of its /v1/info, through the core), kept
  /// from the last connection so they apply before the app connects (null: the server does not say).
  final bool? serverCallShowCaller;
  final bool? serverCallSystemHistory;

  /// Swiping a chat in the list archives it or uncovers quick actions (features/chats/swipe_row.dart).
  final bool chatSwipe;

  /// Voice to text (state/voice_text.dart): on at all, received voice messages by themselves,
  /// dictation, and packs over Wi-Fi only.
  final bool voiceText;
  final bool voiceTextAuto;
  final bool voiceTextDictation;

  /// What a tap on the mic does, as last chosen in its menu: dictation (true) or a voice message.
  final bool voiceTextMicDictates;
  final bool voiceTextWifiOnly;

  /// The language spoken, as chosen (null: the app's own).
  final String? voiceTextLang;

  /// How the speed test of this phone went (state/voice_text.dart, [VoiceText]): "ok", "text"
  /// (fast enough for voice messages, not for dictation), or "below" and the version of the app
  /// that found it too slow. Anything else counts as not tested; "slow" and a version is what
  /// a test that could fail on a fast phone left behind.
  final String? voiceTextSpeed;

  /// What the last test measured: times faster than speech, for voice messages and for dictation.
  final double? voiceTextFull;
  final double? voiceTextLive;

  /// Translation of received messages (state/translate.dart): by themselves, from every language;
  /// and the language to translate into (null: the app's own).
  final bool translateAuto;
  final String? translateTo;

  /// Languages the user reads besides that one.
  final Set<String> translateSkip;

  /// Languages translated by themselves although [translateAuto] is off, and those that are not
  /// although it is on.
  final Set<String> translateAlways;
  final Set<String> translateOff;

  /// Languages for which "always translate?" was asked: once each.
  final Set<String> translateAsked;

  /// The languages last picked to translate a single message into, the latest first.
  final List<String> translateRecent;

  /// The small button under messages in another language.
  final bool translateButton;

  /// How the speed test went: "ok", or "below" and the version of the app that found this phone
  /// too slow. Anything else counts as not tested.
  final String? translateSpeed;

  Prefs copyWith({
    Direction? direction,
    ThemePref? theme,
    String? language,
    bool clearLanguage = false,
    bool? notifPreview,
    bool? notifications,
    bool? sound,
    bool? soundInChat,
    Set<String>? lockedAccounts,
    Set<String>? biometricAccounts,
    Set<String>? setupPending,
    double? textScale,
    List<String>? recentEmoji,
    bool? screenSecurity,
    bool? incognitoKeyboard,
    bool? batteryAsked,
    bool? transferNoticeSeen,
    int? transferLimit,
    bool? voiceMask,
    bool? callDenoise,
    bool? callNoCapture,
    bool? groupCallSpeakerView,
    int? relockAfterMinutes,
    int? dndUntil,
    int? callRatingCalls,
    int? callRatingAskedAt,
    int? callRatingTroubleAt,
    int? storeReviewGoodCalls,
    int? storeReviewAskedAt,
    String? appIcon,
    bool? neutralNotifications,
    Set<String>? accessibilityAnnounced,
    Object? callShowCaller = _keep,
    Object? callSystemHistory = _keep,
    Object? serverCallShowCaller = _keep,
    Object? serverCallSystemHistory = _keep,
    bool? chatSwipe,
    bool? voiceText,
    bool? voiceTextAuto,
    bool? voiceTextDictation,
    bool? voiceTextMicDictates,
    bool? voiceTextWifiOnly,
    String? voiceTextLang,
    String? voiceTextSpeed,
    double? voiceTextFull,
    double? voiceTextLive,
    bool? translateAuto,
    String? translateTo,
    Set<String>? translateSkip,
    Set<String>? translateAlways,
    Set<String>? translateOff,
    Set<String>? translateAsked,
    List<String>? translateRecent,
    bool? translateButton,
    String? translateSpeed,
  }) =>
      Prefs(
        direction: direction ?? this.direction,
        theme: theme ?? this.theme,
        language: clearLanguage ? null : (language ?? this.language),
        notifPreview: notifPreview ?? this.notifPreview,
        notifications: notifications ?? this.notifications,
        sound: sound ?? this.sound,
        soundInChat: soundInChat ?? this.soundInChat,
        lockedAccounts: lockedAccounts ?? this.lockedAccounts,
        biometricAccounts: biometricAccounts ?? this.biometricAccounts,
        setupPending: setupPending ?? this.setupPending,
        textScale: textScale ?? this.textScale,
        recentEmoji: recentEmoji ?? this.recentEmoji,
        screenSecurity: screenSecurity ?? this.screenSecurity,
        incognitoKeyboard: incognitoKeyboard ?? this.incognitoKeyboard,
        batteryAsked: batteryAsked ?? this.batteryAsked,
        transferNoticeSeen: transferNoticeSeen ?? this.transferNoticeSeen,
        transferLimit: transferLimit ?? this.transferLimit,
        voiceMask: voiceMask ?? this.voiceMask,
        callDenoise: callDenoise ?? this.callDenoise,
        callNoCapture: callNoCapture ?? this.callNoCapture,
        groupCallSpeakerView: groupCallSpeakerView ?? this.groupCallSpeakerView,
        relockAfterMinutes: relockAfterMinutes ?? this.relockAfterMinutes,
        dndUntil: dndUntil ?? this.dndUntil,
        callRatingCalls: callRatingCalls ?? this.callRatingCalls,
        callRatingAskedAt: callRatingAskedAt ?? this.callRatingAskedAt,
        callRatingTroubleAt: callRatingTroubleAt ?? this.callRatingTroubleAt,
        storeReviewGoodCalls: storeReviewGoodCalls ?? this.storeReviewGoodCalls,
        storeReviewAskedAt: storeReviewAskedAt ?? this.storeReviewAskedAt,
        appIcon: appIcon ?? this.appIcon,
        neutralNotifications: neutralNotifications ?? this.neutralNotifications,
        accessibilityAnnounced: accessibilityAnnounced ?? this.accessibilityAnnounced,
        callShowCaller: identical(callShowCaller, _keep) ? this.callShowCaller : callShowCaller as bool?,
        callSystemHistory: identical(callSystemHistory, _keep) ? this.callSystemHistory : callSystemHistory as bool?,
        serverCallShowCaller: identical(serverCallShowCaller, _keep) ? this.serverCallShowCaller : serverCallShowCaller as bool?,
        serverCallSystemHistory: identical(serverCallSystemHistory, _keep) ? this.serverCallSystemHistory : serverCallSystemHistory as bool?,
        chatSwipe: chatSwipe ?? this.chatSwipe,
        voiceText: voiceText ?? this.voiceText,
        voiceTextAuto: voiceTextAuto ?? this.voiceTextAuto,
        voiceTextDictation: voiceTextDictation ?? this.voiceTextDictation,
        voiceTextMicDictates: voiceTextMicDictates ?? this.voiceTextMicDictates,
        voiceTextWifiOnly: voiceTextWifiOnly ?? this.voiceTextWifiOnly,
        voiceTextLang: voiceTextLang ?? this.voiceTextLang,
        voiceTextSpeed: voiceTextSpeed ?? this.voiceTextSpeed,
        voiceTextFull: voiceTextFull ?? this.voiceTextFull,
        voiceTextLive: voiceTextLive ?? this.voiceTextLive,
        translateAuto: translateAuto ?? this.translateAuto,
        translateTo: translateTo ?? this.translateTo,
        translateSkip: translateSkip ?? this.translateSkip,
        translateAlways: translateAlways ?? this.translateAlways,
        translateOff: translateOff ?? this.translateOff,
        translateAsked: translateAsked ?? this.translateAsked,
        translateRecent: translateRecent ?? this.translateRecent,
        translateButton: translateButton ?? this.translateButton,
        translateSpeed: translateSpeed ?? this.translateSpeed,
      );

  Map<String, dynamic> toJson() => {
        'direction': direction == Direction.b ? 'B' : 'A',
        'theme': theme,
        'language': language,
        'notifPreview': notifPreview,
        'notifications': notifications,
        'sound': sound,
        'soundInChat': soundInChat,
        'lockedAccounts': lockedAccounts.toList(),
        'biometricAccounts': biometricAccounts.toList(),
        'setupPending': setupPending.toList(),
        'textScale': textScale,
        'recentEmoji': recentEmoji,
        'screenSecurity': screenSecurity,
        'incognitoKeyboard': incognitoKeyboard,
        'batteryAsked': batteryAsked,
        'transferNoticeSeen': transferNoticeSeen,
        'transferLimit': transferLimit,
        'voiceMask': voiceMask,
        'callDenoise': callDenoise,
        'callNoCapture': callNoCapture,
        'groupCallSpeakerView': groupCallSpeakerView,
        'relockAfterMinutes': relockAfterMinutes,
        'dndUntil': dndUntil,
        'callRatingCalls': callRatingCalls,
        'callRatingAskedAt': callRatingAskedAt,
        'callRatingTroubleAt': callRatingTroubleAt,
        'storeReviewGoodCalls': storeReviewGoodCalls,
        'storeReviewAskedAt': storeReviewAskedAt,
        'appIcon': appIcon,
        'neutralNotifications': neutralNotifications,
        'accessibilityAnnounced': accessibilityAnnounced.toList(),
        'callShowCaller': callShowCaller,
        'callSystemHistory': callSystemHistory,
        'serverCallShowCaller': serverCallShowCaller,
        'serverCallSystemHistory': serverCallSystemHistory,
        'chatSwipe': chatSwipe,
        'voiceText': voiceText,
        'voiceTextAuto': voiceTextAuto,
        'voiceTextDictation': voiceTextDictation,
        'voiceTextMicDictates': voiceTextMicDictates,
        'voiceTextWifiOnly': voiceTextWifiOnly,
        'voiceTextLang': voiceTextLang,
        'voiceTextSpeed': voiceTextSpeed,
        'voiceTextFull': voiceTextFull,
        'voiceTextLive': voiceTextLive,
        'translateAuto': translateAuto,
        'translateTo': translateTo,
        'translateSkip': translateSkip.toList(),
        'translateAlways': translateAlways.toList(),
        'translateOff': translateOff.toList(),
        'translateAsked': translateAsked.toList(),
        'translateRecent': translateRecent,
        'translateButton': translateButton,
        'translateSpeed': translateSpeed,
      };

  factory Prefs.fromJson(Map<String, dynamic> j) {
    final theme = j['theme'];
    return Prefs(
      direction: j['direction'] == 'B' ? Direction.b : Direction.a,
      theme: kThemePrefs.contains(theme) ? theme as String : 'auto',
      language: j['language'] is String ? j['language'] as String : null,
      notifPreview: j['notifPreview'] == true,
      notifications: j['notifications'] != false,
      sound: j['sound'] != false,
      soundInChat: j['soundInChat'] != false,
      lockedAccounts: j['lockedAccounts'] is List ? (j['lockedAccounts'] as List).map((e) => '$e').toSet() : const {},
      biometricAccounts: j['biometricAccounts'] is List ? (j['biometricAccounts'] as List).map((e) => '$e').toSet() : const {},
      setupPending: j['setupPending'] is List ? (j['setupPending'] as List).map((e) => '$e').toSet() : const {},
      textScale: j['textScale'] is num ? (j['textScale'] as num).toDouble().clamp(kMinTextScale, kMaxTextScale) : 1.0,
      recentEmoji: j['recentEmoji'] is List ? (j['recentEmoji'] as List).map((e) => '$e').toList() : const [],
      screenSecurity: j['screenSecurity'] != false,
      incognitoKeyboard: j['incognitoKeyboard'] != false,
      batteryAsked: j['batteryAsked'] == true,
      transferNoticeSeen: j['transferNoticeSeen'] == true,
      transferLimit: j['transferLimit'] is int ? j['transferLimit'] as int : 0,
      voiceMask: j['voiceMask'] == true,
      callDenoise: j['callDenoise'] == true,
      callNoCapture: j['callNoCapture'] == true,
      groupCallSpeakerView: j['groupCallSpeakerView'] == true,
      relockAfterMinutes: kRelockChoicesMinutes.contains(j['relockAfterMinutes']) ? j['relockAfterMinutes'] as int : 0,
      dndUntil: j['dndUntil'] is int ? j['dndUntil'] as int : 0,
      callRatingCalls: j['callRatingCalls'] is int ? j['callRatingCalls'] as int : 0,
      callRatingAskedAt: j['callRatingAskedAt'] is int ? j['callRatingAskedAt'] as int : 0,
      callRatingTroubleAt: j['callRatingTroubleAt'] is int ? j['callRatingTroubleAt'] as int : 0,
      storeReviewGoodCalls: j['storeReviewGoodCalls'] is int ? j['storeReviewGoodCalls'] as int : 0,
      storeReviewAskedAt: j['storeReviewAskedAt'] is int ? j['storeReviewAskedAt'] as int : 0,
      appIcon: kAppIcons.contains(j['appIcon']) ? j['appIcon'] as String : 'default',
      neutralNotifications: j['neutralNotifications'] == true,
      accessibilityAnnounced:
          j['accessibilityAnnounced'] is List ? (j['accessibilityAnnounced'] as List).map((e) => '$e').toSet() : const {},
      callShowCaller: _optBool(j['callShowCaller']),
      callSystemHistory: _optBool(j['callSystemHistory']),
      serverCallShowCaller: _optBool(j['serverCallShowCaller']),
      serverCallSystemHistory: _optBool(j['serverCallSystemHistory']),
      chatSwipe: j['chatSwipe'] != false,
      voiceText: j['voiceText'] == true,
      voiceTextAuto: j['voiceTextAuto'] == true,
      voiceTextDictation: j['voiceTextDictation'] != false,
      voiceTextMicDictates: j['voiceTextMicDictates'] == true,
      voiceTextWifiOnly: j['voiceTextWifiOnly'] != false,
      voiceTextLang: j['voiceTextLang'] is String ? j['voiceTextLang'] as String : null,
      voiceTextSpeed: j['voiceTextSpeed'] is String ? j['voiceTextSpeed'] as String : null,
      voiceTextFull: j['voiceTextFull'] is num ? (j['voiceTextFull'] as num).toDouble() : null,
      voiceTextLive: j['voiceTextLive'] is num ? (j['voiceTextLive'] as num).toDouble() : null,
      translateAuto: j['translateAuto'] == true,
      translateTo: j['translateTo'] is String ? j['translateTo'] as String : null,
      translateSkip: _codes(j['translateSkip']),
      translateAlways: _codes(j['translateAlways']),
      translateOff: _codes(j['translateOff']),
      translateAsked: _codes(j['translateAsked']),
      translateRecent: _codes(j['translateRecent']).toList(),
      translateButton: j['translateButton'] != false,
      translateSpeed: j['translateSpeed'] is String ? j['translateSpeed'] as String : null,
    );
  }
}

/// Where the preferences are stored; set at startup.
String? prefsFilePath;

Prefs loadPrefs() {
  final path = prefsFilePath;
  if (path == null) return const Prefs();
  try {
    final f = File(path);
    if (f.existsSync()) return Prefs.fromJson(Map<String, dynamic>.from(jsonDecode(f.readAsStringSync()) as Map));
  } catch (_) {}
  return const Prefs();
}

class PrefsNotifier extends Notifier<Prefs> {
  @override
  Prefs build() => loadPrefs();

  void update(Prefs Function(Prefs p) fn) {
    state = fn(state);
    final path = prefsFilePath;
    if (path == null) return;
    try {
      File(path).writeAsStringSync(jsonEncode(state.toJson()));
    } catch (_) {}
  }

  /// Picking a direction leaves the style "Monocrom", which has its own layout (as on desktop).
  void setDirection(Direction d) => update((p) => p.copyWith(
        direction: d,
        theme: p.theme == 'mono-light' ? 'light' : (p.theme == 'mono-dark' ? 'dark' : p.theme),
      ));
  void setTheme(ThemePref t) => update((p) => p.copyWith(theme: t));
  void setLanguage(String? code) => update((p) => code == null ? p.copyWith(clearLanguage: true) : p.copyWith(language: code));

  void setTextScale(double v) => update((p) => p.copyWith(textScale: v.clamp(kMinTextScale, kMaxTextScale)));

  void addRecentEmoji(String e) => update((p) => p.copyWith(recentEmoji: [e, ...p.recentEmoji.where((x) => x != e)].take(24).toList()));

  void setLock(String accountId, bool enabled) => update((p) {
        final s = {...p.lockedAccounts};
        enabled ? s.add(accountId) : s.remove(accountId);
        // A lock starts without biometrics, also when they were allowed before for locked chats.
        return p.copyWith(lockedAccounts: s, biometricAccounts: {...p.biometricAccounts}..remove(accountId));
      });

  /// The account was deleted from this phone: nothing here names it any more.
  void forgetAccount(String accountId) => update((p) => p.copyWith(
        lockedAccounts: {...p.lockedAccounts}..remove(accountId),
        biometricAccounts: {...p.biometricAccounts}..remove(accountId),
        setupPending: {...p.setupPending}..remove(accountId),
      ));

  /// App lock of [accountId]: may it also be opened with the phone's biometrics?
  void setLockBiometrics(String accountId, bool enabled) => update((p) {
        final s = {...p.biometricAccounts};
        enabled ? s.add(accountId) : s.remove(accountId);
        return p.copyWith(biometricAccounts: s);
      });
}

final prefsProvider = NotifierProvider<PrefsNotifier, Prefs>(PrefsNotifier.new);
