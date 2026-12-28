// Launcher icon (settings > Privacy > App icon): the app can show on the home screen with its own
// icon in another colour (black, white, coral, violet), still under its own name, or disguised
// as a neutral weather, notes, calculator, clock, calendar or compass icon (artwork:
// tool/gen_disguise_icons.py). Only the disguises go with neutral notifications.
//
// Android (DialogActivity.kt, channel "dialog/icon"): one activity-alias per icon in the
// manifest, exactly one enabled with PackageManager; the alias of the standard icon keeps the
// old component name (.MainActivity) so home-screen shortcuts survive updates. The label
// changes with a disguise; the launcher may take a moment, and a home-screen shortcut of the old
// icon may disappear and have to be added again. The system settings still name the app.
//
// iOS (AppDelegate.swift, same channel): alternate icons of the asset catalog with
// setAlternateIconName. iOS always shows its own alert when the icon changes, and the name
// under the icon cannot change.

import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

import '../l10n/i18n.dart';
import '../state/prefs.dart' show isDisguiseIcon;
import 'notifications.dart';

const _channel = MethodChannel('dialog/icon');

bool get appIconSupported => !kIsWeb && (Platform.isAndroid || Platform.isIOS);

/// The icon in use, as the system reports it ("default" when unknown).
Future<String> currentAppIcon() async {
  if (!appIconSupported) return 'default';
  try {
    return await _channel.invokeMethod<String>('get') ?? 'default';
  } catch (_) {
    return 'default';
  }
}

/// Switches the launcher icon. Throws when the system refuses (the icon stays as it was).
Future<void> setAppIcon(String name) async {
  if (!appIconSupported) return;
  await _channel.invokeMethod<void>('set', name);
}

/// Key of the name of [icon] in the settings (a disguise shows under the same name on Android).
String appIconLabelKey(String icon) => switch (icon) {
      'black' || 'white' => 'annotate.colors.$icon',
      _ => 'mobile.disguise.$icon',
    };

/// Title and text of every notification while [neutral] is on with a disguised [icon] (the
/// icon's name and a sentence that says nothing), or null to leave notifications as they are.
(String, String)? neutralNotificationText(String lang, String icon, bool neutral) {
  if (!neutral || !isDisguiseIcon(icon)) return null;
  return (translate(lang, 'mobile.disguise.$icon'), translate(lang, 'mobile.disguise.notifBody'));
}

/// Applies [neutralNotificationText] to the notifications shown from now on (this isolate).
void applyNotificationDisguise(String lang, String icon, bool neutral) {
  Notifications.neutral = neutralNotificationText(lang, icon, neutral);
}
