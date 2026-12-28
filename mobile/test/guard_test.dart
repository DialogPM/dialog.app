// Protection under pressure on the phone: the parsing of the guard's answers, when a hidden
// account closes by itself, the disguised icon's preferences and neutral notifications.

import 'dart:convert';
import 'dart:io';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/features/settings/disguise_card.dart';
import 'package:chatapp/features/settings/guard_card.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/services/app_icon.dart';
import 'package:chatapp/state/hidden_close.dart';
import 'package:chatapp/state/prefs.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';
import 'package:chatapp/widgets/ui.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('guard answers parse, and never carry whether an emergency password is set', () {
    final g = GuardSettings.fromJson({'max_attempts': 5, 'wipe': 'all', 'options': [0, 3, 5, 10, 20]});
    expect((g.maxAttempts, g.wipe), (5, 'all'));
    expect(g.options, [0, 3, 5, 10, 20]);
    // Anything unexpected falls back to the safe reading: off, hidden accounts only.
    final odd = GuardSettings.fromJson({'wipe': 'everything'});
    expect((odd.maxAttempts, odd.wipe), (0, 'hidden'));
    // The emergency password deletes every conversation only when that was chosen.
    expect((g.duressAll, odd.duressAll), (false, false));
    expect(GuardSettings.fromJson({'duress_all': true}).duressAll, true);
    final r = AppUnlock.fromJson({'unlocked': true, 'closed': false});
    expect((r.unlocked, r.closed), (true, false));
    expect(AppUnlock.fromJson({}).unlocked, false);
    final hc = HiddenClose.fromJson({'policy': 'lock', 'options': ['bg0', 'bg60', 'bg300', 'lock', 'manual']});
    expect((hc.policy, hc.options.length), ('lock', 5));
  });

  test('a hidden account closes after its time in the background, a listed one never', () {
    expect(backgroundSeconds('bg0'), 0);
    expect(backgroundSeconds('bg60'), 60);
    expect(backgroundSeconds('bg300'), 300);
    expect(backgroundSeconds('lock'), isNull);
    expect(backgroundSeconds('manual'), isNull);
    expect(closesAfter(true, 'bg0', Duration.zero), true);
    expect(closesAfter(true, 'bg60', const Duration(seconds: 59)), false);
    expect(closesAfter(true, 'bg60', const Duration(seconds: 60)), true);
    expect(closesAfter(true, 'bg300', const Duration(minutes: 4)), false);
    expect(closesAfter(true, 'manual', const Duration(days: 1)), false);
    expect(closesAfter(true, 'lock', const Duration(days: 1)), false);
    expect(closesAfter(false, 'bg0', const Duration(days: 1)), false, reason: 'listed accounts stay open');
    expect(closesOnLock(true, 'lock'), true);
    expect(closesOnLock(true, 'bg60'), false);
    expect(closesOnLock(false, 'lock'), false);
  });

  test('the disguised icon and neutral notifications are kept in the preferences', () {
    const p = Prefs();
    expect((p.appIcon, p.neutralNotifications), ('default', false));
    final j = p.copyWith(appIcon: 'notes', neutralNotifications: true).toJson();
    final back = Prefs.fromJson(j);
    expect((back.appIcon, back.neutralNotifications), ('notes', true));
    // An unknown icon (an older or newer build) reads as the standard one.
    expect(Prefs.fromJson({'appIcon': 'rocket'}).appIcon, 'default');
    expect(Prefs.fromJson({'appIcon': 3}).appIcon, 'default');
    for (final icon in kAppIcons) {
      expect(Prefs.fromJson(p.copyWith(appIcon: icon).toJson()).appIcon, icon);
    }
  });

  test('the colour variants are not disguises', () {
    expect(kAppIcons, ['default', 'black', 'white', 'coral', 'violet', 'weather', 'notes', 'calc', 'clock', 'calendar', 'compass']);
    expect(kAppIcons.where(isDisguiseIcon), ['weather', 'notes', 'calc', 'clock', 'calendar', 'compass']);
    expect(isDisguiseIcon('rocket'), false);
  });

  test('every icon is registered on both platforms and has its preview', () {
    String read(String path) => File(path).readAsStringSync();
    final manifest = read('android/app/src/main/AndroidManifest.xml');
    final activity = read('android/app/src/main/kotlin/pm/dialog/chat/DialogActivity.kt');
    final delegate = read('ios/Runner/AppDelegate.swift');
    final sets = RegExp(r'ASSETCATALOG_COMPILER_ALTERNATE_APPICON_NAMES = "([^"]*)"').allMatches(read('ios/Runner.xcodeproj/project.pbxproj')).map((m) => m[1]!.split(' ')).toList();
    expect(sets, hasLength(3));
    expect('android:targetActivity='.allMatches(manifest), hasLength(kAppIcons.length));
    expect(activity, contains('OWN_ICONS = setOf(${kColorIcons.map((i) => '"$i"').join(', ')})'));
    for (final icon in kAppIcons) {
      expect(File('assets/app_icons/$icon.png').existsSync(), true, reason: icon);
      if (icon == 'default') continue;
      final name = icon[0].toUpperCase() + icon.substring(1);
      expect(manifest, contains('android:name=".Launcher$name"'));
      expect(manifest.contains('@string/disguise_$icon"'), isDisguiseIcon(icon), reason: 'only a disguise has a name of its own: $icon');
      expect(activity, contains('"$icon" to "Launcher$name"'));
      expect(delegate, contains('"$icon": "AppIcon$name"'));
      expect(File('ios/Runner/Assets.xcassets/AppIcon$name.appiconset/icon-1024.png').existsSync(), true, reason: icon);
      for (final set in sets) {
        expect(set, contains('AppIcon$name'));
      }
    }
  });

  test('neutral notifications: the icon name and a sentence that says nothing', () {
    expect(neutralNotificationText('en', 'weather', false), isNull);
    expect(neutralNotificationText('en', 'default', true), isNull, reason: 'not with the standard icon');
    for (final icon in kColorIcons) {
      expect(neutralNotificationText('en', icon, true), isNull, reason: 'not with a colour variant: $icon');
    }
    for (final icon in kDisguiseIcons) {
      expect(neutralNotificationText('en', icon, true), isNotNull, reason: icon);
    }
    expect(neutralNotificationText('en', 'rocket', true), isNull, reason: 'not with an icon this build does not know');
    expect(neutralNotificationText('fr', 'compass', true)!.$1, 'Boussole');
    final (title, body) = neutralNotificationText('en', 'weather', true)!;
    expect(title, 'Weather');
    expect(body, 'You have a new notification');
    expect(neutralNotificationText('ro', 'calc', true)!.$1, 'Calculator');
    expect(neutralNotificationText('de', 'notes', true)!.$1, 'Notizen');
  });

  test('every language has the new strings', () {
    for (final lang in ['en', 'ro', 'it', 'de', 'es', 'fr', 'pt', 'nl', 'pl', 'tr', 'ru', 'uk', 'ar', 'fa', 'hi', 'id', 'vi', 'zh', 'zh-Hant', 'ja', 'ko', 'bn', 'bg', 'fi', 'ur', 'ms', 'cs', 'hr', 'sq', 'uz', 'el', 'hu', 'lv', 'am', 'th', 'he', 'sw', 'fil', 'ta', 'sv', 'da', 'nb', 'sk', 'sr-Latn', 'kk', 'te']) {
      for (final key in [
        'guard.title',
        'guard.duressLead',
        'guard.attemptsLead',
        'guard.scopeAllHint',
        'guard.hc.bg60',
        'guard.hc.lockHint',
        'mobile.disguise.colors',
        'mobile.disguise.neutralIcons',
        for (final icon in kAppIcons) appIconLabelKey(icon),
        'mobile.disguise.iosNote',
        'mobile.disguise.androidNote',
      ]) {
        expect(translate(lang, key), isNot(key), reason: '$lang $key');
      }
      expect(translate(lang, 'guard.attemptsN', count: 5), contains('5'), reason: lang);
    }
  });

  testWidgets('the icon chooser: two groups with previews, neutral notifications with a disguise only', (tester) async {
    container = ProviderContainer();
    prefsNotifier.update((p) => p.copyWith(appIcon: 'default', neutralNotifications: true));
    await tester.pumpWidget(UncontrolledProviderScope(
      container: container,
      child: MaterialApp(
        theme: buildTheme(ChatTokens.build(Direction.a, dark: false)),
        builder: (_, child) => L10n(lang: 'en', child: child!),
        home: const Scaffold(body: SingleChildScrollView(child: DisguiseCard())),
      ),
    ));
    await tester.pumpAndSettle();
    expect(find.text('Neutral notifications'), findsNothing);

    Future<void> choose(String current, String label) async {
      await tester.tap(find.text(current));
      await tester.pumpAndSettle();
      expect(find.text('COLORS'), findsOneWidget);
      expect(find.text('NEUTRAL ICONS'), findsOneWidget);
      expect(find.byType(Image), findsNWidgets(kAppIcons.length));
      await tester.ensureVisible(find.text(label).last);
      await tester.tap(find.text(label).last);
      await tester.ensureVisible(find.text('OK'));
      await tester.tap(find.text('OK'));
      await tester.pumpAndSettle();
    }

    await choose('$kBrandName (standard)', 'Compass');
    expect(container.read(prefsProvider).appIcon, 'compass');
    expect(find.text('Neutral notifications'), findsOneWidget);
    await choose('Compass', 'Coral');
    expect(container.read(prefsProvider).appIcon, 'coral');
    expect(find.text('Neutral notifications'), findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets('what the emergency password deletes: off until chosen, saved with the account password', (tester) async {
    final calls = <(String, Object?)>[];
    Map<String, dynamic> guard(bool all) => {'max_attempts': 0, 'wipe': 'hidden', 'options': [0, 3, 5], 'duress_all': all};
    container = ProviderContainer();
    backend = Backend((cmd, req) async {
      calls.add((cmd, jsonDecode(req)));
      switch (cmd) {
        case 'guard_get':
          return jsonEncode(guard(false));
        case 'guard_set_duress_all':
          final r = jsonDecode(req) as Map<String, dynamic>;
          if (r['password'] != 'right') throw 'invalid_password: wrong password';
          return jsonEncode(guard(r['all'] == true));
      }
      return 'null';
    }, const Stream.empty());
    await tester.pumpWidget(UncontrolledProviderScope(
      container: container,
      child: MaterialApp(
        theme: buildTheme(ChatTokens.build(Direction.a, dark: false)),
        home: const L10n(lang: 'en', child: Scaffold(body: SingleChildScrollView(child: GuardCard()))),
      ),
    ));
    await tester.pumpAndSettle();
    expect(find.text('What the emergency password deletes'), findsOneWidget);
    expect(find.text('Only disappearing and view-once messages'), findsOneWidget);
    expect(calls.map((c) => c.$1), ['guard_get']);

    await tester.tap(find.byKey(const ValueKey('guard-duress-what')));
    await tester.pumpAndSettle();
    final save = find.widgetWithText(Btn, 'Save');
    expect(tester.widget<Btn>(save).onPressed, isNull, reason: 'needs the account password');
    await tester.tap(find.text('All conversations'));
    await tester.enterText(find.byType(TextField), 'wrong');
    await tester.pump();
    await tester.tap(save);
    await tester.pumpAndSettle();
    expect(calls.last.$1, 'guard_set_duress_all');
    expect(calls.last.$2, {'password': 'wrong', 'all': true});
    expect(find.text(translate('en', 'lock.wrongPassword')), findsOneWidget);

    await tester.enterText(find.byType(TextField), 'right');
    await tester.pump();
    await tester.tap(save);
    await tester.pumpAndSettle();
    expect(calls.last.$1, 'guard_set_duress_all');
    expect(calls.last.$2, {'password': 'right', 'all': true});
    expect(find.byType(Dialog), findsNothing);
    // The row now says so.
    expect(find.text('All conversations'), findsOneWidget);
    await tester.pump(const Duration(seconds: 10));
  });

  test('every language has the strings of the emergency password\'s reach', () {
    for (final lang in kLanguages.map((l) => l.code)) {
      for (final key in ['guard.duressWhat', 'guard.duressWhatLead', 'guard.duressSome', 'guard.duressEverything', 'guard.duressEverythingHint']) {
        expect(translate(lang, key), isNot(key), reason: '$lang $key');
      }
    }
  });
}
