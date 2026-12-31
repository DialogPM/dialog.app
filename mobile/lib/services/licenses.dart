// The licences of what the app is built with. Flutter collects those of its packages by itself;
// what comes with voice to text (crates/voice-text) is added here.

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../app/globals.dart';

bool _added = false;

void showLicences(BuildContext context) {
  if (!_added) {
    _added = true;
    LicenseRegistry.addLicense(_voiceText);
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
