import 'package:chatapp/features/settings/deletion_reason_step.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/l10n/strings.g.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';
import 'package:chatapp/widgets/dialogs.dart';
import 'package:chatapp/widgets/ui.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

Finder _key(String k) => find.byKey(ValueKey(k));

/// Opens the dialog; the list gets what it answers.
Future<List<DeletionAnswer>> _open(WidgetTester tester, {String lang = 'en'}) async {
  final answers = <DeletionAnswer>[];
  await tester.pumpWidget(MaterialApp(
    theme: buildTheme(ChatTokens.build(Direction.a, dark: false)),
    builder: (_, child) => L10n(lang: lang, child: child!),
    home: Scaffold(
      body: Builder(
        builder: (context) => TextButton(
          onPressed: () => showAppDialog<void>(context, title: 'title', builder: (_) => DeletionReasonStep(onContinue: answers.add)),
          child: const Text('open'),
        ),
      ),
    ),
  ));
  await tester.tap(find.text('open'));
  await tester.pumpAndSettle();
  return answers;
}

Future<void> _tap(WidgetTester tester, String key) async {
  await tester.ensureVisible(_key(key));
  await tester.pumpAndSettle();
  await tester.tap(_key(key));
  await tester.pumpAndSettle();
}

bool _enabled(WidgetTester tester) => tester.widget<Btn>(_key('deletion-continue')).onPressed != null;

void main() {
  testWidgets('a reason has to be picked before going on', (tester) async {
    final answers = await _open(tester);
    expect(find.text('Why are you deleting your account?'), findsOneWidget);
    expect(_enabled(tester), isFalse);
    await tester.enterText(find.byType(TextField), 'only words');
    await tester.pumpAndSettle();
    expect(_enabled(tester), isFalse);
    await _tap(tester, 'deletion-continue');
    expect(answers, isEmpty);

    await tester.enterText(find.byType(TextField), '');
    await tester.pumpAndSettle();
    await _tap(tester, 'deletion-reason-not_using');
    expect(_enabled(tester), isTrue);
    await _tap(tester, 'deletion-continue');
    expect(answers, [(reason: 'not_using', comment: null)]);
    expect(tester.takeException(), isNull);
  });

  testWidgets('another reason needs a few words', (tester) async {
    final answers = await _open(tester);
    await _tap(tester, 'deletion-reason-other');
    expect(_enabled(tester), isFalse);
    await tester.enterText(find.byType(TextField), '  \n ');
    await tester.pumpAndSettle();
    expect(_enabled(tester), isFalse);
    await tester.enterText(find.byType(TextField), ' moving ');
    await tester.pumpAndSettle();
    await _tap(tester, 'deletion-continue');
    expect(answers, [(reason: 'other', comment: 'moving')]);
  });

  testWidgets('what is written is at most 500 Unicode characters', (tester) async {
    final answers = await _open(tester);
    await _tap(tester, 'deletion-reason-problems');
    // One visible character each, two for the server.
    await tester.enterText(find.byType(TextField), 'e\u0301' * 400);
    await _tap(tester, 'deletion-continue');
    expect(answers.single.comment!.runes.length, kDeletionCommentMax);
  });

  testWidgets('it fits a small phone in long and right-to-left languages', (tester) async {
    tester.view.physicalSize = const Size(320, 568);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    for (final lang in ['de', 'ta', 'ar']) {
      await _open(tester, lang: lang);
      await _tap(tester, 'deletion-reason-other');
      expect(tester.takeException(), isNull, reason: lang);
      await tester.pumpWidget(const SizedBox());
    }
  });

  test('every language has the question and the reasons', () {
    for (final lang in kStrings.keys) {
      for (final key in ['deleteWhy', 'deleteWhyMore', 'deleteWhyNote', for (final r in kDeletionReasons) 'deleteReasons.$r']) {
        expect(kStrings[lang]!['settings.account.$key']?.trim(), isNotEmpty, reason: '$lang: $key');
      }
    }
  });
}
