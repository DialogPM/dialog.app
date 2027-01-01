// The licences of what the app is built with. Flutter collects those of its packages by itself;
// what comes with voice to text (crates/voice-text) and with translation (crates/translate-text) is
// added here.

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../app/globals.dart';

bool _added = false;

void showLicences(BuildContext context) {
  if (!_added) {
    _added = true;
    LicenseRegistry.addLicense(_voiceText);
    LicenseRegistry.addLicense(_translation);
  }
  showLicensePage(context: context, applicationVersion: kAppVersion);
}

Stream<LicenseEntry> _voiceText() async* {
  final apache = await rootBundle.loadString('assets/licenses/apache-2.0.txt');
  yield LicenseEntryWithLineBreaks(
    const ['tinyasr', 'tinyasr language packs'],
    'https://github.com/dkaraush/tinyasr\n\nThe language packs were trained mainly on YODAS v3 (CC BY 3.0, https://creativecommons.org/licenses/by/3.0/).\n\n$apache',
  );
  yield LicenseEntryWithLineBreaks(const ['Silero VAD'], await rootBundle.loadString('assets/licenses/silero-vad.txt'));
  yield const LicenseEntryWithLineBreaks(
    ['Symphonia'],
    'Audio decoding by Symphonia, unmodified, under the Mozilla Public License 2.0.\n\n'
    'Source: https://github.com/pdeljanov/Symphonia\nLicence: https://www.mozilla.org/MPL/2.0/',
  );
}

Stream<LicenseEntry> _translation() async* {
  yield const LicenseEntryWithLineBreaks(
    ['fxtranslate'],
    'The translation engine, by Greg Tatum, changed for this app, under the Mozilla Public License 2.0.\n\n'
    'Source: https://github.com/gregtatum/translations, version 0.5.1; the source of the changed files is available from the makers of this app on request.\n'
    'Licence: https://www.mozilla.org/MPL/2.0/',
  );
  yield const LicenseEntryWithLineBreaks(
    ['Firefox translation models'],
    'The language files that translate on the phone, by Mozilla and contributors, unmodified, under the Mozilla Public License 2.0.\n\n'
    'Source: https://github.com/mozilla/translations\nLicence: https://www.mozilla.org/MPL/2.0/',
  );
  yield LicenseEntryWithLineBreaks(const ['gemmology'], await rootBundle.loadString('assets/licenses/gemmology.txt'));
  yield LicenseEntryWithLineBreaks(const ['xsimd'], await rootBundle.loadString('assets/licenses/xsimd.txt'));
  yield const LicenseEntryWithLineBreaks(
    ['fastText language identification model'],
    'The file that tells languages apart (lid.176.ftz), unmodified, by A. Joulin, E. Grave, P. Bojanowski and T. Mikolov, '
    'under the Creative Commons Attribution-ShareAlike 3.0 licence.\n\n'
    'Source: https://fasttext.cc/docs/en/language-identification.html\nLicence: https://creativecommons.org/licenses/by-sa/3.0/',
  );
}
