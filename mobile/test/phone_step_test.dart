// The optional phone step at the end of the first setup: when it appears, skipping it, and the
// confirmation with a code we send.

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/features/onboarding/onboarding.dart';
import 'package:chatapp/features/onboarding/phone_step.dart';
import 'package:chatapp/features/onboarding/setup_screen.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/l10n/strings.g.dart';
import 'package:chatapp/state/phone_confirm.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';
import 'package:chatapp/util/phone_countries.dart';

import 'support/fake_phone_confirm.dart';

String en(String key) => translate('en', key);

Widget app(Widget home) => UncontrolledProviderScope(
      container: container,
      child: MaterialApp(
        theme: buildTheme(ChatTokens.build(Direction.a, dark: false)),
        builder: (_, child) => L10n(lang: 'en', child: child!),
        home: home,
      ),
    );

void main() {
  late FakePhoneConfirmSource fake;
  setUp(() {
    container = ProviderContainer();
    backend = Backend((_, _) async => 'null', const Stream.empty());
    phoneConfirm = fake = FakePhoneConfirmSource();
  });
  tearDown(() {
    phoneConfirm = UnavailablePhoneConfirmSource();
    phoneConfirmInfo.value = PhoneConfirmInfo.off;
    container.dispose();
  });

  Finder step(int i) => find.byKey(ValueKey('onboarding-step-$i'));

  Future<void> settle(WidgetTester tester) async {
    for (var i = 0; i < 6; i++) {
      await tester.pump(const Duration(milliseconds: 100));
    }
  }

  Future<void> tap(WidgetTester tester, Finder f) async {
    await tester.ensureVisible(f);
    await tester.pump();
    await tester.tap(f);
    await settle(tester);
  }

  /// The setup up to the look of the app, everything skipped.
  Future<void> toLook(WidgetTester tester) async {
    tester.view.physicalSize = const Size(390 * 3, 844 * 3);
    addTearDown(tester.view.reset);
    prefsNotifier.update((p) => p.copyWith(setupPending: {'me'}));
    await tester.pumpWidget(app(const SetupScreen(accountId: 'me')));
    await settle(tester);
    await tap(tester, find.text(en('setup.skip')));
    await tap(tester, find.text(en('setup.skip')));
    expect(find.text(en('setup.look.title')), findsOneWidget);
  }

  bool pending() => prefs.setupPending.contains('me');

  testWidgets('four steps, on their own row, only when the server offers the confirmation', (tester) async {
    await tester.pumpWidget(app(const Scaffold(body: OnboardingTopBar(steps: 2))));
    expect(step(2), findsOneWidget);
    expect(step(3), findsNothing);
    phoneConfirmInfo.value = fake.info;
    await tester.pump();
    expect(step(3), findsOneWidget);
  });

  testWidgets('not offered: the look is the last step and ends the setup', (tester) async {
    fake.info = PhoneConfirmInfo.off;
    await toLook(tester);
    expect(step(3), findsNothing);
    await tap(tester, find.text(en('setup.start')));
    expect(find.byType(PhoneStep), findsNothing);
    expect(pending(), isFalse);
  });

  testWidgets('offered: the look continues to the phone, which can be skipped', (tester) async {
    await toLook(tester);
    expect(find.text(en('setup.start')), findsNothing);
    await tap(tester, find.text(en('setup.continue')));
    expect(find.text(en('mobile.phoneStep.title')), findsOneWidget);
    expect(find.text(en('mobile.phoneStep.step')), findsOneWidget);
    expect(pending(), isTrue);
    await tap(tester, find.byKey(const ValueKey('phone-skip')));
    expect(pending(), isFalse);
    expect(fake.started, isEmpty);
  });

  group('confirmation', () {
    var done = 0;
    final opened = <Uri>[];
    var opens = true;
    final message = en('mobile.phoneStep.message').replaceAll('{{code}}', 'K7P2QX1');

    Future<void> start(WidgetTester tester) async {
      tester.view.physicalSize = const Size(390 * 3, 900 * 3);
      addTearDown(tester.view.reset);
      done = 0;
      opened.clear();
      await tester.pumpWidget(app(Scaffold(
        body: SingleChildScrollView(
          child: PhoneStep(
            ourNumber: '+40700000000',
            onDone: () => done++,
            openUrl: (u) async {
              opened.add(u);
              return opens;
            },
          ),
        ),
      )));
      await tap(tester, find.byKey(const ValueKey('phone-country')));
      await tester.enterText(find.byKey(const ValueKey('country-search')), 'romania');
      await tester.pump();
      await tap(tester, find.text('+40').last);
      await tester.enterText(find.byKey(const ValueKey('phone-number')), '0712 345 678');
      await tester.pump();
      await tap(tester, find.text(en('setup.continue')));
    }

    testWidgets('the code is sent, waited for and confirmed', (tester) async {
      opens = true;
      await start(tester);
      expect(fake.started, ['+40712345678']);
      expect(find.text('K7P2QX1'), findsOneWidget);
      expect(find.text(en('mobile.phoneStep.experimental').toUpperCase()), findsOneWidget);
      expect(find.text(en('mobile.phoneStep.waitTitle')), findsNothing);
      await tap(tester, find.text(en('mobile.phoneStep.sendVia')));
      expect(opened.single.host, 'wa.me');
      expect(opened.single.path, '/40700000000');
      expect(opened.single.queryParameters, {'text': message});
      expect(opened.single.query, isNot(contains('+')));
      expect(find.text(en('mobile.phoneStep.waitTitle')), findsOneWidget);
      expect(find.text(en('setup.start')), findsNothing);

      fake.status.value = PhoneConfirmStatus.confirmed;
      await settle(tester);
      expect(find.text(en('mobile.phoneStep.doneTitle')), findsOneWidget);
      expect(find.byKey(const ValueKey('phone-skip')), findsNothing);
      await tap(tester, find.text(en('setup.start')));
      expect(done, 1);
      expect(fake.cancelled, 0);
    });

    testWidgets('an expired code can be replaced or skipped', (tester) async {
      opens = true;
      await start(tester);
      fake.status.value = PhoneConfirmStatus.expired;
      await settle(tester);
      expect(find.text(en('mobile.phoneStep.expired')), findsOneWidget);
      await tap(tester, find.text(en('link.newCode')));
      expect(find.text('K7P2QX2'), findsOneWidget);
      expect(find.text(en('mobile.phoneStep.expired')), findsNothing);
      await tap(tester, find.byKey(const ValueKey('phone-skip')));
      expect(done, 1);
      expect(fake.cancelled, 1);
    });

    testWidgets('a code from another or a hidden number says why, and can be replaced or skipped', (tester) async {
      opens = true;
      await start(tester);
      expect(find.text(en('mobile.phoneStep.codeWarning')), findsOneWidget);
      for (final (status, key) in [(PhoneConfirmStatus.otherNumber, 'otherNumber'), (PhoneConfirmStatus.noNumber, 'noNumber')]) {
        fake.status.value = status;
        await settle(tester);
        expect(find.text(en('mobile.phoneStep.$key')), findsOneWidget);
        expect(find.byKey(const ValueKey('phone-skip')), findsOneWidget);
        await tap(tester, find.text(en('link.newCode')));
        expect(find.text(en('mobile.phoneStep.$key')), findsNothing);
      }
      expect(fake.started, hasLength(3));
    });

    testWidgets('while the code is awaited the server is asked now and then', (tester) async {
      opens = true;
      await start(tester);
      await tester.pump(const Duration(seconds: 20));
      expect(fake.refreshed, 0);
      await tap(tester, find.text(en('mobile.phoneStep.sendVia')));
      await tester.pump(const Duration(seconds: 11));
      expect(fake.refreshed, 2);
      fake.status.value = PhoneConfirmStatus.confirmed;
      await tester.pump(const Duration(seconds: 20));
      expect(fake.refreshed, 2);
    });

    testWidgets('without the messenger the code is copied', (tester) async {
      opens = false;
      String? copied;
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
        if (call.method == 'Clipboard.setData') copied = (call.arguments as Map)['text'] as String;
        return null;
      });
      addTearDown(() => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(SystemChannels.platform, null));
      await start(tester);
      await tap(tester, find.text(en('mobile.phoneStep.sendVia')));
      expect(copied, message);
      await tester.pump(const Duration(seconds: 2));
    });
  });

  // The server looks up the first 8 words that could be a code (server-rs/src/api/phone_confirm.rs).
  test('the code is found in the message in every language', () {
    for (final MapEntry(key: lang, value: strings) in kStrings.entries) {
      final message = strings['mobile.phoneStep.message']!;
      expect('{{code}}'.allMatches(message).length, 1, reason: lang);
      expect('{{appName}}'.allMatches(message).length, greaterThanOrEqualTo(3), reason: lang);
      final words = message
          .replaceAll('{{appName}}', 'Dialog')
          .replaceAll('{{code}}', 'ABCD2345')
          .split(RegExp(r'[^\p{L}\p{N}]', unicode: true))
          .map((w) => w.toUpperCase())
          .where((w) => RegExp(r'^[A-HJ-NP-Z2-9]{8}$').hasMatch(w))
          .toSet()
          .toList();
      expect(words.indexOf('ABCD2345'), inInclusiveRange(0, 7), reason: '$lang: $words');
    }
  });

  test('numbers are brought to one form and shown in groups', () {
    final ro = phoneCountry('RO')!;
    expect(phoneE164(ro, '0712 345 678'), '+40712345678');
    expect(phoneE164(ro, '712345678'), '+40712345678');
    expect(phoneE164(ro, '12'), isNull);
    expect(formatPhone('+40712345678').replaceAll(' ', ''), '+40712345678');
    expect({for (final c in kPhoneCountries) c.iso}.length, kPhoneCountries.length);
  });
}
