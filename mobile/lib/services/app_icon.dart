// Disguised launcher icon (settings > Privacy > App icon): the app can show on the home screen
// as a neutral weather, notes or calculator icon (artwork: tool/gen_disguise_icons.py).
//
// Android (DialogActivity.kt, channel "dialog/icon"): one activity-alias per icon in the
// manifest, exactly one enabled with PackageManager; the alias of the standard icon keeps the
// old component name (.MainActivity) so home-screen shortcuts survive updates. The label
// changes with the icon; the launcher may take a moment, and a home-screen shortcut of the old
// icon may disappear and have to be added again. The system settings still name the app.
//
// iOS (AppDelegate.swift, same channel): alternate icons of the asset catalog with
// setAlternateIconName. iOS always shows its own alert when the icon changes, and the name
// under the icon cannot change.

import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

import '../l10n/i18n.dart';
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

/// Title and text of every notification while [neutral] is on with a disguised [icon] (the
/// icon's name and a sentence that says nothing), or null to leave notifications as they are.
(String, String)? neutralNotificationText(String lang, String icon, bool neutral) {
  if (!neutral || icon == 'default') return null;
  return (translate(lang, 'mobile.disguise.$icon'), translate(lang, 'mobile.disguise.notifBody'));
}

/// Applies [neutralNotificationText] to the notifications shown from now on (this isolate).
void applyNotificationDisguise(String lang, String icon, bool neutral) {
  Notifications.neutral = neutralNotificationText(lang, icon, neutral);
}
