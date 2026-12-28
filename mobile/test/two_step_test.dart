// Two-step verification in the settings: the row shows the state and nothing else asks for it,
// turning it on shows the key (QR code and text) and confirms with a code, turning it off asks
// for a current code, and the copied key leaves the clipboard after a minute.

import 'dart:convert';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/features/settings/two_step.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/services/security.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';
import 'package:chatapp/widgets/qr.dart';
import 'package:chatapp/widgets/ui.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

const _secret = 'JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP';
const _uri = 'otpauth://totp/Dialog:1234?secret=$_secret&issuer=Dialog';

Widget _app(Widget child) => UncontrolledProviderScope(
      container: container,
      child: MaterialApp(theme: buildTheme(ChatTokens.build(Direction.a, dark: false)), home: L10n(lang: 'en', child: child)),
    );

Json _details(bool totp) => {
      'account': {'account_id': 'a', 'number': '123456789012', 'server_url': 'https://example.test'},
      'phone_verified': false,
      'discoverable_by_phone': false,
      'privacy': <String, dynamic>{},
      'backup_enabled': false,
      'totp_enabled': totp,
    };

void main() {
  test('the account details say whether it is on; the key is grouped for typing', () {
    expect(AccountDetails.fromJson(_details(true)).totpEnabled, true);
    expect(AccountDetails.fromJson(_details(false)).totpEnabled, false);
    expect(AccountDetails.fromJson(_details(true)).copyWith(loginApproval: true).totpEnabled, true);
    expect(groupTotpSecret('ABCDEFGHIJ'), 'ABCD EFGH IJ');
    expect(groupTotpSecret('ABCDEFGH'), 'ABCD EFGH');
    final s = TotpSetup.fromJson({'secret': _secret, 'uri': _uri});
    expect((s.secret, s.uri), (_secret, _uri));
  });

  testWidgets('turning it on: key as QR code and text, then the code', (tester) async {
    // Tall enough for the whole page (the list builds only what is on screen).
    tester.view.physicalSize = const Size(800, 1800);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    final calls = <(String, Object?)>[];
    var enabled = false;
    var refuse = true;
    container = ProviderContainer();
    backend = Backend((cmd, req) async {
      calls.add((cmd, jsonDecode(req)));
      switch (cmd) {
        case 'totp_setup':
          return jsonEncode({'secret': _secret, 'uri': _uri});
        case 'totp_enable':
          if (refuse) throw 'invalid_totp: wrong code';
          enabled = true;
        case 'get_account_details':
          return jsonEncode(_details(enabled));
      }
      return 'null';
    }, const Stream.empty());
    store.set((d) => d.copyWith(details: AccountDetails.fromJson(_details(false))));
    await tester.pumpWidget(_app(const Scaffold(body: TwoStepRow())));
    expect(find.text('Two-step verification'), findsOneWidget);
    expect(find.text('Off'), findsOneWidget);
    expect(calls, isEmpty, reason: 'nothing happens until the row is opened');

    await tester.tap(find.byKey(const ValueKey('two-step-row')));
    await tester.pumpAndSettle();
    expect(calls.single.$1, 'totp_setup');
    expect(find.byType(QrCodeView), findsOneWidget);
    expect(tester.widget<QrCodeView>(find.byType(QrCodeView)).data, _uri);
    expect(find.text(groupTotpSecret(_secret)), findsOneWidget);
    final button = find.widgetWithText(Btn, 'Turn on');
    expect(tester.widget<Btn>(button).onPressed, isNull);

    // Only digits, at most six; a wrong code is refused and the field emptied.
    await tester.enterText(find.byType(TextField), '12a3456789');
    await tester.pump();
    expect(tester.widget<TextField>(find.byType(TextField)).controller!.text, '123456');
    await tester.ensureVisible(button);
    await tester.tap(button);
    await tester.pumpAndSettle();
    expect(calls.last.$1, 'totp_enable');
    expect(calls.last.$2, {'code': '123456'});
    expect(find.text('The verification code is wrong or has expired.'), findsOneWidget);
    expect(tester.widget<TextField>(find.byType(TextField)).controller!.text, '');

    refuse = false;
    await tester.enterText(find.byType(TextField), '654321');
    await tester.pump();
    await tester.ensureVisible(button);
    await tester.tap(button);
    await tester.pumpAndSettle();
    expect(calls.map((c) => c.$1), containsAllInOrder(['totp_enable', 'totp_enable', 'get_account_details']));
    expect(find.byType(TwoStepPage), findsNothing);
    expect(find.text('On: login also asks for a code'), findsOneWidget);
    await tester.pump(const Duration(seconds: 10)); // the toast
  });

  testWidgets('turning it off asks for a current code', (tester) async {
    final calls = <(String, Object?)>[];
    container = ProviderContainer();
    backend = Backend((cmd, req) async {
      calls.add((cmd, jsonDecode(req)));
      if (cmd == 'get_account_details') return jsonEncode(_details(false));
      return 'null';
    }, const Stream.empty());
    store.set((d) => d.copyWith(details: AccountDetails.fromJson(_details(true))));
    await tester.pumpWidget(_app(const Scaffold(body: TwoStepRow())));
    await tester.tap(find.byKey(const ValueKey('two-step-row')));
    await tester.pumpAndSettle();
    expect(calls, isEmpty, reason: 'no new key is asked for when it is already on');
    expect(find.byType(QrCodeView), findsNothing);
    await tester.enterText(find.byType(TextField), '111222');
    await tester.pump();
    await tester.tap(find.widgetWithText(Btn, 'Turn off'));
    await tester.pumpAndSettle();
    expect(calls.first.$1, 'totp_disable');
    expect(calls.first.$2, {'code': '111222'});
    expect(find.text('Off'), findsOneWidget);
    await tester.pump(const Duration(seconds: 10));
  });

  testWidgets('the copied key is a sensitive copy: gone from the clipboard after a minute', (tester) async {
    // Tall enough for the whole page (the list builds only what is on screen).
    tester.view.physicalSize = const Size(800, 1800);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    String? clipboard;
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
      if (call.method == 'Clipboard.setData') clipboard = (call.arguments as Map)['text'] as String?;
      if (call.method == 'Clipboard.getData') return {'text': clipboard};
      return null;
    });
    container = ProviderContainer();
    backend = Backend((cmd, req) async => 'null', const Stream.empty());
    await tester.pumpWidget(_app(const TwoStepPage(setup: TotpSetup(secret: _secret, uri: _uri))));
    await tester.tap(find.text('Copy'));
    await tester.pump();
    expect(clipboard, _secret);
    await tester.pump(const Duration(seconds: sensitiveClipboardSeconds + 1));
    await tester.pump();
    expect(clipboard, '');
  });

  test('every language has the two-step strings', () {
    for (final lang in kLanguages.map((l) => l.code)) {
      for (final key in ['totp.title', 'totp.on', 'totp.setupTitle', 'totp.step1', 'totp.manual', 'totp.step2', 'totp.disableHint', 'totp.recoveryNote']) {
        expect(translate(lang, key), isNot(key), reason: '$lang $key');
      }
    }
  });
}
