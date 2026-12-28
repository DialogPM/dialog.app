// The user's own proxy: what may be entered (state/proxy.dart), what goes to the core and the
// page (features/settings/proxy_page.dart).

import 'package:chatapp/core/models.dart' hide ConnectionState;
import 'package:chatapp/features/settings/proxy_page.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/state/proxy.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('hosts', () {
    for (final h in ['proxy.example', 'localhost', '10.0.0.1', '::1', '[2001:db8::1]', ' proxy.example ', 'socks5://proxy.example', 'SOCKS5H://10.0.0.1/']) {
      expect(validProxyHost(h), isTrue, reason: h);
    }
    for (final h in ['', ' ', 'http://proxy.example', 'https://10.0.0.1', 'socks4://proxy.example', 'proxy.example:1080', 'user@proxy.example', 'proxy.example/path', 'a b', '[::1', '1:2', 'a%2eb', '10.0.0.999']) {
      expect(validProxyHost(h), isFalse, reason: h);
    }
  });

  test('ports', () {
    expect(['1', ' 1080 ', '65535'].map(parseProxyPort), [1, 1080, 65535]);
    for (final p in ['', '0', '65536', '-1', '1.5', '1e3', 'abc']) {
      expect(parseProxyPort(p), isNull, reason: p);
    }
  });

  test('problems and what goes to the core', () {
    expect(proxyProblems(host: 'http://x', port: '0', username: '', password: 'p'), (host: 'proxy.badHost', port: 'proxy.badPort', username: 'proxy.badUsername'));
    expect(proxyProblems(host: 'x', port: '1', username: 'u', password: 'p'), (host: null, port: null, username: null));
    Json req(String password, bool saved) => proxyRequest(enabled: true, host: ' x ', port: '1080', username: 'u', password: password, hasPassword: saved);
    expect(req('', true), {'enabled': true, 'host': 'x', 'port': 1080, 'username': 'u'}, reason: 'the saved password stays');
    expect(req('', false)['password'], '');
    expect(req('p ', true)['password'], 'p ');
  });

  test('what the connection banner says', () {
    expect(['connecting', 'offline', 'proxy_unreachable'].map(connectionKey), ['connection.connecting', 'connection.offline', 'errors.proxy_unreachable']);
  });

  testWidgets('the page shows the fields only when on, and what is wrong with them', (tester) async {
    tester.view.physicalSize = const Size(1200, 6000);
    addTearDown(tester.view.reset);
    await tester.pumpWidget(MaterialApp(
      theme: buildTheme(ChatTokens.build(Direction.a, dark: false)),
      home: L10n(lang: 'en', child: ProxyPage(read: () async => const ProxySettings())),
    ));
    await tester.pumpAndSettle();
    expect(find.byType(TextField), findsNothing);
    expect(find.textContaining('push notifications'), findsOneWidget);
    await tester.tap(find.text('Use a SOCKS5 proxy'));
    await tester.pumpAndSettle();
    expect(find.byType(TextField), findsNWidgets(4));
    expect(find.textContaining('saved unencrypted'), findsOneWidget);
    await tester.enterText(find.byType(TextField).first, 'http://proxy.example');
    await tester.tap(find.text('Save'));
    await tester.pumpAndSettle();
    expect(find.textContaining('Only SOCKS5 proxies work'), findsOneWidget);
    expect(find.text('The port is a number from 1 to 65535.'), findsOneWidget);
  });
}
