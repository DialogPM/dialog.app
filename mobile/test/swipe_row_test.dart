// Swiping a chat in the list (features/chats/swipe_row.dart).

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

import 'package:chatapp/features/chats/swipe_row.dart';
import 'package:chatapp/state/prefs.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';
import 'package:chatapp/widgets/dialogs.dart';

void main() {
  var archived = 0, muted = 0, tapped = 0, more = 0;

  Future<void> pump(WidgetTester tester) async {
    archived = muted = tapped = more = 0;
    await tester.pumpWidget(MaterialApp(
      theme: buildTheme(ChatTokens.build(Direction.a, dark: false)),
      home: Scaffold(
        body: ListView(children: [
          for (final name in ['one', 'two'])
            SwipeRow(
              key: ValueKey(name),
              actions: [
                SheetAction(label: 'Pin', icon: 'pin', onTap: () {}),
                SheetAction(label: 'Mute', icon: 'mute', onTap: () => muted++),
              ],
              trailing: [
                SheetAction(label: 'More', icon: 'more', onTap: () => more++),
                SheetAction(label: 'Archive now', icon: 'archive', onTap: () => archived++),
              ],
              fullLabel: 'Archive',
              fullIcon: 'archive',
              onFull: () => archived++,
              child: GestureDetector(behavior: HitTestBehavior.opaque, onTap: () => tapped++, child: SizedBox(height: 72, child: Text(name))),
            ),
        ]),
      ),
    ));
  }

  testWidgets('left past the threshold archives, a short swipe archives nothing', (tester) async {
    await pump(tester);
    await tester.dragFrom(const Offset(500, 30), const Offset(-40, 0));
    await tester.pumpAndSettle();
    expect(archived, 0);
    expect(find.text('More'), findsNothing);
    await tester.dragFrom(const Offset(500, 30), const Offset(-400, 0));
    await tester.pumpAndSettle();
    expect(archived, 1);
    // Back in place, with nothing uncovered.
    expect(find.text('More'), findsNothing);
    await tester.tapAt(const Offset(500, 30));
    expect(tapped, 1);
  });

  testWidgets('left uncovers more options and archive; each button does its own', (tester) async {
    await pump(tester);
    await tester.dragFrom(const Offset(500, 30), const Offset(-120, 0));
    await tester.pumpAndSettle();
    expect(archived, 0);
    expect(find.text('More'), findsOneWidget);
    expect(find.text('Archive now'), findsOneWidget);
    await tester.tap(find.text('More'));
    await tester.pumpAndSettle();
    expect(more, 1);
    expect(find.text('More'), findsNothing);
    await tester.dragFrom(const Offset(500, 30), const Offset(-120, 0));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Archive now'));
    await tester.pumpAndSettle();
    expect(archived, 1);
    // A tap on the row covers them again and does not open the chat.
    await tester.dragFrom(const Offset(500, 30), const Offset(-120, 0));
    await tester.pumpAndSettle();
    await tester.tapAt(const Offset(200, 30));
    await tester.pumpAndSettle();
    expect(tapped, 0);
    expect(find.text('More'), findsNothing);
  });

  testWidgets('a drag that starts from the buttons of one side does not reach the other', (tester) async {
    await pump(tester);
    await tester.dragFrom(const Offset(500, 30), const Offset(-120, 0));
    await tester.pumpAndSettle();
    await tester.dragFrom(const Offset(300, 30), const Offset(400, 0));
    await tester.pumpAndSettle();
    expect(find.text('Mute'), findsNothing);
    expect(find.text('More'), findsNothing);
  });

  testWidgets('right uncovers the buttons; a tap on the row covers them again', (tester) async {
    await pump(tester);
    await tester.dragFrom(const Offset(200, 30), const Offset(160, 0));
    await tester.pumpAndSettle();
    expect(find.text('Mute'), findsOneWidget);
    await tester.tapAt(const Offset(500, 30));
    await tester.pumpAndSettle();
    expect(tapped, 0);
    expect(find.text('Mute'), findsNothing);
    await tester.dragFrom(const Offset(200, 30), const Offset(160, 0));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Mute'));
    await tester.pumpAndSettle();
    expect(muted, 1);
    expect(archived, 0);
    await tester.tapAt(const Offset(500, 30));
    expect(tapped, 1);
  });

  testWidgets('one row open at a time', (tester) async {
    await pump(tester);
    await tester.dragFrom(const Offset(200, 30), const Offset(160, 0));
    await tester.pumpAndSettle();
    await tester.dragFrom(const Offset(200, 100), const Offset(160, 0));
    await tester.pumpAndSettle();
    expect(find.text('Mute'), findsOneWidget);
  });

  testWidgets('a drag from the edge is left to the back gesture', (tester) async {
    await pump(tester);
    await tester.dragFrom(const Offset(5, 30), const Offset(200, 0));
    await tester.pumpAndSettle();
    expect(find.text('Mute'), findsNothing);
  });

  test('the setting is on by default and kept', () {
    expect(Prefs.fromJson(const {}).chatSwipe, isTrue);
    expect(Prefs.fromJson(const Prefs().copyWith(chatSwipe: false).toJson()).chatSwipe, isFalse);
  });
}
