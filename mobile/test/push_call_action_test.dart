// A push must never answer or decline a call: only the buttons of the incoming-call
// notification do, and they reach the app on a port of their own (services/push.dart).

import 'dart:ui';

import 'package:flutter_test/flutter_test.dart';
import 'package:chatapp/services/push.dart';
import 'package:chatapp/state/prefs.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  group('push and notification buttons', () {
    final pushes = <Map<String, dynamic>>[];
    final actions = <(String, String)>[];

    setUp(() {
      pushes.clear();
      actions.clear();
      Push.instance.onData = (data, {required background}) => pushes.add(data);
      Push.instance.onCallAction = (action, callId) => actions.add((action, callId));
      Push.instance.openPorts();
    });

    tearDown(() {
      Push.instance.dispose();
      Push.instance.onData = null;
      Push.instance.onCallAction = null;
    });

    Future<void> delivered() => Future<void>.delayed(const Duration(milliseconds: 50));

    test('a push that claims to be a pressed button is dropped', () async {
      final port = IsolateNameServer.lookupPortByName(kPushPortName)!;
      port.send({'type': 'call_action', 'action': 'answer', 'call_id': 'c1'});
      port.send({'type': 'call_action', 'action': 'decline', 'call_id': 'c1'});
      port.send({'type': 'call', 'call_id': 'c1', 'p': 'tag'});
      await delivered();
      expect(actions, isEmpty);
      expect(pushes, [
        {'type': 'call', 'call_id': 'c1', 'p': 'tag'},
      ]);
    });

    test('the push port takes no button message', () async {
      IsolateNameServer.lookupPortByName(kPushPortName)!.send(['answer', 'c1']);
      await delivered();
      expect(actions, isEmpty);
      expect(pushes, isEmpty);
    });

    test('a pressed button arrives on its own port', () async {
      final port = IsolateNameServer.lookupPortByName(kCallActionPortName)!;
      port.send(['decline', 'c2']);
      // Anything else on this port is ignored.
      port.send({'type': 'call_action', 'action': 'answer', 'call_id': 'c2'});
      port.send(['answer']);
      await delivered();
      expect(actions, [('decline', 'c2')]);
      expect(pushes, isEmpty);
    });
  });

  group('biometric unlock of the app lock', () {
    test('off unless turned on, also for preferences saved before the setting existed', () {
      expect(const Prefs().biometricAccounts, isEmpty);
      final old = Prefs.fromJson({
        'lockedAccounts': ['a'],
      });
      expect(old.lockedAccounts, {'a'});
      expect(old.biometricAccounts, isEmpty);
    });

    test('kept in the saved preferences', () {
      final p = Prefs.fromJson(const Prefs(lockedAccounts: {'a'}, biometricAccounts: {'a'}).toJson());
      expect(p.biometricAccounts, {'a'});
    });
  });
}
