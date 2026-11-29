import 'package:chatapp/state/call_camera.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('the camera starts only with a peer that said it supports it', () {
    expect(peerSupportsCamera({'sdp': 'v=0', 'caps': ['camera']}), isTrue);
    expect(peerSupportsCamera({'sdp': 'v=0', 'caps': ['other', 'camera']}), isTrue);
    expect(peerSupportsCamera({'sdp': 'v=0', 'caps': callCaps}), isTrue);
  });

  test('an older version (no caps) and malformed values mean no', () {
    expect(peerSupportsCamera({'sdp': 'v=0', 'video': false}), isFalse);
    expect(peerSupportsCamera({'sdp': 'v=0', 'caps': <String>[]}), isFalse);
    expect(peerSupportsCamera({'sdp': 'v=0', 'caps': 'camera'}), isFalse);
    expect(peerSupportsCamera({'sdp': 'v=0', 'caps': {'camera': true}}), isFalse);
    expect(peerSupportsCamera({'sdp': 'v=0', 'caps': List.filled(17, 'camera')}), isFalse);
    expect(peerSupportsCamera(null), isFalse);
  });

  test('a person is added only with a peer that follows the call into a group call', () {
    expect(peerSupportsGroup({'sdp': 'v=0', 'caps': callCaps}), isTrue);
    expect(peerSupportsGroup({'sdp': 'v=0', 'caps': ['camera']}), isFalse);
    expect(peerSupportsGroup({'sdp': 'v=0'}), isFalse);
    expect(peerSupportsGroup(null), isFalse);
  });

  test('the new group is named after everyone in the call', () {
    expect(callGroupName(['Alex', ' Bianca ', '', 'Carla']), 'Alex, Bianca, Carla');
    expect(callGroupName(['x' * 80, 'y' * 80]).runes.length, 100);
    expect(callGroupName(['', ' ']), 'Call');
  });

  test('a move needs a group id and a call id', () {
    const groupId = '0b7e5c5e-8f0a-4b0e-9d67-0d2d0f1c2a3b';
    final target = moveTarget({'group_id': groupId, 'call_id': 'abc-1'});
    expect(target?.groupId, groupId);
    expect(target?.callId, 'abc-1');
    expect(moveTarget({'group_id': 'nope', 'call_id': 'abc-1'}), isNull);
    expect(moveTarget({'group_id': groupId, 'call_id': 'a/b'}), isNull);
    expect(moveTarget({'group_id': groupId}), isNull);
    expect(moveTarget(null), isNull);
  });

  test('two offers at once: the callee gives way, the caller keeps its offer', () {
    expect(offerClash(ourOfferPending: false, outgoing: true), OfferClash.none);
    expect(offerClash(ourOfferPending: false, outgoing: false), OfferClash.none);
    expect(offerClash(ourOfferPending: true, outgoing: false), OfferClash.yield_);
    expect(offerClash(ourOfferPending: true, outgoing: true), OfferClash.ignore);
    // Exactly one side gives way, whoever placed the call.
    expect(
      offerClash(ourOfferPending: true, outgoing: true) == OfferClash.yield_,
      isNot(offerClash(ourOfferPending: true, outgoing: false) == OfferClash.yield_),
    );
  });

  test('a voice call shows video only while a camera is on', () {
    expect(videoLayout(video: false, cameraOn: false, remoteCameraOn: false), isFalse);
    expect(videoLayout(video: false, cameraOn: true, remoteCameraOn: false), isTrue);
    expect(videoLayout(video: false, cameraOn: false, remoteCameraOn: true), isTrue);
    // A video call keeps its layout with both cameras off.
    expect(videoLayout(video: true, cameraOn: false, remoteCameraOn: false), isTrue);
  });
}
