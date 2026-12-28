// Keeps the system in step with the call in progress (1:1 or group), whatever started it:
//
// - Android: the foreground service of the call (services/ongoing_call.dart) runs from the
//   moment the call is placed or answered until it ends (started while the app is in the
//   foreground: Android refuses the microphone type to a service started in the background), so the microphone / camera keep working and the
//   process is not frozen with the screen locked; the proximity wake lock is held for voice
//   calls on the earpiece.
// - iOS: CallKit (services/callkit.dart) is driven from calls.dart / group_calls.dart directly,
//   where the events happen. Only the proximity sensor is switched from here, for voice calls
//   on the earpiece (screen dark at the ear, as on Android).
// - Both: the audio output (state/audio_route.dart) is released once no call is left. It is
//   taken by whichever call starts its media first; a one-to-one call that continues as a group
//   call keeps it, so neither call can release it on its own.
// - Android, auto-answer (state/auto_answer.dart): a call that becomes active while the app is
//   hidden cannot start the ongoing-call service (Android refuses the start, or gives it no
//   microphone). When the auto-answer service runs, which was started while the app was visible
//   and keeps the microphone and camera, the call runs under it instead: its notification turns
//   into the call's with "Hang up", and a partial wake lock keeps the CPU awake until the end.
// - Android: the call is also registered with the system's telephony framework
//   (state/call_telecom.dart). Android and iOS: the picture-in-picture window of video calls
//   (state/call_pip.dart).

import 'dart:async';

import '../l10n/i18n.dart';
import '../services/auto_answer_service.dart';
import '../services/callkit.dart';
import '../services/ongoing_call.dart';
import 'audio_route.dart';
import 'auto_answer.dart' show autoAnswerOnline;
import 'call_pip.dart';
import 'call_telecom.dart';
import 'calls.dart';
import 'events.dart' show appInForeground;
import 'group_calls.dart';

({bool active, bool video, bool proximity})? _applied;

/// The call in progress runs under the auto-answer service, not the ongoing-call service.
bool _underAutoAnswer = false;

/// A call kept for this long at most holds the wake lock (renewed whenever the call changes).
const _callWake = Duration(hours: 4);

/// Where the call in progress runs on Android: under the auto-answer service when the app is
/// hidden as it begins and that service runs (the ongoing-call service cannot start then).
bool callUnderAutoAnswer({required bool appVisible, required bool autoAnswerRunning}) => !appVisible && autoAnswerRunning;

/// Starts following [callState] and [groupCallState] (main.dart).
void initCallSystem() {
  callState.addListener(_releaseAudio);
  groupCallState.addListener(_releaseAudio);
  initCallTelecom();
  initCallPip();
  if (!OngoingCall.supported && !CallKit.supported) return;
  OngoingCall.onHangUp = () {
    if (callState.value != null) {
      unawaited(hangUp());
    } else if (groupCallState.value != null) {
      unawaited(leaveGroupCall());
    }
  };
  AutoAnswerService.onHangUp = OngoingCall.onHangUp;
  callState.addListener(_sync);
  groupCallState.addListener(_sync);
  audioOutput.state.addListener(_sync);
}

void _releaseAudio() {
  if (callState.value == null && groupCallState.value == null) unawaited(audioOutput.end());
}

void _sync() {
  final call = callState.value;
  final group = groupCallState.value;
  var active = false;
  var video = false;
  if (call != null && call.phase != CallPhase.incoming) {
    active = true;
    video = call.video;
  } else if (group != null && (group.phase == GroupCallPhase.joining || group.phase == GroupCallPhase.active)) {
    active = true;
    video = group.video;
  }
  final next = (active: active, video: video, proximity: active && !video && audioOutput.atEar);
  final prev = _applied;
  if (prev == next) return;
  _applied = next;
  if (active && (prev == null || !prev.active || prev.video != video)) {
    final begins = prev == null || !prev.active;
    if (begins) _underAutoAnswer = callUnderAutoAnswer(appVisible: appInForeground, autoAnswerRunning: autoAnswerOnline.value);
    unawaited(_startCallService(video));
  }
  if ((prev?.proximity ?? false) != next.proximity) {
    // Each one is a no-op off its platform.
    unawaited(OngoingCall.setProximity(next.proximity));
    unawaited(CallKit.setProximity(next.proximity));
  }
  if (!active && prev?.active == true) {
    if (_underAutoAnswer) {
      _underAutoAnswer = false;
      unawaited(AutoAnswerService.idle());
      unawaited(AutoAnswerService.wake(Duration.zero));
    } else {
      unawaited(OngoingCall.stop());
    }
  }
}

Future<void> _startCallService(bool video) async {
  final title = tr(video ? 'mobile.callOngoingVideo' : 'mobile.callOngoing');
  if (_underAutoAnswer) {
    unawaited(AutoAnswerService.wake(_callWake));
    final text = tr(callAutoAnswered ? 'autoAnswer.answered' : 'mobile.callOngoingText');
    final shown = await AutoAnswerService.inCall(title: title, text: text, hangUp: tr('mobile.callHangUp'));
    if (shown) return;
    // The service is gone after all: the ongoing-call service is tried (it may be refused in
    // the background, which costs the call nothing but the notification).
    _underAutoAnswer = false;
    unawaited(AutoAnswerService.wake(Duration.zero));
  }
  await OngoingCall.start(
    title: title,
    text: tr('mobile.callOngoingText'),
    hangUp: tr('mobile.callHangUp'),
    channelName: tr('mobile.callChannel'),
    video: video,
  );
}
