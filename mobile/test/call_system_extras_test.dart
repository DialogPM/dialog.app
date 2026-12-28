// The system integrations of calls: what is registered with Android's telephony framework
// (state/call_telecom.dart) and what the picture-in-picture window shows (state/call_pip.dart).

import 'package:flutter_test/flutter_test.dart';
import 'package:chatapp/state/call_pip.dart';
import 'package:chatapp/state/call_telecom.dart';
import 'package:chatapp/state/calls.dart';
import 'package:chatapp/state/group_calls.dart';

CallState _call({CallPhase phase = CallPhase.active, bool video = false, bool muted = false}) => CallState(
      callId: 'c1',
      conversationId: 'conv',
      peerAccountId: 'peer',
      peerName: 'Ana',
      outgoing: true,
      phase: phase,
      muted: muted,
      video: video,
      cameraOn: video,
      remoteCameraOn: video,
      startedAt: 0,
    );

GroupCallUi _group({GroupCallPhase phase = GroupCallPhase.active}) => GroupCallUi(
      conversationId: 'grp',
      callId: 'gc',
      title: 'Team',
      video: true,
      phase: phase,
      cameraOn: true,
    );

void main() {
  group('telecomCallOf', () {
    test('nothing without a call', () {
      expect(telecomCallOf(null, null, showNames: true), isNull);
    });

    test('a one-to-one call goes first and keeps its id', () {
      final c = telecomCallOf(_call(video: true, muted: true), _group(), showNames: true)!;
      expect(c.id, 'c1');
      expect(c.active, isTrue);
      expect(c.incoming, isFalse);
      expect(c.video, isTrue);
      expect(c.muted, isTrue);
      expect(c.name, 'Ana');
    });

    test('a ringing call is incoming, a connecting one not yet active', () {
      expect(telecomCallOf(_call(phase: CallPhase.incoming), null, showNames: true)!.incoming, isTrue);
      final connecting = telecomCallOf(_call(phase: CallPhase.connecting), null, showNames: true)!;
      expect(connecting.incoming, isFalse);
      expect(connecting.active, isFalse);
    });

    test('a group call has the id CallKit uses', () {
      final c = telecomCallOf(null, _group(phase: GroupCallPhase.incoming), showNames: true)!;
      expect(c.id, groupCallKitId('grp'));
      expect(c.incoming, isTrue);
      expect(c.name, 'Team');
    });

    test('without "Show who is calling" the system only sees the app name', () {
      expect(telecomCallOf(_call(), null, showNames: false)!.name, isNot('Ana'));
      expect(telecomCallOf(null, _group(), showNames: false)!.name, isNot('Team'));
    });

    test('only a one-to-one call is logged under the peer, and only when asked', () {
      expect(telecomCallOf(_call(), null, showNames: true)!.handle, isNull);
      expect(telecomCallOf(_call(), null, showNames: false, handleOf: (id) => 'ref-$id')!.handle, 'ref-peer');
      expect(telecomCallOf(null, _group(), showNames: true, handleOf: (id) => 'ref-$id')!.handle, isNull);
    });
  });

  group('telephony framework: hold and calls it did not take', () {
    test('after a hold the microphone is as it was before it', () {
      expect(mutedAfterHold(held: true, mutedBefore: false), isTrue);
      expect(mutedAfterHold(held: true, mutedBefore: true), isTrue);
      // A call its user had muted stays muted when the phone call ends.
      expect(mutedAfterHold(held: false, mutedBefore: true), isTrue);
      expect(mutedAfterHold(held: false, mutedBefore: false), isFalse);
    });

    test('a call the system did not take is forgotten once it is over', () {
      // A group call has the same id every time: kept, the group's next call would never be
      // offered to the system again.
      final skipped = {'c1', 'g:grp', 'g:other'};
      dropEndedSkips(skipped, callId: null, groupId: 'g:grp');
      expect(skipped, {'g:grp'});
      // Still in progress (ended from a headset, the app is leaving it): not offered again.
      dropEndedSkips(skipped, callId: 'c2', groupId: 'g:grp');
      expect(skipped, {'g:grp'});
      dropEndedSkips(skipped, callId: null, groupId: null);
      expect(skipped, isEmpty);
    });
  });

  group('picture-in-picture', () {
    test('screens are wide, cameras upright', () {
      expect(pipShape(screen: true), (16, 9));
      expect(pipShape(screen: false), (9, 16));
    });

    test('only for a call in progress with a picture of the others', () {
      expect(pipWanted(hasCall: true, incoming: false, hasPicture: true), isTrue);
      expect(pipWanted(hasCall: true, incoming: true, hasPicture: true), isFalse);
      expect(pipWanted(hasCall: true, incoming: false, hasPicture: false), isFalse);
      expect(pipWanted(hasCall: false, incoming: false, hasPicture: true), isFalse);
    });

    test('no picture without the other side\'s video', () {
      // A video call whose remote stream has not arrived yet.
      expect(pipSourceOf(_call(video: true), null), isNull);
      // A ringing call.
      expect(pipSourceOf(_call(phase: CallPhase.incoming, video: true), null), isNull);
      // A group call without anyone in it yet.
      expect(pipSourceOf(null, _group()), isNull);
      expect(pipSourceOf(null, _group(phase: GroupCallPhase.joining)), isNull);
    });
  });
}
