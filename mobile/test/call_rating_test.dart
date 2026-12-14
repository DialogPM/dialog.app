import 'dart:convert';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/features/calls/call_rating_sheet.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/state/call_rating.dart';
import 'package:chatapp/state/prefs.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';
import 'package:chatapp/widgets/ui.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

const _hour = 60 * 60 * 1000;
const _t0 = 1800000000000;

Widget _app({required bool video, String lang = 'en', bool dark = false}) => UncontrolledProviderScope(
      container: container,
      child: MaterialApp(
        theme: buildTheme(ChatTokens.build(Direction.a, dark: dark)),
        home: L10n(lang: lang, child: Scaffold(body: Align(alignment: Alignment.bottomCenter, child: CallRatingSheet(video: video)))),
      ),
    );

Finder _key(String k) => find.byKey(ValueKey(k));

void main() {
  test('only connected calls of at least 10 seconds count', () {
    expect(callCanBeRated(connected: true, durationMs: 10000), isTrue);
    expect(callCanBeRated(connected: true, durationMs: 9999), isFalse);
    expect(callCanBeRated(connected: false, durationMs: 0), isFalse);
    expect(callCanBeRated(connected: false, durationMs: 60000), isFalse);
  });

  test('asks after the first call, then every 4 calls and at most once a day', () {
    // Never asked.
    expect(shouldAskCallRating(callsSinceAsk: 1, lastAskAt: 0, now: _t0), isTrue);
    expect(shouldAskCallRating(callsSinceAsk: 0, lastAskAt: 0, now: _t0), isFalse);
    // Asked before: the next three calls pass in silence, however long ago that was.
    for (var calls = 1; calls <= 3; calls++) {
      expect(shouldAskCallRating(callsSinceAsk: calls, lastAskAt: _t0, now: _t0 + 100 * _hour), isFalse, reason: '$calls calls');
    }
    // The fourth call asks, but not within 24 hours of the last time.
    expect(shouldAskCallRating(callsSinceAsk: 4, lastAskAt: _t0, now: _t0 + 23 * _hour), isFalse);
    expect(shouldAskCallRating(callsSinceAsk: 4, lastAskAt: _t0, now: _t0 + 24 * _hour), isTrue);
    // Many calls in one day: still waits for the day to pass, then asks at the next call.
    expect(shouldAskCallRating(callsSinceAsk: 30, lastAskAt: _t0, now: _t0 + _hour), isFalse);
    expect(shouldAskCallRating(callsSinceAsk: 31, lastAskAt: _t0, now: _t0 + 25 * _hour), isTrue);
    // The clock was set back: the day cannot be measured, the call count alone decides.
    expect(shouldAskCallRating(callsSinceAsk: 4, lastAskAt: _t0, now: _t0 - _hour), isTrue);
    expect(shouldAskCallRating(callsSinceAsk: 3, lastAskAt: _t0, now: _t0 - _hour), isFalse);
  });

  test('issues about the picture are offered only for video calls', () {
    expect(callRatingIssuesFor(video: false), ['cut', 'echo', 'silent', 'delay', 'noise', 'dropped', 'slow']);
    expect(callRatingIssuesFor(video: true), ['cut', 'echo', 'silent', 'delay', 'noise', 'frozen', 'blurry', 'dropped', 'slow']);
  });

  test('issues are sent only with 1 to 3 stars', () {
    const chosen = {'slow', 'echo', 'frozen'};
    expect(callRatingIssuesToSend(stars: 2, video: true, chosen: chosen), ['echo', 'frozen', 'slow']);
    expect(callRatingIssuesToSend(stars: 3, video: false, chosen: chosen), ['echo', 'slow']);
    expect(callRatingIssuesToSend(stars: 4, video: true, chosen: chosen), isEmpty);
    expect(callRatingIssuesToSend(stars: 5, video: true, chosen: chosen), isEmpty);
    expect(callRatingIssuesToSend(stars: 1, video: true, chosen: const {'unknown'}), isEmpty);
  });

  test('the counter and the time of the last question are kept in the preferences', () {
    final p = const Prefs().copyWith(callRatingCalls: 3, callRatingAskedAt: _t0);
    final back = Prefs.fromJson(p.toJson());
    expect(back.callRatingCalls, 3);
    expect(back.callRatingAskedAt, _t0);
    expect(Prefs.fromJson(const {}).callRatingCalls, 0);
    expect(Prefs.fromJson(const {}).callRatingAskedAt, 0);
  });

  test('every language has the texts of the question', () {
    const keys = ['title', 'notNow', 'send', 'whatWrong', 'privacy', 'stars', ...kCallRatingIssues];
    for (final l in kLanguages) {
      for (final k in keys) {
        final key = 'mobile.callRating.$k';
        final text = translate(l.code, key, args: {'n': 3});
        expect(text, isNot(key), reason: '${l.code} $key');
        // "Echo" is the same word in several languages.
        if (l.code != 'en' && k != 'echo') expect(text, isNot(translate('en', key, args: {'n': 3})), reason: '${l.code} $key is the English text');
      }
    }
  });

  group('the sheet', () {
    late List<(String, Map<String, dynamic>)> sent;

    setUp(() {
      sent = [];
      container = ProviderContainer();
      backend = Backend((cmd, reqJson) async {
        sent.add((cmd, Map<String, dynamic>.from(jsonDecode(reqJson) as Map)));
        return 'null';
      }, const Stream.empty());
    });

    testWidgets('Send waits for a star; a good rating sends no issues', (tester) async {
      await tester.pumpWidget(_app(video: true));
      expect(find.text('Rate the call quality'), findsOneWidget);
      expect(find.textContaining('anonymous'), findsOneWidget);
      expect(tester.widget<Btn>(_key('call-rating-send')).onPressed, isNull);
      expect(find.text('What went wrong?'), findsNothing);
      // A bad rating offers the issues; raising it to a good one hides and drops them.
      await tester.tap(_key('call-rating-star-2'));
      await tester.pump();
      expect(find.text('What went wrong?'), findsOneWidget);
      await tester.tap(_key('call-rating-issue-echo'));
      await tester.tap(_key('call-rating-star-5'));
      await tester.pump();
      expect(find.text('What went wrong?'), findsNothing);
      await tester.tap(_key('call-rating-send'));
      await tester.pump();
      expect(sent.single.$1, 'call_feedback');
      expect(sent.single.$2, {'stars': 5, 'video': true, 'issues': <String>[], 'version': kAppVersion});
    });

    testWidgets('a bad rating of a voice call sends what was ticked, without the picture issues', (tester) async {
      await tester.pumpWidget(_app(video: false, lang: 'ro', dark: true));
      expect(find.text('Evaluează calitatea apelului'), findsOneWidget);
      await tester.tap(_key('call-rating-star-3'));
      await tester.pump();
      expect(find.text('Ce nu a mers bine?'), findsOneWidget);
      expect(_key('call-rating-issue-frozen'), findsNothing);
      expect(_key('call-rating-issue-blurry'), findsNothing);
      await tester.tap(find.text('S-a conectat greu'));
      await tester.tap(find.text('Sunet întrerupt'));
      await tester.tap(find.text('Ecou'));
      await tester.pump();
      // Ticked twice: not chosen.
      await tester.tap(find.text('Ecou'));
      await tester.pump();
      await tester.tap(find.text('Trimite'));
      await tester.pump();
      expect(sent.single.$1, 'call_feedback');
      expect(sent.single.$2, {'stars': 3, 'video': false, 'issues': ['cut', 'slow'], 'version': kAppVersion});
    });

    testWidgets('video calls offer the picture issues; the stars are labelled', (tester) async {
      final handle = tester.ensureSemantics();
      await tester.pumpWidget(_app(video: true));
      await tester.tap(_key('call-rating-star-1'));
      await tester.pump();
      expect(find.text('Picture froze'), findsOneWidget);
      expect(find.text('Picture was unclear'), findsOneWidget);
      for (var n = 1; n <= 5; n++) {
        expect(find.bySemanticsLabel('$n of 5 stars'), findsOneWidget);
      }
      handle.dispose();
    });

    testWidgets('Not now sends nothing', (tester) async {
      await tester.pumpWidget(_app(video: false));
      await tester.tap(_key('call-rating-star-1'));
      await tester.pump();
      await tester.tap(_key('call-rating-not-now'));
      await tester.pump();
      expect(sent, isEmpty);
    });
  });
}
