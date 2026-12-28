// "Rate the call quality": the rules of the question asked now and then after a one-to-one
// call (the sheet is features/calls/call_rating_sheet.dart). Kept free of Flutter and of the
// app's state so the rules can be tested alone (test/call_rating_test.dart).

/// A call is worth rating only if it connected and lasted at least this long.
const int kCallRatingMinMs = 10 * 1000;

/// After the first time, the question comes back only after this many more calls...
const int kCallRatingEveryCalls = 4;

/// ...and never sooner than this after it was last shown.
const int kCallRatingMinGapMs = 24 * 60 * 60 * 1000;

/// What can be ticked for a bad call, in the order shown. The codes are the ones the server
/// accepts (`call_feedback`); "frozen" and "blurry" are about the picture.
const List<String> kCallRatingIssues = ['cut', 'echo', 'silent', 'delay', 'noise', 'frozen', 'blurry', 'dropped', 'slow'];
const Set<String> _videoOnlyIssues = {'frozen', 'blurry'};

/// Ratings up to this many stars ask what went wrong.
const int kCallRatingIssuesUpTo = 3;

/// Whether a call that ended counts for the question at all.
bool callCanBeRated({required bool connected, required int durationMs}) => connected && durationMs >= kCallRatingMinMs;

/// Whether to ask now. [callsSinceAsk]: calls that could be rated since the question was last
/// shown, the one that just ended included; [lastAskAt]: when it was last shown (ms, 0 = never,
/// "Not now" counts as shown); [now] in ms.
bool shouldAskCallRating({required int callsSinceAsk, required int lastAskAt, required int now}) {
  if (callsSinceAsk < 1) return false;
  // Never asked: the first call that can be rated.
  if (lastAskAt <= 0) return true;
  if (callsSinceAsk < kCallRatingEveryCalls) return false;
  // A clock set back since then must not silence the question for good.
  return now < lastAskAt || now - lastAskAt >= kCallRatingMinGapMs;
}

/// The issues offered for a call: those about the picture only for a video call.
List<String> callRatingIssuesFor({required bool video}) =>
    [for (final i in kCallRatingIssues) if (video || !_videoOnlyIssues.contains(i)) i];

/// The issues to send with a rating: none for a good one, and only codes offered for this
/// kind of call, in the fixed order.
List<String> callRatingIssuesToSend({required int stars, required bool video, required Set<String> chosen}) =>
    stars > kCallRatingIssuesUpTo ? const [] : [for (final i in callRatingIssuesFor(video: video)) if (chosen.contains(i)) i];

/// After a call that could not connect or dropped, the question comes whatever the count of
/// calls, at most this often.
const int kCallRatingTroubleGapMs = 24 * 60 * 60 * 1000;

/// Whether to ask after a call that could not connect or dropped. [lastTroubleAt]: when that
/// was last asked (ms, 0 = never).
bool shouldAskAfterTrouble({required int lastTroubleAt, required int now}) =>
    lastTroubleAt <= 0 || now < lastTroubleAt || now - lastTroubleAt >= kCallRatingTroubleGapMs;

/// Whether "Include technical call statistics" is ticked: as the person set it by hand
/// ([chosen], kept while the sheet is open whatever the stars), otherwise ticked for a rating of
/// [kCallRatingIssuesUpTo] stars or less and for the question after a call that could not
/// connect or dropped ([trouble]); unticked for a good rating and before any star.
bool callStatsTicked({required int stars, required bool trouble, bool? chosen}) =>
    chosen ?? (trouble || (stars >= 1 && stars <= kCallRatingIssuesUpTo));
