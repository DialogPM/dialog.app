// Auto-answer (state/auto_answer.dart): what the phone does with an offer the core marked, how
// the setting is read, and what is sent back. The locked-phone path itself (full-screen intent
// over the lock screen, foreground service, camera) needs a real phone.

import 'package:chatapp/core/backend.dart';
import 'package:chatapp/features/settings/auto_answer_page.dart'
    show AutoAnswerBanner, AutoAnswerNeed, autoAnswerAccountOfError, autoAnswerAccountsToSend, autoAnswerBanner, autoAnswerMissing, autoAnswerShowRestrictedSteps;
import 'package:chatapp/state/auto_answer.dart';
import 'package:chatapp/state/call_system.dart' show callUnderAutoAnswer;
import 'package:flutter_test/flutter_test.dart';

void main() {
  group('incoming offer', () {
    IncomingPlan plan({bool auto = true, bool autoVideo = true, bool video = true, bool android = true, bool visible = true}) =>
        incomingPlan(autoAnswer: auto, autoAnswerVideo: autoVideo, video: video, android: android, visible: visible);

    test('a marked offer with the app on screen is answered at once, on the loudspeaker', () {
      final p = plan();
      expect(p.answer, isTrue);
      expect(p.whenVisible, isFalse);
      expect(p.speaker, isTrue);
      expect(p.camera, isTrue);
      // A voice call is answered on the loudspeaker too (nobody holds the phone).
      expect(plan(video: false).speaker, isTrue);
      expect(plan(video: false).camera, isFalse);
    });

    test('without the flag it rings as before', () {
      final p = plan(auto: false);
      expect(p.answer, isFalse);
      expect(p.whenVisible, isFalse);
      // The ordinary call: the camera of a video call, the earpiece for a voice call.
      expect(p.camera, isTrue);
      expect(plan(auto: false, video: false).speaker, isFalse);
    });

    test('camera off when the setting says microphone only', () {
      final p = plan(autoVideo: false);
      expect(p.answer, isTrue);
      expect(p.camera, isFalse, reason: 'a video offer is answered with the microphone only');
    });

    test('iOS rings normally whatever the core says', () {
      final p = plan(android: false);
      expect(p.answer, isFalse);
      expect(p.whenVisible, isFalse);
    });

    test('app off screen: never answered there; it rings, the app is brought up, then answered', () {
      // Whatever runs in the background (the auto-answer service included), a call answered
      // with the app off screen would show nothing near the phone and open no camera.
      final p = plan(visible: false);
      expect(p.answer, isFalse);
      expect(p.whenVisible, isTrue, reason: 'the ringing notification brings the app up; answered once visible');
      // Once visible it is answered with the camera the setting asks for.
      expect(p.camera, isTrue);
      expect(plan(visible: false, autoVideo: false).camera, isFalse);
      expect(plan(visible: false, video: false).camera, isFalse);
    });

    test('app off screen: the app brings itself to the front, not left to the full-screen intent', () {
      // The bug this pins: the hidden path only posted the incoming-call notification and waited
      // for its full-screen intent to open the app. Android does that only while the phone is
      // not in use; unlocked (home screen or another app in front) it shows a banner, and with
      // full-screen notifications withdrawn not even over the lock screen. The phone rang with
      // no call screen and the call was never answered.
      expect(plan(visible: false).bringUp, isTrue);
      expect(plan(visible: false, video: false).bringUp, isTrue);
      // Answered at once on screen: nothing to bring up.
      expect(plan().bringUp, isFalse);
      // An ordinary call, or iOS: never pulled to the front by itself.
      expect(plan(auto: false, visible: false).bringUp, isFalse);
      expect(plan(android: false, visible: false).bringUp, isFalse);
    });

    test('fallback: the app never comes up, the call only rings', () {
      // Not answered on the way: the plan for a hidden app holds no answer, so a phone that
      // cannot be brought to the front (full-screen notifications refused, notifications off)
      // rings like any call until it is answered by hand or missed.
      final p = plan(visible: false);
      expect(p.answer, isFalse);
      expect(plan(visible: false, android: false).whenVisible, isFalse, reason: 'iOS: nothing waits for the app');
    });
  });

  test('the call runs under the auto-answer service only when hidden with it running', () {
    expect(callUnderAutoAnswer(appVisible: false, autoAnswerRunning: true), isTrue);
    expect(callUnderAutoAnswer(appVisible: true, autoAnswerRunning: true), isFalse);
    expect(callUnderAutoAnswer(appVisible: false, autoAnswerRunning: false), isFalse);
  });

  test('call signal flags', () {
    final ev = CallSignalEvent.fromJson({
      'account_id': 'a',
      'device_id': 2,
      'call_id': 'c',
      'kind': 'offer',
      'from_me': false,
      'auto_answer': true,
      'auto_answer_video': false,
    });
    expect(ev.autoAnswer, isTrue);
    expect(ev.autoAnswerVideo, isFalse);
    final old = CallSignalEvent.fromJson({'account_id': 'a', 'call_id': 'c', 'kind': 'offer'});
    expect(old.autoAnswer, isFalse, reason: 'an older core never auto-answers');
    // Video without auto-answer means nothing.
    expect(CallSignalEvent.fromJson({'call_id': 'c', 'kind': 'offer', 'auto_answer_video': true}).autoAnswerVideo, isFalse);
  });

  test('settings parse with safe defaults', () {
    expect(AutoAnswerSettings.fromJson({}), AutoAnswerSettings.defaults);
    expect(AutoAnswerSettings.defaults.enabled, isFalse);
    expect(AutoAnswerSettings.defaults.who, AutoAnswerWho.listed);
    expect(AutoAnswerSettings.defaults.video, isTrue);
    final s = AutoAnswerSettings.fromJson({
      'enabled': true,
      'who': 'contacts',
      'video': false,
      'accounts': [
        {'account_id': 'x', 'suspended': true},
        {'account_id': 'y', 'suspended': false},
      ],
    });
    expect(s.who, AutoAnswerWho.contacts);
    expect(s.video, isFalse);
    expect(s.accounts, const [AutoAnswerAccount('x', suspended: true), AutoAnswerAccount('y')]);
    expect(AutoAnswerSettings.fromJson({'who': 'everybody'}).who, AutoAnswerWho.listed, reason: 'unknown reads as the most restrictive');
  });

  test('the service runs only when somebody can be answered', () {
    const on = AutoAnswerSettings(enabled: true);
    expect(autoAnswerWanted(on, callsAllowed: true), isFalse, reason: 'listed, but nobody listed');
    expect(autoAnswerWanted(const AutoAnswerSettings(enabled: true, accounts: [AutoAnswerAccount('x', suspended: true)]), callsAllowed: true), isFalse);
    expect(autoAnswerWanted(const AutoAnswerSettings(enabled: true, accounts: [AutoAnswerAccount('x')]), callsAllowed: true), isTrue);
    expect(autoAnswerWanted(const AutoAnswerSettings(enabled: true, who: AutoAnswerWho.anyone), callsAllowed: true), isTrue);
    expect(autoAnswerWanted(const AutoAnswerSettings(enabled: true, who: AutoAnswerWho.anyone), callsAllowed: false), isFalse);
    expect(autoAnswerWanted(const AutoAnswerSettings(who: AutoAnswerWho.anyone), callsAllowed: true), isFalse);
  });

  test('a suspended account is sent only when added again', () {
    expect(
      autoAnswerAccountsToSend([
        (accountId: 'a', suspended: false, confirm: false),
        (accountId: 'b', suspended: true, confirm: false),
        (accountId: 'c', suspended: true, confirm: true),
      ]),
      ['a', 'c'],
    );
  });

  test('the account named in a not_found error', () {
    const msg = 'no identity key known yet for 0000-b: exchange a message with them, or open their safety number, first';
    expect(autoAnswerAccountOfError(msg, ['0000-a', '0000-b']), '0000-b');
    expect(autoAnswerAccountOfError('something else', ['0000-a']), isNull);
  });

  group('permissions banner', () {
    const all = (overlay: true, fullScreen: true, overlayRestricted: false);
    const none = (overlay: false, fullScreen: false, overlayRestricted: false);

    test('nothing is claimed while off or before the system was read', () {
      expect(autoAnswerBanner(on: false, access: none), AutoAnswerBanner.none);
      expect(autoAnswerBanner(on: false, access: all), AutoAnswerBanner.none);
      expect(autoAnswerBanner(on: true, access: null), AutoAnswerBanner.none);
    });

    test('on with everything allowed is ready', () {
      expect(autoAnswerBanner(on: true, access: all), AutoAnswerBanner.ready);
      expect(autoAnswerMissing(all), isEmpty);
    });

    test('on with either permission missing is blocked, listing what is missing', () {
      expect(autoAnswerBanner(on: true, access: none), AutoAnswerBanner.blocked);
      expect(autoAnswerMissing(none), [AutoAnswerNeed.overlay, AutoAnswerNeed.fullScreen]);
      const noOverlay = (overlay: false, fullScreen: true, overlayRestricted: false);
      expect(autoAnswerBanner(on: true, access: noOverlay), AutoAnswerBanner.blocked);
      expect(autoAnswerMissing(noOverlay), [AutoAnswerNeed.overlay]);
      const noFullScreen = (overlay: true, fullScreen: false, overlayRestricted: false);
      expect(autoAnswerBanner(on: true, access: noFullScreen), AutoAnswerBanner.blocked);
      expect(autoAnswerMissing(noFullScreen), [AutoAnswerNeed.fullScreen]);
    });

    test('the restricted-settings steps only while the overlay is missing and blocked', () {
      expect(autoAnswerShowRestrictedSteps((overlay: false, fullScreen: true, overlayRestricted: true)), isTrue);
      expect(autoAnswerShowRestrictedSteps((overlay: false, fullScreen: true, overlayRestricted: false)), isFalse);
      // Granted after all (restricted settings allowed, then the switch): no steps.
      expect(autoAnswerShowRestrictedSteps((overlay: true, fullScreen: true, overlayRestricted: true)), isFalse);
    });
  });
}
