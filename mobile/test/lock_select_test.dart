// "Lock now" (state/actions.dart) and "Select text" (conversation/message_bubble.dart).

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/features/conversation/message_bubble.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/state/actions.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';

void main() {
  test('lock now is offered only with the app lock on for the open account', () {
    container = ProviderContainer();
    store.set((d) => d.copyWith(
          appState: AppState.fromJson({
            'status': 'ready',
            'account': {'account_id': 'me', 'number': '1234', 'server_url': 'https://x.test'},
          }),
        ));
    expect(canLockNow, isFalse);
    lockNow();
    expect(appData.locked, isFalse);
    prefsNotifier.update((p) => p.copyWith(lockedAccounts: {'me'}));
    expect(canLockNow, isTrue);
    lockNow();
    expect(appData.locked, isTrue);
    expect(canLockNow, isFalse);
  });

  testWidgets('selectable message text keeps formatting and does not hold a hidden spoiler', (tester) async {
    container = ProviderContainer();
    await tester.pumpWidget(UncontrolledProviderScope(
      container: container,
      child: MaterialApp(
        theme: buildTheme(ChatTokens.build(Direction.a, dark: false)),
        home: L10n(
          lang: 'en',
          child: Builder(
            builder: (context) => Scaffold(
              body: RichMessageText(
                text: 'see *this* and ||secret||',
                style: const TextStyle(fontSize: 16),
                link: Colors.blue,
                codeBg: Colors.grey,
                selectable: true,
              ),
            ),
          ),
        ),
      ),
    ));
    final text = tester.widget<SelectableText>(find.byType(SelectableText)).textSpan!.toPlainText();
    expect(text, startsWith('see this and '));
    expect(text, isNot(contains('secret')));
    await tester.longPressAt(tester.getTopLeft(find.byType(SelectableText)) + const Offset(10, 8));
    await tester.pumpAndSettle();
    expect(find.text('Copy'), findsOneWidget);
  });
}
