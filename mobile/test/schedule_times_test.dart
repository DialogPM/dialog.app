import 'package:flutter_test/flutter_test.dart';
import 'package:chatapp/util/schedule_times.dart';

int at(int y, int mo, int d, int h, [int mi = 0]) => DateTime(y, mo, d, h, mi).millisecondsSinceEpoch;

void main() {
  test('tonight while it is ahead, tomorrow morning always', () {
    final p = sendLaterPresets(at(2026, 12, 17, 10, 30));
    expect(p.tonight, at(2026, 12, 17, 20));
    expect(p.tomorrowMorning, at(2026, 12, 18, 8));
    expect(p.inOneHour, at(2026, 12, 17, 11, 30));
  });

  test('no tonight once it is (almost) past; across the end of a year', () {
    expect(sendLaterPresets(at(2026, 12, 17, 19, 50)).tonight, isNull);
    expect(sendLaterPresets(at(2026, 12, 31, 22)).tomorrowMorning, at(2027, 1, 1, 8));
  });

  test('an hour from now is rounded up to the minute', () {
    expect(sendLaterPresets(at(2026, 12, 17, 10, 30) + 25000).inOneHour, at(2026, 12, 17, 11, 31));
  });

  test('a chosen time is a minute ahead up to a year', () {
    final now = at(2026, 12, 17, 10);
    expect(validSendAt(now + 30000, now), isFalse);
    expect(validSendAt(now + 60000, now), isTrue);
    expect(validSendAt(now + 366 * 24 * 3600000, now), isFalse);
    expect(validSendAt(null, now), isFalse);
  });
}
