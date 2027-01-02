// Replying to a message by swiping it (features/conversation/reply_swipe.dart).

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

import 'package:chatapp/features/conversation/reply_swipe.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';

void main() {
  var replied = 0, pressed = 0;

  Future<void> pump(
    WidgetTester tester, {
    bool enabled = true,
    TextDirection direction = TextDirection.ltr,
  }) async {
    replied = pressed = 0;
    await tester.pumpWidget(
      MaterialApp(
        theme: buildTheme(ChatTokens.build(Direction.a, dark: false)),
        home: Directionality(
          textDirection: direction,
          child: Scaffold(
            body: ListView(
              children: [
                ReplySwipe(
                  enabled: enabled,
                  onReply: () => replied++,
                  child: GestureDetector(
                    behavior: HitTestBehavior.opaque,
                    onLongPress: () => pressed++,
                    child: const SizedBox(height: 60, child: Text('hello')),
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }

  testWidgets('a swipe to the right replies, a short one does not', (
    tester,
  ) async {
    await pump(tester);
    await tester.dragFrom(const Offset(200, 30), const Offset(45, 0));
    await tester.pumpAndSettle();
    expect(replied, 0);
    await tester.dragFrom(const Offset(200, 30), const Offset(140, 0));
    await tester.pumpAndSettle();
    expect(replied, 1);
    // Back in place.
    expect(find.byKey(const ValueKey('reply-swipe-mark')), findsNothing);
  });

  testWidgets(
    'the arrow shows while the message is moved; to the left nothing happens',
    (tester) async {
      await pump(tester);
      final g = await tester.startGesture(const Offset(200, 30));
      await g.moveBy(const Offset(30, 0));
      await g.moveBy(const Offset(40, 0));
      await tester.pump();
      expect(find.byKey(const ValueKey('reply-swipe-mark')), findsOneWidget);
      // Brought back before letting go: no reply.
      await g.moveBy(const Offset(-60, 0));
      await g.up();
      await tester.pumpAndSettle();
      expect(replied, 0);
      await tester.dragFrom(const Offset(400, 30), const Offset(-200, 0));
      await tester.pumpAndSettle();
      expect(replied, 0);
    },
  );

  testWidgets('in a right-to-left language the swipe goes to the left', (
    tester,
  ) async {
    await pump(tester, direction: TextDirection.rtl);
    await tester.dragFrom(const Offset(400, 30), const Offset(140, 0));
    await tester.pumpAndSettle();
    expect(replied, 0);
    await tester.dragFrom(const Offset(400, 30), const Offset(-140, 0));
    await tester.pumpAndSettle();
    expect(replied, 1);
  });

  testWidgets('a drag from the edge is left to the back gesture', (
    tester,
  ) async {
    await pump(tester);
    await tester.dragFrom(const Offset(5, 30), const Offset(200, 0));
    await tester.pumpAndSettle();
    expect(replied, 0);
  });

  testWidgets(
    'turned off it does nothing, and the long press still reaches the message',
    (tester) async {
      await pump(tester, enabled: false);
      await tester.dragFrom(const Offset(200, 30), const Offset(140, 0));
      await tester.pumpAndSettle();
      expect(replied, 0);
      await pump(tester);
      await tester.longPressAt(const Offset(200, 30));
      await tester.pumpAndSettle();
      expect(pressed, 1);
    },
  );
}
