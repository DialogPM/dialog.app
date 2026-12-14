import 'package:flutter_test/flutter_test.dart';
import 'package:chatapp/services/push.dart';

void main() {
  const fast = [Duration.zero, Duration.zero, Duration.zero];

  test('Apple answers late: the token is still registered', () async {
    var asked = 0;
    final sent = <String>[];
    final ok = await registerPushToken(
      needsApns: true,
      apnsToken: () async => ++asked < 3 ? null : 'apns',
      fcmToken: () async => 'fcm-token',
      send: (t) async => sent.add(t),
      cancelled: () => false,
      delays: fast,
    );
    expect(ok, isTrue);
    expect(asked, 3);
    expect(sent, ['fcm-token']);
  });

  test('a token request that throws, then a send that fails, are tried again', () async {
    var tokens = 0, sends = 0;
    final ok = await registerPushToken(
      needsApns: false,
      apnsToken: () async => fail('not asked on Android'),
      fcmToken: () async => ++tokens == 1 ? throw StateError('apns-token-not-set') : 'fcm-token',
      send: (t) async {
        if (++sends == 1) throw StateError('offline');
      },
      cancelled: () => false,
      delays: fast,
    );
    expect(ok, isTrue);
    expect(tokens, 3);
    expect(sends, 2);
  });

  test('gives up after the last wait, and stops when another registration began', () async {
    var asked = 0;
    expect(
      await registerPushToken(
        needsApns: true,
        apnsToken: () async {
          asked++;
          return null;
        },
        fcmToken: () async => fail('no token without the Apple one'),
        send: (_) async => fail('nothing to send'),
        cancelled: () => false,
        delays: fast,
      ),
      isFalse,
    );
    expect(asked, fast.length + 1);

    asked = 0;
    expect(
      await registerPushToken(
        needsApns: true,
        apnsToken: () async {
          asked++;
          return null;
        },
        fcmToken: () async => 'fcm-token',
        send: (_) async => fail('nothing to send'),
        cancelled: () => asked >= 1,
        delays: fast,
      ),
      isFalse,
    );
    expect(asked, 1);
  });
}
