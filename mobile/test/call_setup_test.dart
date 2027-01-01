import 'package:chatapp/state/call_setup.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  group('our candidates', () {
    test('to an accepted chat they go out once the offer has', () {
      expect(holdLocalIce(outgoing: true, peerKnown: false, accepted: true, offerSent: false), isTrue);
      expect(holdLocalIce(outgoing: true, peerKnown: false, accepted: true, offerSent: true), isFalse);
    });

    test('to anyone else they wait for the answer', () {
      expect(holdLocalIce(outgoing: true, peerKnown: false, accepted: false, offerSent: false), isTrue);
      expect(holdLocalIce(outgoing: true, peerKnown: false, accepted: false, offerSent: true), isTrue);
      expect(holdLocalIce(outgoing: true, peerKnown: true, accepted: false, offerSent: true), isFalse);
    });

    test('a restart, and the side that was called, send to the device they talk to', () {
      for (final accepted in [true, false]) {
        expect(holdLocalIce(outgoing: true, peerKnown: true, accepted: accepted, offerSent: true), isFalse);
        expect(holdLocalIce(outgoing: false, peerKnown: true, accepted: accepted, offerSent: false), isFalse);
      }
    });
  });

  test('the early ones go again to the device that answered, while there is room for later ones', () {
    expect(resendEarlyIce(0), isTrue);
    expect(resendEarlyIce(25), isTrue);
    expect(resendEarlyIce(26), isFalse);
  });
}
