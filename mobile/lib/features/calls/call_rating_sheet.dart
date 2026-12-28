// "Rate the call quality": asked now and then after a one-to-one call (the rules are in
// state/call_rating.dart). The answer is anonymous: the stars, what was ticked, whether it was
// a video call and the app's version, nothing about the call or the peer; the call's technical
// statistics (state/call_stats.dart) only when "Include technical call statistics" is ticked
// (by default for a low rating and after a call that could not connect or dropped).

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../app/globals.dart';
import '../../l10n/i18n.dart';
import '../../services/store_review.dart';
import '../../state/call_rating.dart';
import '../../state/calls.dart' show callState;
import '../../state/events.dart' show appInForeground;
import '../../state/group_calls.dart' show groupCallState;
import '../../state/store.dart';
import '../../state/store_review.dart';
import '../../theme/app_theme.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/ui.dart';

/// Time for the call screen to go away before the question comes up.
const _showDelay = Duration(milliseconds: 700);

/// The question may be on screen: the app is open, in use and unlocked, and no call is ringing
/// or in progress.
bool _mayShow() =>
    appInForeground &&
    !appData.locked &&
    (appData.appState?.ready ?? false) &&
    callState.value == null &&
    groupCallState.value == null &&
    navigatorKey.currentContext != null;

/// Time for the call screen to go away before the store's review card comes up.
const _reviewDelay = Duration(milliseconds: 1500);

/// The store's review card, once on this device: after three calls rated with five stars, at the
/// end of a later good call about which nothing is asked (never right after the rating question:
/// the stores do not want a question of the app's before their card).
void _maybeAskStoreReview() {
  if (!StoreReview.supported || !storeReviewDue(goodCalls: prefs.storeReviewGoodCalls, askedAt: prefs.storeReviewAskedAt) || !_mayShow()) return;
  Timer(_reviewDelay, () async {
    try {
      if (!_mayShow() || prefs.storeReviewAskedAt != 0) return;
      // Asked counts as done, whether or not the system showed its card: it does not say.
      if (await StoreReview.request()) {
        prefsNotifier.update((p) => p.copyWith(storeReviewAskedAt: DateTime.now().millisecondsSinceEpoch));
      }
    } catch (e) {
      debugPrint('store review: $e');
    }
  });
}

/// A connected one-to-one call of at least kCallRatingMinMs just ended (state/calls.dart):
/// counts it and, when it is time, asks how it went. A call that ends while the app is locked
/// or in the background is counted but not asked about, and the question is not kept for later.
/// [trouble]: it could not connect or dropped; then the question comes anyway, at most once a
/// day. [stats]: its technical statistics, offered to go with the rating.
void callEndedForRating({required bool video, bool trouble = false, Map<String, Object?>? stats}) {
  try {
    final now = DateTime.now().millisecondsSinceEpoch;
    if (trouble) {
      if (!shouldAskAfterTrouble(lastTroubleAt: prefs.callRatingTroubleAt, now: now) || !_mayShow()) return;
      prefsNotifier.update((p) => p.copyWith(callRatingTroubleAt: now));
    } else {
      final calls = prefs.callRatingCalls + 1;
      prefsNotifier.update((p) => p.copyWith(callRatingCalls: calls));
      if (!shouldAskCallRating(callsSinceAsk: calls, lastAskAt: prefs.callRatingAskedAt, now: now) || !_mayShow()) {
        _maybeAskStoreReview();
        return;
      }
    }
    Timer(_showDelay, () {
      try {
        // Checked again: the app may have been locked or left, or another call may have come.
        final context = navigatorKey.currentContext;
        if (context == null || !_mayShow()) return;
        // Shown counts as asked, whatever the answer ("Not now" too).
        prefsNotifier.update((p) => p.copyWith(callRatingCalls: 0, callRatingAskedAt: DateTime.now().millisecondsSinceEpoch));
        unawaited(showModalBottomSheet<void>(
          context: context,
          useSafeArea: true,
          isScrollControlled: true,
          builder: (_) => CallRatingSheet(video: video, trouble: trouble, stats: stats),
        ));
      } catch (e) {
        debugPrint('call rating: $e');
      }
    });
  } catch (e) {
    // The question is optional: it must never get in the way of ending a call.
    debugPrint('call rating: $e');
  }
}

/// Content of the bottom sheet.
class CallRatingSheet extends ConsumerStatefulWidget {
  const CallRatingSheet({super.key, required this.video, this.trouble = false, this.stats});

  /// A video call: the issues about the picture are offered too.
  final bool video;

  /// Asked after a call that could not connect or dropped.
  final bool trouble;

  /// The call's technical statistics; sent only if ticked.
  final Map<String, Object?>? stats;

  @override
  ConsumerState<CallRatingSheet> createState() => _CallRatingSheetState();
}

class _CallRatingSheetState extends ConsumerState<CallRatingSheet> {
  int _stars = 0;
  final _issues = <String>{};
  // The box as the person set it by hand (null: untouched, its default follows the stars,
  // state/call_rating.dart callStatsTicked).
  bool? _statsChosen;

  bool get _withStats => callStatsTicked(stars: _stars, trouble: widget.trouble, chosen: _statsChosen);

  @override
  void initState() {
    super.initState();
    callState.addListener(_onCall);
    groupCallState.addListener(_onCall);
  }

  @override
  void dispose() {
    callState.removeListener(_onCall);
    groupCallState.removeListener(_onCall);
    super.dispose();
  }

  /// A call started or rings: the question goes away.
  void _onCall() {
    if (callState.value != null || groupCallState.value != null) _dismiss();
  }

  /// Closes the sheet wherever it is in the stack (the lock screen may be on top of it).
  void _dismiss() {
    if (!mounted) return;
    final route = ModalRoute.of(context);
    if (route == null || !route.isActive) return;
    final nav = Navigator.of(context);
    route.isCurrent ? nav.pop() : nav.removeRoute(route);
  }

  void _send() {
    final stars = _stars;
    if (stars < 1) return;
    final issues = callRatingIssuesToSend(stars: stars, video: widget.video, chosen: _issues);
    Navigator.of(context).pop();
    if (ratingCountsForStoreReview(stars) && prefs.storeReviewAskedAt == 0) {
      prefsNotifier.update((p) => p.copyWith(storeReviewGoodCalls: p.storeReviewGoodCalls + 1));
    }
    // Closed at once; a rating that could not be sent is simply lost.
    final stats = _withStats ? widget.stats : null;
    unawaited(backend.callFeedback(stars: stars, video: widget.video, issues: issues, version: kAppVersion, stats: stats).catchError((_) {}));
  }

  @override
  Widget build(BuildContext context) {
    // Locked while the question is open: it must not be there after the unlock.
    ref.listen(storeProvider.select((s) => s.locked), (_, locked) {
      if (locked) _dismiss();
    });
    final t = context.tk;
    final askIssues = _stars >= 1 && _stars <= kCallRatingIssuesUpTo;
    return SafeArea(
      top: false,
      child: ConstrainedBox(
        constraints: BoxConstraints(maxHeight: MediaQuery.of(context).size.height * .85),
        child: SingleChildScrollView(
          padding: const EdgeInsets.fromLTRB(20, 10, 20, 16),
          child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, mainAxisSize: MainAxisSize.min, children: [
            Center(
              child: Container(
                width: 40,
                height: 4,
                margin: const EdgeInsets.only(bottom: 16),
                decoration: BoxDecoration(color: t.line, borderRadius: BorderRadius.circular(2)),
              ),
            ),
            Semantics(
              header: true,
              child: Text(context.t('mobile.callRating.title'), textAlign: TextAlign.center, style: ts(18, weight: 700, color: t.ink)),
            ),
            const SizedBox(height: 14),
            Row(mainAxisAlignment: MainAxisAlignment.center, children: [
              for (var n = 1; n <= 5; n++)
                Semantics(
                  button: true,
                  selected: n <= _stars,
                  label: context.t('mobile.callRating.stars', args: {'n': n}),
                  child: Tap(
                    key: ValueKey('call-rating-star-$n'),
                    onTap: () => setState(() => _stars = n),
                    radius: BorderRadius.circular(26),
                    child: SizedBox.square(
                      dimension: 52,
                      child: Center(child: AppIcon(n <= _stars ? 'starfill' : 'star', size: 34, color: n <= _stars ? t.accent : t.faint)),
                    ),
                  ),
                ),
            ]),
            if (askIssues) ...[
              const SizedBox(height: 14),
              Text(context.t('mobile.callRating.whatWrong'), style: ts(14, weight: 650, color: t.ink)),
              const SizedBox(height: 10),
              Wrap(spacing: 8, runSpacing: 8, children: [
                for (final issue in callRatingIssuesFor(video: widget.video))
                  _IssueChip(
                    key: ValueKey('call-rating-issue-$issue'),
                    label: context.t('mobile.callRating.$issue'),
                    selected: _issues.contains(issue),
                    onTap: () => setState(() => _issues.contains(issue) ? _issues.remove(issue) : _issues.add(issue)),
                  ),
              ]),
            ],
            if (widget.stats != null) ...[
              const SizedBox(height: 14),
              Semantics(
                checked: _withStats,
                child: GestureDetector(
                  key: const ValueKey('call-rating-stats'),
                  behavior: HitTestBehavior.opaque,
                  onTap: () => setState(() => _statsChosen = !_withStats),
                  child: Padding(
                    padding: const EdgeInsets.symmetric(vertical: 4),
                    child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
                      CheckBox(on: _withStats),
                      const SizedBox(width: 12),
                      Expanded(
                        child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                          Text(context.t('call.feedback.includeStats'), style: ts(14, color: t.ink)),
                          const SizedBox(height: 2),
                          Text(context.t('call.feedback.includeStatsHint'), style: ts(12, color: t.muted, height: 1.35)),
                        ]),
                      ),
                    ]),
                  ),
                ),
              ),
            ],
            const SizedBox(height: 16),
            Text(context.t('mobile.callRating.privacy'), textAlign: TextAlign.center, style: ts(12, color: t.muted, height: 1.4)),
            const SizedBox(height: 16),
            Row(children: [
              Expanded(
                child: Btn(
                  key: const ValueKey('call-rating-not-now'),
                  label: context.t('mobile.callRating.notNow'),
                  kind: BtnKind.secondary,
                  height: 48,
                  onPressed: () => Navigator.of(context).pop(),
                ),
              ),
              const SizedBox(width: 10),
              Expanded(
                child: Btn(
                  key: const ValueKey('call-rating-send'),
                  label: context.t('mobile.callRating.send'),
                  height: 48,
                  onPressed: _stars >= 1 ? _send : null,
                ),
              ),
            ]),
          ]),
        ),
      ),
    );
  }
}

/// A thing that went wrong, ticked or not (the check mark shows it without relying on colour).
class _IssueChip extends StatelessWidget {
  const _IssueChip({super.key, required this.label, required this.selected, required this.onTap});

  final String label;
  final bool selected;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final fg = selected ? t.accentText : t.ink;
    return Semantics(
      button: true,
      selected: selected,
      child: Tap(
        onTap: onTap,
        color: selected ? t.accentSoft : t.sunk,
        radius: t.chipRadius(40),
        child: ConstrainedBox(
          constraints: const BoxConstraints(minHeight: 40),
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 8),
            child: Row(mainAxisSize: MainAxisSize.min, children: [
              if (selected) ...[AppIcon('check', size: 15, color: fg), const SizedBox(width: 6)],
              Flexible(child: Text(label, style: ts(13.5, weight: selected ? 650 : 550, color: fg))),
            ]),
          ),
        ),
      ),
    );
  }
}
