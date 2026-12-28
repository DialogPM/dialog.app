import 'dart:convert';
import 'dart:io';
import 'dart:ui' as ui;

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/features/calls/calls_page.dart';
import 'package:chatapp/features/calls/dial_pad.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';
import 'package:chatapp/util/dial_pad.dart';
import 'package:flutter/material.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

const _maria = '5102334876210094';
const _me = '8978661549618667';
const _blocked = '6655443322110099';

Json _found(String number, {String id = 'acc-x', String name = '@someone', bool me = false, String? username}) => {
      'account_id': id, 'number': number, 'username': username, 'display_name': name, 'avatar_path': null, 'is_me': me,
    };

/// A backend that answers the directory lookup only, and records what was asked.
List<String> _fakeBackend() {
  final asked = <String>[];
  backend = Backend((cmd, req) async {
    if (cmd != 'find_account') return 'null';
    final q = (jsonDecode(req) as Map)['query'] as String;
    asked.add(q);
    return switch (q) {
      _maria => jsonEncode(_found(q, id: 'acc-maria', name: 'Maria Popescu', username: 'maria.popescu')),
      _me => jsonEncode(_found(q, id: 'me', name: 'Alex (You)', me: true)),
      _blocked => jsonEncode(_found(q, id: 'acc-marco', name: 'Marco')),
      _ => 'null',
    };
  }, const Stream.empty());
  return asked;
}

Widget _app(Widget child, {String lang = 'en', bool dark = false}) => UncontrolledProviderScope(
      container: container,
      child: MaterialApp(
        debugShowCheckedModeBanner: false,
        theme: buildTheme(ChatTokens.build(Direction.a, dark: dark)),
        home: L10n(lang: lang, child: Directionality(textDirection: lang == 'ar' ? TextDirection.rtl : TextDirection.ltr, child: child)),
      ),
    );

Future<void> _dial(WidgetTester tester, String digits) async {
  for (final d in digits.split('')) {
    await tester.tap(find.byKey(ValueKey('dial-$d')));
    await tester.pump();
  }
}

String _shown(WidgetTester tester) => tester.widget<Text>(find.byKey(const ValueKey('dial-digits'))).data!;

bool _enabled(WidgetTester tester, String key) => tester.widget<Opacity>(find.descendant(of: find.byKey(ValueKey(key)), matching: find.byType(Opacity))).opacity == 1;

void main() {
  group('dial pad rules', () {
    test('groups the digits by four as they are typed', () {
      expect(formatDialed(''), '');
      expect(formatDialed('8978'), '8978');
      expect(formatDialed('89786'), '8978\u00a06');
      expect(formatDialed('8978661549618667'), '8978\u00a06615\u00a04961\u00a08667');
    });

    test('takes digits up to 16, nothing else', () {
      var n = '';
      for (final d in '89786615496186679'.split('')) {
        n = pressDigit(n, d);
      }
      expect(n, '8978661549618667');
      expect(pressDigit('12', 'a'), '12');
      expect(pressDigit('12', '12'), '12');
      expect(isCompleteNumber(n), isTrue);
      expect(isCompleteNumber('123'), isFalse);
    });

    test('pastes a whole number in any common form', () {
      expect(pasteNumber('12', '8978 6615 4961 8667'), '8978661549618667');
      expect(pasteNumber('', '8978-6615-4961-8667'), '8978661549618667');
      expect(pasteNumber('', ' 8978.6615.4961.8667\n'), '8978661549618667');
      expect(pasteNumber('', '8978\u00a06615\u202f4961 8667'), '8978661549618667');
      expect(pasteNumber('', '8978–6615–4961–8667'), '8978661549618667');
    });

    test('adds a few pasted digits to what was typed', () {
      expect(pasteNumber('8978', '6615'), '89786615');
      expect(pasteNumber('897866154961', '86671234'), '8978661549618667');
    });

    test('ignores pastes that are not a number', () {
      expect(pasteNumber('12', 'hello'), isNull);
      expect(pasteNumber('12', '+40 721 000 000'), isNull);
      expect(pasteNumber('12', 'https://dialog.pm/8978661549618667'), isNull);
      expect(pasteNumber('12', '89786615496186671'), isNull);
      expect(pasteNumber('12', '   '), isNull);
      expect(pasteNumber('12', '- -'), isNull);
    });

    test('knows that no account number starts with 0', () {
      expect(canExist('0978661549618667'), isFalse);
      expect(canExist('8978661549618667'), isTrue);
      expect(canExist('897866'), isFalse);
    });
  });

  group('dial pad', () {
    late List<String> asked;
    late List<(String, bool)> calls;

    setUp(() {
      container = ProviderContainer();
      asked = _fakeBackend();
      calls = [];
    });

    Widget pad() => Scaffold(body: DialPad(onCall: (id, video) async => calls.add((id, video))));

    testWidgets('groups as it is typed, looks up only the whole number, then calls', (tester) async {
      await tester.pumpWidget(_app(pad()));
      expect(find.text('Type the 16-digit number'), findsOneWidget);
      await _dial(tester, '51023348');
      expect(_shown(tester), '5102\u00a03348');
      expect(find.text('8 of 16 digits'), findsOneWidget);
      await tester.pump(const Duration(seconds: 1));
      expect(asked, isEmpty, reason: 'a part of a number is never looked up');
      expect(_enabled(tester, 'dial-voice'), isFalse);
      expect(_enabled(tester, 'dial-video'), isFalse);

      await _dial(tester, '76210094');
      expect(_shown(tester), '5102\u00a03348\u00a07621\u00a00094');
      expect(find.text('Searching…'), findsOneWidget);
      // A 17th digit is ignored.
      await _dial(tester, '9');
      expect(_shown(tester), '5102\u00a03348\u00a07621\u00a00094');
      await tester.pump(const Duration(milliseconds: 450));
      await tester.pump();
      expect(asked, [_maria], reason: 'one lookup, once all 16 digits are there');
      expect(find.text('Maria Popescu'), findsOneWidget);
      expect(find.text('@maria.popescu'), findsOneWidget);
      expect(_enabled(tester, 'dial-voice'), isTrue);
      expect(_enabled(tester, 'dial-video'), isTrue);

      await tester.tap(find.byKey(const ValueKey('dial-video')));
      await tester.pump();
      expect(calls, [('acc-maria', true)]);
      await tester.tap(find.byKey(const ValueKey('dial-voice')));
      await tester.pump();
      expect(calls.last, ('acc-maria', false));

      // Deleting a digit takes the account away and turns the buttons off again.
      await tester.tap(find.byKey(const ValueKey('dial-delete')));
      await tester.pump();
      expect(_shown(tester), '5102\u00a03348\u00a07621\u00a0009');
      expect(find.text('Maria Popescu'), findsNothing);
      expect(_enabled(tester, 'dial-voice'), isFalse);

      // Holding delete clears the number.
      await tester.longPress(find.byKey(const ValueKey('dial-delete')));
      await tester.pump();
      expect(_shown(tester), '•••• •••• •••• ••••');
      expect(find.byKey(const ValueKey('dial-delete')), findsNothing);
    });

    testWidgets('a number nobody has, one starting with 0, ourselves and a blocked account cannot be called', (tester) async {
      store.upsertContact(Contact.fromJson({'account_id': 'acc-marco', 'number': _blocked, 'display_name': 'Marco', 'blocked': true}));
      await tester.pumpWidget(_app(pad()));

      await _dial(tester, '1111222233334444');
      await tester.pump(const Duration(milliseconds: 450));
      await tester.pump();
      expect(find.text('No account found'), findsOneWidget);
      expect(_enabled(tester, 'dial-voice'), isFalse);

      await tester.longPress(find.byKey(const ValueKey('dial-delete')));
      await _dial(tester, '0978661549618667');
      await tester.pump(const Duration(milliseconds: 450));
      expect(find.text('No account found'), findsOneWidget);
      expect(asked, ['1111222233334444'], reason: 'no account number starts with 0: not asked');

      await tester.longPress(find.byKey(const ValueKey('dial-delete')));
      await _dial(tester, _me);
      await tester.pump(const Duration(milliseconds: 450));
      await tester.pump();
      expect(find.text('This is your own number'), findsOneWidget);
      expect(find.text('YOU'), findsOneWidget);
      expect(_enabled(tester, 'dial-voice'), isFalse);

      await tester.longPress(find.byKey(const ValueKey('dial-delete')));
      await _dial(tester, _blocked);
      await tester.pump(const Duration(milliseconds: 450));
      await tester.pump();
      expect(find.text('Blocked. Unblock to call.'), findsOneWidget);
      expect(_enabled(tester, 'dial-voice'), isFalse);
      expect(_enabled(tester, 'dial-video'), isFalse);
      await tester.tap(find.byKey(const ValueKey('dial-voice')));
      await tester.pump();
      expect(calls, isEmpty);
    });

    testWidgets('a long press on the number pastes it', (tester) async {
      String clip = '5102-3348-7621-0094';
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
        if (call.method == 'Clipboard.getData') return {'text': clip};
        return null;
      });
      addTearDown(() => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(SystemChannels.platform, null));
      await tester.pumpWidget(_app(pad()));
      await tester.longPress(find.byKey(const ValueKey('dial-number')));
      await tester.pump();
      expect(_shown(tester), '5102\u00a03348\u00a07621\u00a00094');
      clip = 'not a number';
      await tester.longPress(find.byKey(const ValueKey('dial-number')));
      await tester.pump();
      expect(_shown(tester), '5102\u00a03348\u00a07621\u00a00094');
      await tester.pump(const Duration(milliseconds: 450));
    });

    testWidgets('digits and keys stay left to right in right-to-left languages', (tester) async {
      await tester.pumpWidget(_app(pad(), lang: 'ar'));
      final one = tester.getCenter(find.byKey(const ValueKey('dial-1')));
      final three = tester.getCenter(find.byKey(const ValueKey('dial-3')));
      expect(one.dx, lessThan(three.dx));
      final video = tester.getCenter(find.byKey(const ValueKey('dial-video')));
      final voice = tester.getCenter(find.byKey(const ValueKey('dial-voice')));
      expect(video.dx, lessThan(voice.dx));
    });

    testWidgets('"Start a call" opens and closes the pad from its header', (tester) async {
      await tester.pumpWidget(_app(const StartCallPage()));
      expect(find.byType(DialPad), findsNothing);
      await tester.tap(find.byKey(const ValueKey('dial-toggle')));
      await tester.pump();
      expect(find.byType(DialPad), findsOneWidget);
      expect(find.byTooltip('Show contacts'), findsOneWidget);
      await tester.tap(find.byKey(const ValueKey('dial-toggle')));
      await tester.pump();
      expect(find.byType(DialPad), findsNothing);
      expect(find.byTooltip('Dial a number'), findsOneWidget);
    });
  });

  // Pictures of the pad with the app's fonts, for looking at it: written only when
  // DIALPAD_PNG_DIR names a folder (flutter test --dart-define is not needed: an environment
  // variable).
  final out = Platform.environment['DIALPAD_PNG_DIR'];
  testWidgets('pictures of the pad', (tester) async {
    await tester.runAsync(() async {
      for (final (family, file) in [('PlusJakartaSans', 'assets/fonts/PlusJakartaSans.ttf'), ('JetBrainsMono', 'assets/fonts/JetBrainsMono.ttf')]) {
        final bytes = File(file).readAsBytesSync();
        await (FontLoader(family)..addFont(Future.value(ByteData.view(bytes.buffer)))).load();
      }
    });
    tester.view.physicalSize = const Size(390 * 2, 844 * 2);
    tester.view.devicePixelRatio = 2;
    addTearDown(tester.view.reset);
    for (final dark in [false, true]) {
      for (final (name, digits) in [('empty', ''), ('found', _maria), ('notfound', '1111222233334444')]) {
        container = ProviderContainer();
        _fakeBackend();
        final boundary = GlobalKey();
        await tester.pumpWidget(_app(RepaintBoundary(key: boundary, child: const StartCallPage()), dark: dark));
        await tester.tap(find.byKey(const ValueKey('dial-toggle')));
        await tester.pump();
        await _dial(tester, digits);
        await tester.pump(const Duration(milliseconds: 450));
        await tester.pump();
        final ro = boundary.currentContext!.findRenderObject()! as RenderRepaintBoundary;
        await tester.runAsync(() async {
          final img = await ro.toImage(pixelRatio: 2);
          final png = (await img.toByteData(format: ui.ImageByteFormat.png))!.buffer.asUint8List();
          File('$out/mobile-$name-${dark ? 'dark' : 'light'}.png').writeAsBytesSync(png);
        });
      }
    }
  }, skip: out == null);
}
