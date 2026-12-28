// Passkeys: the settings page (list, limit, adding with the password first, removing, accounts
// with a seed passphrase), the row that hides where the phone has none, and "Continue with a
// passkey" when logged out. The system's dialogs are played by a fake channel.

import 'dart:convert';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/features/onboarding/onboarding.dart';
import 'package:chatapp/features/settings/passkeys_page.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/services/passkeys.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';
import 'package:chatapp/widgets/ui.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

Widget _app(Widget child) => UncontrolledProviderScope(
      container: container,
      child: MaterialApp(
        theme: buildTheme(ChatTokens.build(Direction.a, dark: false)),
        home: L10n(lang: 'en', child: Scaffold(body: child)),
      ),
    );

final _dialogs = <(String, Map<Object?, Object?>)>[];

/// What the phone answers; an [Exception] is thrown to the app.
void _phone(Map<String, Object? Function()> answers) {
  _dialogs.clear();
  TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger.setMockMethodCallHandler(passkeyChannel, (call) async {
    if (call.method != 'available') _dialogs.add((call.method, call.arguments as Map<Object?, Object?>));
    return answers[call.method]!();
  });
}

final _calls = <(String, Map<String, dynamic>)>[];

void _core(Object? Function(String cmd, Map<String, dynamic> req) answer) {
  _calls.clear();
  container = ProviderContainer();
  backend = Backend((cmd, req) async {
    final r = jsonDecode(req);
    final args = r is Map ? Map<String, dynamic>.from(r) : <String, dynamic>{};
    _calls.add((cmd, args));
    return jsonEncode(answer(cmd, args));
  }, const Stream.empty());
}

const _options = {'rp_id': 'dialog.pm', 'rp_name': 'Dialog', 'user_id': 'dQ', 'user_name': '123', 'challenge': 'Yw', 'prf_salt': 'cw'};
const _assertion = {'credential_id': 'aWQ', 'authenticator_data': 'YQ', 'client_data_json': 'ag', 'signature': 'cw', 'prf_output': 'cA'};

Future<void> _tall(WidgetTester tester) async {
  tester.view.physicalSize = const Size(800, 1800);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  test('a new passkey that gives no secret yet is used once to get it', () async {
    _phone({
      'create': () => {'credential_id': 'aWQ', 'attestation_object': 'YXR0'},
      'get': () => _assertion,
    });
    final created = await createPasskey(Json.from(_options));
    expect(created, {'credential_id': 'aWQ', 'attestation_object': 'YXR0', 'prf_output': 'cA'});
    expect(_dialogs.map((d) => d.$1), ['create', 'get']);
    // Only the new passkey, and not with the challenge of the server.
    expect(_dialogs.last.$2['credential_id'], 'aWQ');
    expect(_dialogs.last.$2['challenge'], isNot(_options['challenge']));
    expect(base64Url.decode(base64Url.normalize('${_dialogs.last.$2['challenge']}')).length, 32);
  });

  testWidgets('the row shows only where the phone can use passkeys', (tester) async {
    _core((_, _) => null);
    _phone({'available': () => false});
    await tester.pumpWidget(_app(const PasskeysRow()));
    await tester.pumpAndSettle();
    expect(find.text('Passkey'), findsNothing);
    _phone({'available': () => true});
    await tester.pumpWidget(_app(PasskeysRow(key: UniqueKey())));
    await tester.pumpAndSettle();
    expect(find.text('Passkey'), findsOneWidget);
  });

  testWidgets('adding asks for the password before the dialog; removing asks first', (tester) async {
    await _tall(tester);
    final keys = <Map<String, Object>>[];
    _core((cmd, req) => switch (cmd) {
          'passkey_list' => {'passkeys': keys, 'max': 1, 'available': true},
          'verify_password' => req['password'] == 'right',
          'passkey_create_options' => _options,
          'passkey_add' => () {
              keys.add({'id': 'aWQ', 'platform': 'android', 'created_at': 1760000000000});
              return keys.last;
            }(),
          'passkey_remove' => () {
              keys.clear();
              return null;
            }(),
          _ => null,
        });
    var noPrf = true;
    _phone({
      'create': () => noPrf ? throw PlatformException(code: 'no_prf') : {'credential_id': 'aWQ', 'attestation_object': 'YXR0', 'prf_output': 'cA'},
    });
    await tester.pumpWidget(_app(const PasskeysPage()));
    await tester.pumpAndSettle();
    expect(find.text('0 of 1 passkeys'), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('passkey-add')));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField), 'wrong');
    await tester.pump();
    await tester.tap(find.text('Continue'));
    await tester.pumpAndSettle();
    expect(find.text('Wrong password.'), findsOneWidget);
    expect(_dialogs, isEmpty);

    // No PRF: a clear message and nothing sent to the server.
    await tester.enterText(find.byType(TextField), 'right');
    await tester.pump();
    await tester.tap(find.text('Continue'));
    await tester.pumpAndSettle();
    expect(find.textContaining('no PRF support'), findsOneWidget);
    expect(_calls.where((c) => c.$1 == 'passkey_add'), isEmpty);

    noPrf = false;
    await tester.tap(find.text('Continue'));
    await tester.pumpAndSettle();
    final add = _calls.singleWhere((c) => c.$1 == 'passkey_add').$2;
    expect(add, {'password': 'right', 'attestation_object': 'YXR0', 'credential_id': 'aWQ', 'prf_output': 'cA', 'platform': 'android'});
    expect(find.text('Android'), findsOneWidget);
    // At the limit nothing more can be added.
    expect(find.text('1 of 1 passkeys'), findsOneWidget);
    expect(tester.widget<Btn>(find.byKey(const ValueKey('passkey-add'))).onPressed, isNull);

    await tester.tap(find.byTooltip('Remove'));
    await tester.pumpAndSettle();
    expect(_calls.where((c) => c.$1 == 'passkey_remove'), isEmpty);
    await tester.tap(find.text('Remove').last);
    await tester.pumpAndSettle();
    expect(_calls.singleWhere((c) => c.$1 == 'passkey_remove').$2, {'id': 'aWQ'});
    expect(find.text('Android'), findsNothing);
    await tester.pump(const Duration(seconds: 10));
  });

  testWidgets('an account with a seed passphrase is told why it cannot', (tester) async {
    await _tall(tester);
    _core((cmd, _) => cmd == 'passkey_list' ? {'passkeys': <Object>[], 'max': 5, 'available': false} : null);
    await tester.pumpWidget(_app(const PasskeysPage()));
    await tester.pumpAndSettle();
    expect(find.textContaining('25th word'), findsOneWidget);
    expect(find.byKey(const ValueKey('passkey-add')), findsNothing);
  });

  testWidgets('logged out: the passkey, then a choice; a refused answer is not sent again', (tester) async {
    await _tall(tester);
    _core((cmd, _) => switch (cmd) {
          'passkey_recover_begin' => {'challenge': 'Yw', 'rp_id': 'dialog.pm', 'prf_salt': 'cw'},
          'passkey_add_device' => throw 'not_supported: old',
          'passkey_recover' => throw 'invalid_input: unknown',
          _ => null,
        });
    var none = true;
    _phone({'get': () => none ? throw PlatformException(code: 'none') : _assertion});
    await tester.pumpWidget(_app(SingleChildScrollView(child: PasskeyFlow(serverUrl: 'https://s.test', onBack: () {}))));
    await tester.pumpAndSettle();
    expect(find.textContaining('passkey on this phone'), findsOneWidget);
    expect(find.text('Add this phone'), findsNothing);

    none = false;
    await tester.tap(find.byType(Btn));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('passkey-add-phone')));
    await tester.pumpAndSettle();
    final add = _calls.singleWhere((c) => c.$1 == 'passkey_add_device').$2;
    expect((add['server_url'], add['challenge']), ('https://s.test', 'Yw'));
    expect(add['assertion'], _assertion);
    expect(find.text('This server cannot do this yet.'), findsOneWidget);
    expect(find.byKey(const ValueKey('passkey-add-phone')), findsNothing);

    // The other choice: a new password first.
    await tester.tap(find.byType(Btn));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('passkey-recover')));
    await tester.pumpAndSettle();
    expect(find.textContaining('24 new words'), findsOneWidget);
    expect(_calls.where((c) => c.$1 == 'passkey_recover'), isEmpty);
    await tester.enterText(find.byType(TextField).at(0), 'a long new password 42');
    await tester.enterText(find.byType(TextField).at(1), 'a long new password 42');
    await tester.pump();
    await tester.tap(find.byType(Btn).last);
    await tester.pumpAndSettle();
    expect(_calls.singleWhere((c) => c.$1 == 'passkey_recover').$2['new_password'], 'a long new password 42');
    expect(find.text('This passkey does not open any account on this server.'), findsOneWidget);
  });
}
