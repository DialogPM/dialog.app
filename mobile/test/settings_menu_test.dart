// The settings menu: conversations, appearance, language, the proxy and "about" sit one level
// down, on the page the "Settings" row opens.

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/features/settings/settings_menu.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';

void main() {
  test('the five sections moved out of the main menu, and nothing is listed twice', () {
    final main = [for (final (key, _) in kSettingsSections) key];
    final general = [for (final (key, _) in kGeneralSections) key];
    expect(general, ['chats', 'appearance', 'language', 'proxy', 'about']);
    expect(main, contains('general'));
    expect(main.toSet().intersection(general.toSet()), isEmpty);
    expect({...main, ...general}.length, main.length + general.length);
  });

  testWidgets('the page lists its sections with their names', (tester) async {
    await tester.pumpWidget(MaterialApp(
      theme: buildTheme(ChatTokens.build(Direction.a, dark: false)),
      builder: (_, child) => L10n(lang: 'en', child: child!),
      home: const SettingsGeneralPage(),
    ));
    await tester.pumpAndSettle();
    for (final key in ['chats', 'appearance', 'language', 'proxy', 'about']) {
      expect(find.text(translate('en', 'settings.$key.title')), findsOneWidget);
    }
    expect(find.text(translate('en', 'settings.title')), findsOneWidget);
    expect(find.text('English'), findsOneWidget);
  });

  testWidgets('the profile row opens our QR code', (tester) async {
    container = ProviderContainer();
    addTearDown(container.dispose);
    backend = Backend((_, _) async => 'null', const Stream.empty());
    await tester.pumpWidget(UncontrolledProviderScope(
      container: container,
      child: MaterialApp(
        theme: buildTheme(ChatTokens.build(Direction.a, dark: false)),
        builder: (_, child) => L10n(lang: 'en', child: child!),
        home: const Scaffold(body: SettingsMenu()),
      ),
    ));
    expect(find.text(translate('en', 'qr.title')), findsNothing);
    await tester.tap(find.byTooltip(translate('en', 'qr.myCode')));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    expect(find.text(translate('en', 'qr.title')), findsOneWidget);
  });
}
