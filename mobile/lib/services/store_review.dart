// The store's review card: Google Play's in-app review on Android, the App Store's on iPhone.
// The system decides whether it really comes up (its own limits, no store on the phone, an app
// installed from a file) and tells the app nothing about the answer.

import 'dart:io' show Platform;

import 'package:flutter/foundation.dart';
import 'package:in_app_review/in_app_review.dart';

class StoreReview {
  static bool get supported => !kIsWeb && (Platform.isAndroid || Platform.isIOS);

  /// Asks the system for its review card. False when it cannot be asked at all on this device
  /// (then nothing was shown and it may be tried again another time).
  static Future<bool> request() async {
    if (!supported) return false;
    try {
      final review = InAppReview.instance;
      if (!await review.isAvailable()) return false;
      await review.requestReview();
      return true;
    } catch (e) {
      debugPrint('store review: $e');
      return false;
    }
  }
}
