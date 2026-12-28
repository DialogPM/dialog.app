// The question before a received file that can run code is opened, shared or saved
// (features/conversation/attachments.dart). The list itself is compared with the desktop's in
// app/src/lib/fileSafety.test.ts.

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/features/conversation/attachments.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';

void main() {
  test('which files are dangerous', () {
    for (final n in ['setup.exe', 'App.APK', 'disk.ISO', 'bill.docm', 'page.html', 'logo.svg', 'x.mobileconfig', 'setup.exe. ', 'invoice\u202efdp.txt']) {
      expect(isFileDangerous(n), isTrue, reason: n);
    }
    for (final n in ['a.pdf', 'a.docx', 'photo.jpg', 'film.mkv', 'html', 'a.exe.txt', '']) {
      expect(isFileDangerous(n), isFalse, reason: n);
    }
    expect(isFileDangerous('update', 'application/vnd.android.package-archive'), isTrue);
  });

  Future<void> pump(WidgetTester tester) async {
    container = ProviderContainer();
    await tester.pumpWidget(UncontrolledProviderScope(
      container: container,
      child: MaterialApp(
        navigatorKey: navigatorKey,
        theme: buildTheme(ChatTokens.build(Direction.a, dark: false)),
        builder: (_, c) => L10n(lang: 'en', child: c!),
        home: const Scaffold(),
      ),
    ));
  }

  testWidgets('ordinary files are saved without a question', (tester) async {
    await pump(tester);
    expect(await confirmDangerousSave([('a.pdf', 'application/pdf'), ('b.jpg', '')]), isTrue);
    await tester.pump();
    expect(find.text('Save anyway'), findsNothing);
  });

  testWidgets('one question names the dangerous files, and the answer decides', (tester) async {
    await pump(tester);
    for (final (button, answer) in [('Cancel', false), ('Save anyway', true)]) {
      final asked = confirmDangerousSave([('a.pdf', ''), ('b.exe', ''), ('c.docm', '')]);
      await tester.pumpAndSettle();
      expect(find.textContaining('b.exe, c.docm'), findsOneWidget);
      expect(find.textContaining('a.pdf'), findsNothing);
      await tester.tap(find.text(button));
      await tester.pumpAndSettle();
      expect(await asked, answer);
    }
  });
}
