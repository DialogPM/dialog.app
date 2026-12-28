import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/state/call_settings.dart';
import 'package:chatapp/state/calls.dart' show callCandidateAllowed;
import 'package:chatapp/util/format.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('call settings parse with safe defaults', () {
    expect(CallSettings.fromJson({'allow_calls': false, 'relay_only': true}), const CallSettings(allowCalls: false, relayOnly: true));
    expect(CallSettings.fromJson({}), CallSettings.defaults);
    expect(CallSettings.defaults.allowCalls, isTrue);
    expect(CallSettings.defaults.relayOnly, isFalse);
    expect(CallSettings.defaults.lowData, LowData.mobile, reason: 'less data only on mobile data by default');
    expect(CallSettings.fromJson({'low_data': 'always'}).lowData, LowData.always);
    expect(CallSettings.fromJson({'low_data': 'never'}).lowData, LowData.never);
    expect(CallSettings.fromJson({'low_data': 'sometimes'}).lowData, LowData.mobile, reason: 'an unknown value reads as the default');
    // The server's "relay the calls with strangers": off unless the core says it is on.
    expect(CallSettings.defaults.relayStrangers, isFalse);
    expect(CallSettings.fromJson({'relay_strangers': true}).relayStrangers, isTrue);
    expect(CallSettings.fromJson({'relay_strangers': 'yes'}).relayStrangers, isFalse);
    expect(CallSettings.fromJson({'relay_strangers': true}), isNot(CallSettings.defaults));
  });

  test('the server policy decides whether the relay-only choice counts for calls', () {
    CallSettings read(Object? policy, bool own) => CallSettings.fromJson({'relay_only': own, 'relay_policy': ?policy});
    for (final own in [false, true]) {
      for (final policy in [null, 'user', 'sometimes', 1]) {
        expect(read(policy, own).relayPolicy, RelayPolicy.user, reason: '$policy');
        expect(read(policy, own).callsRelayOnly, own, reason: '$policy');
      }
      expect(read('direct', own).callsRelayOnly, isFalse);
      expect(read('relay', own).callsRelayOnly, isTrue);
      expect(read('direct', own).relayOnly, own, reason: "the user's choice is kept");
    }
    expect(read('direct', false), isNot(CallSettings.defaults));

    // Calls follow the policy, direct file transfers the user's own choice.
    addTearDown(() => applyCallSettings(CallSettings.defaults));
    applyCallSettings(read('direct', true));
    expect((relayOnlyCalls(), ownRelayOnly()), (false, true));
    applyCallSettings(read('relay', false));
    expect((relayOnlyCalls(), ownRelayOnly()), (true, false));
  });

  test('call to someone who does not accept calls', () {
    const ev = SystemEvent(type: 'call', actorName: 'You', targetNames: [], value: '{"status":"unavailable","duration_ms":0}');
    expect(systemText(ev, 'en'), 'Calls not accepted');
    expect(systemText(ev, 'ro'), 'Apeluri neacceptate');
  });

  test('only relay candidates leave the device when relayed', () {
    const host = 'candidate:1 1 udp 2122260223 192.168.1.5 54321 typ host generation 0';
    const relay = 'candidate:3 1 udp 41885439 203.0.113.7 3478 typ relay raddr 0.0.0.0 rport 0';
    expect(callCandidateAllowed(host, true), isFalse);
    expect(callCandidateAllowed(relay, true), isTrue);
    expect(callCandidateAllowed(host, false), isTrue);
    expect(callCandidateAllowed(null, false), isFalse);
  });
}
