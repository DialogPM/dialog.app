// Auto-answer (port of the core's engine/auto_answer.rs to the phone): a phone left somewhere on
// purpose (by an elderly parent, in a child's room, as a camera at home) takes one-to-one calls
// from the people the user chose by itself, nobody tapping Answer. The core decides for each
// offer (`autoAnswer` on the call signal); this file holds the setting as the core reports it and
// keeps the Android side ready to obey:
//
// - Android only for now. On iOS the camera cannot run while the app is not on screen and the
//   locked-phone path is untested, so the settings row is hidden there and an offer marked for
//   auto-answer rings as usual.
// - A call is answered by itself only while the app is on screen, exactly as if the user had
//   tapped Answer: the call screen shows, the camera opens (Android gives no camera to an app off
//   screen in a way that can be relied on, and flutter_webrtc reports a camera that failed to
//   open as a working track), and whoever is near the phone sees who is calling. A device must
//   never be in a call with nothing on its screen.
// - Offer arrives with the app hidden (screen off, locked, another app in front, or the process
//   started by a push): it rings as any call, with its incoming-call notification, and the app
//   brings itself to the front over the lock screen with the screen on
//   (AutoAnswerService.bringToFront, which needs "display over other apps" from Android 10 on;
//   the settings page asks for it). The call is answered the moment the app is visible
//   ([autoAnswerAppVisible]). Without that permission the notification's full-screen intent is
//   what brings the app up, which Android does only while the phone is not in use (screen off
//   or locked) and only with full-screen notifications allowed (Android 14+); otherwise it shows
//   a banner with Answer and Decline. With no notification at all (notifications off, the
//   system's do not disturb) the call only rings. In those cases it is answered if someone opens
//   the app while it rings; otherwise it ends as missed. Never answered unseen.
// - While the setting is on, a foreground service (services/auto_answer_service.dart) runs. It
//   is started while the app is visible and keeps the microphone and camera for a call that
//   goes on with the screen off or the app left, and it keeps the connection to the server
//   open in the background (state/background.dart), so the offer arrives without a push.
// - During an auto-answered call the screen is kept on.
//
// The setting belongs to this device alone and changes only with the account password; it is
// reloaded for every account opened and goes when the account is closed.

import 'dart:async';

import 'package:flutter/foundation.dart';

import '../app/globals.dart';
import '../core/backend.dart';
import '../l10n/i18n.dart';
import '../services/auto_answer_service.dart';
import 'call_settings.dart';
import 'calls.dart' show answerWaitingAutoCall;
import 'events.dart' show appInForeground;

/// What the core says (defaults while no account is open).
final autoAnswerSettings = ValueNotifier<AutoAnswerSettings>(AutoAnswerSettings.defaults);

/// The auto-answer service was started and is believed to run: the connection stays open in the
/// background, and a call keeps its microphone and camera if the app is left during it.
final autoAnswerOnline = ValueNotifier<bool>(false);

bool _sessionOpen = false;
bool _listening = false;
Future<void> _sync = Future<void>.value();

/// Whether the service is worth running: auto-answer is on, calls are allowed, and somebody can
/// be answered (with "only chosen accounts", at least one that is not suspended).
bool autoAnswerWanted(AutoAnswerSettings s, {required bool callsAllowed}) =>
    s.enabled && callsAllowed && (s.who != AutoAnswerWho.listed || s.accounts.any((a) => !a.suspended));

/// What to do with an incoming one-to-one offer.
/// [answer]: answer now, without ringing; [camera]: with our camera on; [speaker]: sound on the
/// loudspeaker; [whenVisible]: ring now and answer once the app is visible; [bringUp]: also
/// bring the app to the front by itself (AutoAnswerService.bringToFront) once the ringing
/// notification shows. The full-screen intent alone is not enough: while the phone is in use
/// (unlocked, another app or the home screen in front) Android shows it only as a banner, and
/// with full-screen notifications withdrawn (Android 14+) not even over the lock screen, so the
/// call rang with nothing coming up and was never answered.
typedef IncomingPlan = ({bool answer, bool camera, bool speaker, bool whenVisible, bool bringUp});

/// The decision for an offer. [autoAnswer] / [autoAnswerVideo]: the core's flags; [video]: the
/// offer is a video call; [android]: auto-answer is supported here; [visible]: the app is on
/// screen now. Never answers while the app is not visible, whether or not the auto-answer
/// service runs: a call answered off screen shows nothing to whoever is near the phone.
IncomingPlan incomingPlan({
  required bool autoAnswer,
  required bool autoAnswerVideo,
  required bool video,
  required bool android,
  required bool visible,
}) {
  if (!autoAnswer || !android) return (answer: false, camera: video, speaker: video, whenVisible: false, bringUp: false);
  if (!visible) return (answer: false, camera: video && autoAnswerVideo, speaker: true, whenVisible: true, bringUp: true);
  // Nobody holds the phone: always the loudspeaker; the camera only if the setting allows it.
  return (answer: true, camera: video && autoAnswerVideo, speaker: true, whenVisible: false, bringUp: false);
}

void _listen() {
  if (_listening) return;
  _listening = true;
  callSettings.addListener(() => unawaited(syncAutoAnswerService()));
}

/// The core's setting changed (here: the setting never comes from another device).
void applyAutoAnswer(AutoAnswerSettings s) {
  autoAnswerSettings.value = s;
  unawaited(syncAutoAnswerService());
}

/// An account was opened (loadSession).
Future<void> loadAutoAnswer() async {
  _listen();
  _sessionOpen = true;
  try {
    applyAutoAnswer(await backend.getAutoAnswer());
  } catch (_) {
    // Older core: no auto-answer.
    applyAutoAnswer(AutoAnswerSettings.defaults);
  }
}

/// The account is closed or another one opens: the service stops until the next account says.
void resetAutoAnswer() {
  _sessionOpen = false;
  autoAnswerSettings.value = AutoAnswerSettings.defaults;
  unawaited(syncAutoAnswerService());
}

/// Saves a change (the password is always needed). Throws the core's error.
Future<AutoAnswerSettings> saveAutoAnswer({
  required String password,
  bool? enabled,
  AutoAnswerWho? who,
  bool? video,
  List<String>? accounts,
}) async {
  final s = await backend.setAutoAnswer(password: password, enabled: enabled, who: who, video: video, accounts: accounts);
  applyAutoAnswer(s);
  return s;
}

/// Starts, updates or stops the service to match the setting. Starting needs the app on screen
/// (otherwise it waits for [autoAnswerAppVisible]). Serialized: the last call wins.
Future<void> syncAutoAnswerService() {
  final next = _sync.then((_) => _syncNow()).catchError((Object e) => debugPrint('auto-answer: $e'));
  _sync = next;
  return next;
}

Future<void> _syncNow() async {
  if (!AutoAnswerService.supported) return;
  final s = autoAnswerSettings.value;
  if (!_sessionOpen || !autoAnswerWanted(s, callsAllowed: callsAllowed())) {
    autoAnswerOnline.value = false;
    await AutoAnswerService.stop();
    return;
  }
  if (!appInForeground) return;
  final ok = await AutoAnswerService.start(
    title: tr('autoAnswer.active'),
    text: tr('mobile.autoAnswer.notifText'),
    channelName: tr('mobile.autoAnswer.channel'),
    video: s.video,
  );
  autoAnswerOnline.value = ok;
}

/// The app came to the foreground: the service is started again (Android may have refused it
/// from the background, or stopped it since), and a call that rings because it arrived while
/// the service was not running is answered now.
void autoAnswerAppVisible() {
  if (!AutoAnswerService.supported) return;
  unawaited(syncAutoAnswerService());
  unawaited(answerWaitingAutoCall());
}

/// Whether an auto-answer offer can be answered now: only while the app is on screen.
bool autoAnswerVisibleNow() => AutoAnswerService.supported && appInForeground;
