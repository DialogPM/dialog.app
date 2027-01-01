// What the phone's system knows about languages (channel "dialog/device", DialogActivity.kt and
// AppDelegate.swift): their names in the language of the app, and on iOS which language a text
// is in, judged by the system on the phone itself.

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart' show StringCharacters;

import '../l10n/i18n.dart';

const _channel = MethodChannel('dialog/device');

/// By the language they are written in.
final _names = <String, Map<String, String>>{};
final _asked = <String>{};

/// The name of [code] in the language of the app, as the system writes it inside a sentence;
/// until the system answered, and where it does not know it, the language's own name.
String languageName(String code) =>
    _names[currentLanguage]?[code] ?? kLanguages.where((l) => l.code == code).firstOrNull?.label ?? code;

/// The same as a title: with a capital where the script has them.
String languageTitle(String code) => capitalized(languageName(code));

String capitalized(String s) => s.isEmpty ? s : s.characters.first.toUpperCase() + s.characters.skip(1).string;

/// Asks the system for the names in the language of the app, once for each. Never throws.
Future<void> loadLanguageNames() async {
  final lang = currentLanguage;
  if (!_asked.add(lang)) return;
  try {
    final names = await _channel.invokeMapMethod<String, String>('languageNames', {
      'in': lang,
      'of': [for (final l in kLanguages) l.code],
    });
    if (names != null) _names[lang] = {for (final e in names.entries) if (e.value.trim().isNotEmpty && e.value != e.key) e.key: e.value};
  } catch (_) {
    // The languages' own names stay.
  }
}

/// How likely each language is for [text] by the word of iOS; null elsewhere.
Future<Map<String, double>?> systemLanguagesOf(String text) async {
  if (defaultTargetPlatform != TargetPlatform.iOS || text.isEmpty) return null;
  try {
    return await _channel.invokeMapMethod<String, double>('languagesOf', text);
  } catch (_) {
    return null;
  }
}

@visibleForTesting
void debugResetLanguageNames() {
  _names.clear();
  _asked.clear();
}
