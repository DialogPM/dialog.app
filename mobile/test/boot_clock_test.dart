// The time away from the app (services/boot_clock.dart): changing the phone's clock neither
// delays the app lock nor keeps a hidden account open.

import 'package:chatapp/services/boot_clock.dart';
import 'package:chatapp/state/hidden_close.dart';
import 'package:flutter_test/flutter_test.dart';

final _noon = DateTime.utc(2026, 12, 25, 12);

void main() {
  test('the clock since boot decides, whatever the time of day says', () {
    final left = Moment(_noon, const Duration(hours: 5));
    const back = Duration(hours: 5, minutes: 10);
    for (final wall in [_noon, _noon.subtract(const Duration(days: 1)), _noon.add(const Duration(days: 1))]) {
      expect(left.until(Moment(wall, back)), const Duration(minutes: 10));
    }
  });

  test('without it the time of day is used, and one that went back counts as long', () {
    final left = Moment(_noon, null);
    expect(left.until(Moment(_noon.add(const Duration(minutes: 3)), null)), const Duration(minutes: 3));
    expect(left.until(Moment(_noon.add(const Duration(minutes: 3)), const Duration(hours: 1))), const Duration(minutes: 3));
    final before = left.until(Moment(_noon.subtract(const Duration(seconds: 1)), null));
    expect(before, Moment.unknown);
    expect(before > const Duration(minutes: 60), isTrue, reason: 'longest relock choice');
    expect(closesAfter(true, 'bg300', before), isTrue);
  });

  test('a clock since boot that went back counts as long too', () {
    expect(Moment(_noon, const Duration(hours: 5)).until(Moment(_noon, const Duration(hours: 1))), Moment.unknown);
  });

  test('the system clock is read and goes on', () async {
    final a = sinceBoot();
    expect(a, isNotNull);
    expect(a! > Duration.zero, isTrue);
    await Future<void>.delayed(const Duration(milliseconds: 20));
    final passed = sinceBoot()! - a;
    expect(passed, greaterThanOrEqualTo(const Duration(milliseconds: 15)));
    expect(passed, lessThan(const Duration(minutes: 1)));
  }, testOn: 'mac-os');
}
