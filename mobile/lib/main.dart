// Dialog mobile: startup. Reads the preferences and runs the app, then starts the Rust core
// (flutter_rust_bridge), notifications, calls and optional push behind the splash
// (app/startup.dart has the order).

import 'services/screen_capture.dart';
import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:intl/date_symbol_data_local.dart';
import 'package:path_provider/path_provider.dart';

import 'app/app.dart';
import 'services/remote_wipe.dart';
import 'app/globals.dart';
import 'app/startup.dart';
import 'core/backend.dart';
import 'l10n/i18n.dart';
import 'services/device_class.dart';
import 'services/media.dart';
import 'services/notifications.dart';
import 'services/push.dart';
import 'services/secret_store.dart';
import 'services/app_icon.dart' show applyNotificationDisguise;
import 'services/security.dart';
import 'src/rust/api/core.dart' as core;
import 'src/rust/frb_generated.dart';
import 'state/actions.dart';
import 'state/background.dart' show pushAvailabilityKnown;
import 'state/call_identity.dart';
import 'state/call_system.dart';
import 'state/events.dart';
import 'state/phone_confirm.dart';
import 'state/phone_confirm_engine.dart';
import 'state/stories.dart';
import 'state/stories_engine.dart';
import 'state/prefs.dart';
import 'state/push_handling.dart';
import 'state/system_call_back.dart';
import 'state/translate.dart';
import 'state/voice_text.dart';
import 'app/nav.dart';
import 'services/share_in.dart';
import 'services/user_links.dart';

const _dbKeyName = 'chatapp_db_key';

/// Removes the database key stored by older versions. No key is kept by the OS (keystore or
/// file): the local data is written to disk only once locked with the account password
/// (chat-core local_lock.rs). Done a while after the start: the keystore is slow on some phones.
Future<void> _removeOldDbKey(String dir) async {
  try {
    await const FlutterSecureStorage().delete(key: _dbKeyName);
  } catch (_) {}
  try {
    final old = File('$dir/.db_key');
    if (old.existsSync()) old.deleteSync();
  } catch (_) {}
}

Future<void> main() async {
  // Release builds write nothing to the system log (logcat / os_log can be read by other tools).
  if (kReleaseMode) debugPrint = (String? message, {int? wrapWidth}) {};
  WidgetsFlutterBinding.ensureInitialized();
  container = ProviderContainer();
  try {
    // The preferences come before the first frame, which has their theme and language.
    final dir = await getApplicationSupportDirectory();
    dir.createSync(recursive: true);
    dataDir = dir.path;
    prefsFilePath = '$dataDir/prefs.json';
    final startPrefs = container.read(prefsProvider);
    currentLanguage = startPrefs.language ?? systemLanguage();
    unawaited(applyScreenSecurity(startPrefs.screenSecurity));
    applyNotificationDisguise(currentLanguage, startPrefs.appIcon, startPrefs.neutralNotifications);
  } catch (e, st) {
    debugPrint('startup failed: $e\n$st');
    startup.fail(e);
  }
  runApp(UncontrolledProviderScope(container: container, child: const ChatApp()));
  if (startup.error == null) await startup.run(startCore: _startCore, startServices: _startServices, open: _open);
}

Future<void> _startCore() async {
  // iOS data protection: the database and media are encrypted by the core with a key derived
  // from the password; they stay readable after the first unlock since calls (audio background
  // mode) and push keep the app working while the screen is locked.
  unawaited(protectDirectory(dataDir, 'untilFirstAuth'));
  // Temporary plaintext files (picked copies, decrypted copies, exports) never outlive a run.
  unawaited(wipeAppTemp());
  await RustLib.init();
  Future<String> invoke(String cmd, String req) => core.invoke(cmd: cmd, reqJson: req);
  // A phone short of memory: smaller caches, and the core is told before it starts.
  await detectDeviceClass();
  await applyDeviceClass(invoke);
  // Every locale bundled with intl: dates follow the language chosen in the app.
  await initializeDateFormatting();
  // Subscribe to events before the core starts so that nothing is missed. The stream stays
  // the same across account switches: only the active profile's core forwards its events.
  backend = Backend(invoke, core.events(), secrets: const SystemSecretStorage());
  stories = EngineStoriesSource(backend);
  phoneConfirm = EnginePhoneConfirmSource(backend);
  startEventBridge();
  // Starts on the start screen (a blank profile). The accounts saved on this phone live in
  // dataDir/profiles/<id>/; an account of a version before profiles stays in dataDir itself
  // as the profile "default" (chat-core profiles.rs, state/profiles.dart).
  await core.startCore(
    // The core has no use for a key here (rust/src/api/core.rs, BridgeConfig).
    config: core.BridgeConfig(dataDir: dataDir, dbKeyHex: '', defaultServerUrl: kDefaultServer, platform: corePlatform),
  );
}

Future<void> _startServices() async {
  await Notifications.instance.init(channelName: tr('settings.notifications.title'), callChannelName: tr('call.incomingTitle'), quietChannelName: tr('mobile.silent.sent'));
  Notifications.instance.onOpen = openChatFromNotification;
  // Pushes, notification actions and CallKit (no-ops without Firebase / VoIP credentials).
  initPushHandling();
  // Android: foreground service + proximity lock while a call is in progress.
  initCallSystem();
  // "Show who is calling" / "Calls in the phone's call history", and calls placed from the
  // phone's call history (before the VoIP bridge starts: it hands over what started the app).
  initCallIdentity();
  systemCallBack.start();
  await Push.instance.init();
  // Username links (https://dialog.pm/@name) that open the app.
  unawaited(userLinks.start());
  // Text and files shared from other apps (Android).
  unawaited(shareIn.start());
  // Screenshot notices of view-once and disappearing messages (iOS, Android 14+).
  startScreenCaptureNotices();
  onSessionStarted = sessionStarted;
}

void _open() {
  unawaited(bootstrap());
  startRemoteWipeWatcher();
  // Which languages voice to text has on this phone (nothing when it is off).
  unawaited(voiceText.start());
  // And translation.
  unawaited(translation.start());
  // Firebase, which nothing on screen waits for (services/push.dart: what needs it does).
  unawaited(Push.instance.startFirebase().then((_) => pushAvailabilityKnown()));
  Timer(const Duration(seconds: 10), () => unawaited(_removeOldDbKey(dataDir)));
}
