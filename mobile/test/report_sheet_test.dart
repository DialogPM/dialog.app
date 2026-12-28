import 'package:chatapp/features/chats/report_sheet.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

Finder _key(String k) => find.byKey(ValueKey(k));

/// Opens the sheet; the list gets what it answers.
Future<List<ReportChoice?>> _open(WidgetTester tester) async {
  final answers = <ReportChoice?>[];
  await tester.pumpWidget(MaterialApp(
    theme: buildTheme(ChatTokens.build(Direction.a, dark: false)),
    builder: (_, child) => L10n(lang: 'en', child: child!),
    home: Scaffold(
      body: Builder(
        builder: (context) => TextButton(onPressed: () async => answers.add(await showReportSheet(context)), child: const Text('open')),
      ),
    ),
  ));
  await tester.tap(find.text('open'));
  await tester.pumpAndSettle();
  return answers;
}

Future<void> _tap(WidgetTester tester, Finder f) async {
  await tester.ensureVisible(f);
  await tester.pumpAndSettle();
  await tester.tap(f);
  await tester.pumpAndSettle();
}

void main() {
  testWidgets('spam without messages unless chosen otherwise', (tester) async {
    final answers = await _open(tester);
    await _tap(tester, _key('report-send'));
    expect(answers, [(reason: 'spam', comment: null, includeMessages: false)]);
    expect(tester.takeException(), isNull);
  });

  testWidgets('the reason, the comment and the messages when ticked', (tester) async {
    final answers = await _open(tester);
    await _tap(tester, _key('report-reason-harassment'));
    await tester.enterText(find.byType(TextField), '  keeps writing ');
    await _tap(tester, _key('report-messages'));
    await _tap(tester, _key('report-send'));
    expect(answers, [(reason: 'harassment', comment: 'keeps writing', includeMessages: true)]);
  });

  testWidgets('a comment is at most 500 Unicode characters', (tester) async {
    final answers = await _open(tester);
    // One visible character each, two for the server.
    await tester.enterText(find.byType(TextField), 'e\u0301' * 400);
    await _tap(tester, _key('report-send'));
    expect(answers.single!.comment!.runes.length, kReportCommentMax);
  });

  testWidgets('dismissed: nothing is reported', (tester) async {
    final answers = await _open(tester);
    await _tap(tester, find.text('Cancel'));
    expect(answers, [null]);
  });
}
