import 'dart:convert';

import 'package:chatapp/state/prefs.dart';
import 'package:chatapp/state/store_review.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('only five stars count', () {
    expect(ratingCountsForStoreReview(5), isTrue);
    for (final s in [1, 2, 3, 4]) {
      expect(ratingCountsForStoreReview(s), isFalse);
    }
  });

  test('due after three good calls, and never once asked', () {
    expect(storeReviewDue(goodCalls: 0, askedAt: 0), isFalse);
    expect(storeReviewDue(goodCalls: 2, askedAt: 0), isFalse);
    expect(storeReviewDue(goodCalls: 3, askedAt: 0), isTrue);
    expect(storeReviewDue(goodCalls: 9, askedAt: 0), isTrue);
    expect(storeReviewDue(goodCalls: 3, askedAt: 1800000000000), isFalse);
    expect(storeReviewDue(goodCalls: 50, askedAt: 1), isFalse);
  });

  test('the count and the "asked" mark are kept across restarts', () {
    final p = Prefs.fromJson(const {}).copyWith(storeReviewGoodCalls: 3, storeReviewAskedAt: 1800000000000);
    final back = Prefs.fromJson(Map<String, dynamic>.from(jsonDecode(jsonEncode(p.toJson())) as Map));
    expect(back.storeReviewGoodCalls, 3);
    expect(back.storeReviewAskedAt, 1800000000000);
    expect(Prefs.fromJson(const {}).storeReviewAskedAt, 0);
  });
}
