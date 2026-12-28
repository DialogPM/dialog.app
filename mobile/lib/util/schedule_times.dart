// Times offered by "Send later" (features/conversation/scheduled.dart); the same rules as the
// desktop's app/src/lib/scheduleTimes.ts.

const kTonightHour = 20;
const kMorningHour = 8;

/// "Tonight" is offered until this long before it.
const _tonightMarginMs = 15 * 60 * 1000;

class SendLaterPresets {
  const SendLaterPresets({required this.inOneHour, required this.tonight, required this.tomorrowMorning});
  final int inOneHour;

  /// Today at 20:00; null once that is (almost) past.
  final int? tonight;

  /// Tomorrow at 08:00.
  final int tomorrowMorning;
}

SendLaterPresets sendLaterPresets(int now) {
  final base = DateTime.fromMillisecondsSinceEpoch(now);
  final tonight = DateTime(base.year, base.month, base.day, kTonightHour).millisecondsSinceEpoch;
  // A whole minute, so the list shows the same time it will go.
  final inOneHour = ((now + 3600000) / 60000).ceil() * 60000;
  return SendLaterPresets(
    inOneHour: inOneHour,
    tonight: tonight - now > _tonightMarginMs ? tonight : null,
    tomorrowMorning: DateTime(base.year, base.month, base.day + 1, kMorningHour).millisecondsSinceEpoch,
  );
}

/// A chosen time is accepted when it is at least a minute ahead and within a year.
bool validSendAt(int? at, int now) => at != null && at >= now + 60000 && at <= now + 365 * 24 * 3600000;
