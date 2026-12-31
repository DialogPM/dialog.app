// The phone's networks going away and coming back (state/network.dart): what the core is told, the
// connection banner and the channel.

import 'dart:async';
import 'dart:convert';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/features/home/home_shell.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/services/network_type.dart';
import 'package:chatapp/state/network.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  final told = <bool>[];
  var open = true;
  Completer<void>? gate;

  setUp(() {
    TestWidgetsFlutterBinding.ensureInitialized();
    told.clear();
    open = true;
    gate = null;
    container = ProviderContainer();
    backend = Backend((cmd, raw) async {
      if (cmd != 'set_network_available') return 'null';
      if (!open) throw Exception('no account open');
      await gate?.future;
      told.add((jsonDecode(raw) as Map)['available'] as bool);
      return 'null';
    }, const Stream.empty());
    startNetworkWatch();
  });
  tearDown(() {
    stopNetworkWatch();
    networkAvailable.value = true;
    container.dispose();
  });

  Future<void> settle() => Future<void>.delayed(const Duration(milliseconds: 5));

  test('the core is told, in order', () async {
    gate = Completer<void>();
    networkChanged(false);
    networkChanged(true);
    networkChanged(true);
    gate!.complete();
    await settle();
    expect(told, [false, true, true]);
  });

  test('an account opened later is told what is known', () async {
    AppState state(bool ready) => AppState.fromJson({
          'status': ready ? 'ready' : 'no_account',
          'account': ready ? {'account_id': 'me', 'number': '1234567812345678', 'device_id': 1, 'server_url': 'https://x'} : null,
          'default_server_url': '',
        });
    store.set((d) => d.copyWith(appState: state(true)));
    await settle();
    expect(told, isEmpty, reason: 'nothing was heard yet');
    store.set((d) => d.copyWith(appState: state(false)));
    open = false;
    networkChanged(false);
    await settle();
    expect(told, isEmpty);
    open = true;
    store.set((d) => d.copyWith(appState: state(true)));
    await settle();
    expect(told, [false]);
  });

  test('the channel', () async {
    final heard = <bool>[];
    NetworkType.listen(heard.add);
    final m = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    for (final call in const [MethodCall('available', false), MethodCall('available', true), MethodCall('available'), MethodCall('other', true)]) {
      await m.handlePlatformMessage('dialog/network', const StandardMethodCodec().encodeMethodCall(call), (_) {});
    }
    expect(heard, [false, true]);
  });

  testWidgets('the banner: at once without a network, after a while otherwise', (tester) async {
    store.set((d) => d.copyWith(connection: 'online'));
    await tester.pumpWidget(UncontrolledProviderScope(
      container: container,
      child: MaterialApp(
        theme: buildTheme(ChatTokens.build(Direction.a, dark: false)),
        builder: (context, w) => L10n(lang: 'en', child: w!),
        home: const Scaffold(body: ConnectionBanner()),
      ),
    ));
    final text = translate('en', connectionKey('offline'));
    store.set((d) => d.copyWith(connection: 'offline'));
    await tester.pump();
    expect(find.text(text), findsNothing);
    networkChanged(false);
    await tester.pump();
    expect(find.text(text), findsOneWidget);
    networkChanged(true);
    store.set((d) => d.copyWith(connection: 'online'));
    await tester.pump();
    expect(find.text(text), findsNothing);
    networkChanged(false);
    store.set((d) => d.copyWith(connection: 'offline'));
    await tester.pump();
    expect(find.text(text), findsOneWidget);
  });
}
