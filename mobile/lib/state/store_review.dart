// The store's own review card (App Store, Google Play), asked for once: the rules. Kept free of
// Flutter and of the app's state so they can be tested alone (test/store_review_test.dart).
// The card itself is the system's (services/store_review.dart): the app shows no text of its
// own, cannot tell whether the card came up and never learns what was answered.

/// Only a call rated with this many stars counts.
const int kStoreReviewStars = 5;

/// The card is asked for once this many calls were rated so.
const int kStoreReviewAfterGoodCalls = 3;

/// Whether a rating counts toward the card.
bool ratingCountsForStoreReview(int stars) => stars >= kStoreReviewStars;

/// Whether the card is due. [goodCalls]: calls rated with five stars so far; [askedAt]: when the
/// card was asked for (ms, 0 = never). Once asked, never again on this device.
bool storeReviewDue({required int goodCalls, required int askedAt}) =>
    askedAt == 0 && goodCalls >= kStoreReviewAfterGoodCalls;
