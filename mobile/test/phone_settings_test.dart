// Our phone number in Settings, Account, where the server confirms it by a code we send: the row
// appears only there, shows the number once confirmed and opens the phone step on its own page.

import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/features/onboarding/phone_step.dart';
import 'package:chatapp/features/settings/settings_pages.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/state/phone_confirm.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';

import 'support/fake_phone_confirm.dart';

String en(String key) => translate('en', key);

const _server = ServerInfo(
  url: 'https://example.test',
  name: 's',
  version: '1',
  registrationEnabled: true,
  phoneVerificationEnabled: false,
  maxAttachmentBytes: 1,
  maxDevices: 5,
);

void main() {
  late FakePhoneConfirmSource fake;
  late List<String> calls;

  /// The number the server has for the account.
  String? phone;

  Json details() => {
        'account': {'account_id': 'a', 'number': '123456789012', 'server_url': 'https://example.test'},
        'phone': phone,
        'phone_verified': phone != null,
        'discoverable_by_phone': false,
        'privacy': <String, dynamic>{},
        'backup_enabled': false,
      };

  setUp(() {
    phone = null;
    calls = [];
    container = ProviderContainer();
    backend = Backend((cmd, _) async {
      calls.add(cmd);
      if (cmd == 'remove_phone') phone = null;
      return cmd == 'get_account_details' ? jsonEncode(details()) : 'null';
    }, const Stream.empty());
    phoneConfirm = fake = FakePhoneConfirmSource();
  });
  tearDown(() {
    phoneConfirm = UnavailablePhoneConfirmSource();
    phoneConfirmInfo.value = PhoneConfirmInfo.off;
    container.dispose();
  });

  final row = find.byKey(const ValueKey('phone-confirm-row'));
  Finder inRow(String text) => find.descendant(of: row, matching: find.textContaining(text));

  Future<void> settle(WidgetTester tester) async {
    for (var i = 0; i < 12; i++) {
      await tester.pump(const Duration(milliseconds: 100));
    }
  }

  Future<void> tap(WidgetTester tester, Finder f) async {
    await tester.ensureVisible(f);
    await tester.pump();
    await tester.tap(f);
    await settle(tester);
  }

  Future<void> open(WidgetTester tester) async {
    tester.view.physicalSize = const Size(390 * 3, 1800 * 3);
    addTearDown(tester.view.reset);
    store.set((d) => d.copyWith(details: AccountDetails.fromJson(details()), serverInfo: _server));
    await tester.pumpWidget(UncontrolledProviderScope(
      container: container,
      child: MaterialApp(
        theme: buildTheme(ChatTokens.build(Direction.a, dark: false)),
        builder: (_, child) => L10n(lang: 'en', child: child!),
        home: const SettingsSectionPage(section: 'account'),
      ),
    ));
    await settle(tester);
  }

  testWidgets('not offered by the server: no row', (tester) async {
    fake.info = PhoneConfirmInfo.off;
    await open(tester);
    expect(row, findsNothing);
    expect(find.text(en('settings.account.phoneUnsupported')), findsOneWidget);
  });

  testWidgets('no number: the row offers to add one, and shows it once confirmed', (tester) async {
    await open(tester);
    expect(inRow(en('mobile.phoneStep.addTitle')), findsOneWidget);
    expect(inRow(en('settings.account.phoneHint')), findsOneWidget);
    expect(find.text(en('settings.account.phoneUnsupported')), findsNothing);

    await tap(tester, row);
    expect(find.byType(PhoneStep), findsOneWidget);
    expect(find.text(en('common.close')), findsOneWidget);
    expect(find.text(en('setup.skip')), findsNothing);

    await tester.enterText(find.byKey(const ValueKey('phone-number')), '+40712345678');
    await tester.pump();
    await tap(tester, find.text(en('setup.continue')));
    expect(fake.started, ['+40712345678']);
    // Back: from the code to the number, not out of the page.
    await tap(tester, find.byTooltip(en('common.back')).first);
    expect(find.byKey(const ValueKey('phone-number')), findsOneWidget);
    expect(fake.cancelled, 1);

    await tap(tester, find.text(en('setup.continue')));
    phone = '+40712345678';
    fake.status.value = PhoneConfirmStatus.confirmed;
    await settle(tester);
    expect(find.text(en('setup.start')), findsNothing);
    await tap(tester, find.text(en('common.close')));
    expect(find.byType(PhoneStep), findsNothing);
    expect(inRow('+40 712 345 678'), findsOneWidget);
    expect(fake.cancelled, 1);
  });

  testWidgets('after the confirmation, back leaves the page', (tester) async {
    await open(tester);
    await tap(tester, row);
    await tester.enterText(find.byKey(const ValueKey('phone-number')), '+40712345678');
    await tester.pump();
    await tap(tester, find.text(en('setup.continue')));
    fake.status.value = PhoneConfirmStatus.confirmed;
    await settle(tester);
    await tap(tester, find.byTooltip(en('common.back')).first);
    expect(find.byType(PhoneStep), findsNothing);
  });

  testWidgets('a confirmed number is shown, can be changed and removed', (tester) async {
    phone = '+40712345678';
    await open(tester);
    expect(inRow('+40 712 345 678'), findsOneWidget);
    expect(inRow(en('settings.account.verified').toUpperCase()), findsOneWidget);
    expect(find.text(en('settings.account.discoverable')), findsOneWidget);

    await tap(tester, row);
    expect(find.byType(PhoneStep), findsOneWidget);
    await tap(tester, find.byTooltip(en('common.back')).first);
    expect(find.byType(PhoneStep), findsNothing);

    await tap(tester, find.text(en('common.remove')));
    expect(calls, contains('remove_phone'));
    expect(inRow(en('mobile.phoneStep.addTitle')), findsOneWidget);
  });
}
