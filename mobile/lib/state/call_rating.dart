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
