// Reactions, the speaker view's active speaker, raised hands and the "lower your hand?" hint of
// calls (lib/state/call_reactions.dart), and the check on a reaction from the network
// (lib/state/call_checks.dart, the same rule as the core).

import 'package:chatapp/state/call_checks.dart';
import 'package:chatapp/state/call_reactions.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('a reaction is exactly one emoji', () {
    for (final ok in ['👍', '❤️', '👍🏽', '👨‍👩‍👧', '🇷🇴', '1️⃣', '🏴󠁧󠁢󠁳󠁣󠁴󠁿']) {
      expect(isSingleEmoji(ok), isTrue, reason: ok);
      expect(cleanReaction({'emoji': ok, 'extra': 1}), ok);
    }
    for (final bad in ['', 'hi', '👍👍', '1', '🇷', '👍 ', '😀' * 20]) {
      expect(isSingleEmoji(bad), isFalse, reason: bad);
    }
    expect(cleanReaction({'emoji': 3}), isNull);
    expect(cleanReaction(null), isNull);
    expect(cleanReaction('👍'), isNull);
  });

  test('at most five reactions in three seconds', () {
    final limit = BurstLimit();
    const t = 1000000;
    for (var i = 0; i < reactionsPerWindow; i++) {
      expect(limit.take(t + i * 100), isTrue);
    }
    expect(limit.take(t + 600), isFalse);
    expect(limit.take(t + 2999), isFalse);
    // The first one left the window: room for exactly one more.
    expect(limit.take(t + 3000), isTrue);
    expect(limit.take(t + 3001), isFalse);
  });

  test('repeats are shown once with a count, and go after a few seconds', () {
    final r = CallReactions();
    addTearDown(r.dispose);
    const t = 5000;
    r.add('a:1', '👍', now: t);
    r.add('a:1', '👍', now: t + 500);
    r.add('a:1', '👍', now: t + 900);
    r.add('b:1', '👍', now: t + 900);
    r.add('a:1', '🎉', now: t + 1000);
    expect([for (final x in r.value) x.label], ['👍 ×3', '👍', '🎉']);
    final first = r.value.first;
    expect(first.sender, 'a:1');
    // The repeat restarted its time.
    expect(first.until, t + 900 + reactionShown.inMilliseconds);
    r.expire(t + 900 + reactionShown.inMilliseconds - 1);
    expect(r.value.length, 3);
    r.expire(t + 1000 + reactionShown.inMilliseconds);
    expect(r.value, isEmpty);
    // After it went, the same emoji starts again at one.
    r.add('a:1', '👍', now: t + 10000);
    expect(r.value.single.label, '👍');
    r.clear();
    expect(r.value, isEmpty);
  });

  test('the speaker view changes speaker only after 1.5 s', () {
    final s = ActiveSpeaker();
    final present = ['a', 'b', 'c'];
    expect(s.update(const [], present, 0), 'a', reason: 'someone is shown from the start');
    expect(s.update(['b'], present, 100), 'a');
    expect(s.update(['b'], present, 1000), 'a');
    expect(s.update(['b'], present, 1600), 'b');
    // The current one keeps the place while speaking, and while nobody speaks.
    expect(s.update(['b', 'c'], present, 1700), 'b');
    expect(s.update(const [], present, 5000), 'b');
    // A short word from someone else does not move it.
    expect(s.update(['c'], present, 6000), 'b');
    expect(s.update(['a'], present, 6500), 'b');
    expect(s.update(['a'], present, 7000), 'b');
    expect(s.update(['a'], present, 8100), 'a');
    // Who left is not shown.
    expect(s.update(['c'], ['b', 'c'], 9000), 'c');
  });

  test('the big tile: pinned, else a shared screen, else who speaks', () {
    final present = ['a', 'b', 'c'];
    expect(mainTile(pinned: 'c', sharer: 'b', active: 'a', present: present), 'c');
    expect(mainTile(pinned: 'x', sharer: 'b', active: 'a', present: present), 'b');
    expect(mainTile(active: 'a', present: present), 'a');
    expect(mainTile(present: present), 'a');
    expect(mainTile(present: const []), isNull);
  });

  test('raised hands in the order they went up', () {
    expect(handQueue({'b': 30, 'me': 10, 'a': 20}), ['me', 'a', 'b']);
    expect(handQueue({'b': 10, 'a': 10}), ['a', 'b']);
    expect(handQueue(const {}), isEmpty);
  });

  test('lower your hand? after five seconds of speaking, once per raised hand', () {
    final h = LowerHandHint();
    var asked = 0;
    void step(int t, {bool hand = true, bool speaking = true}) {
      if (h.update(handUp: hand, speaking: speaking, now: t)) asked++;
    }
    step(0, speaking: false);
    for (var t = 0; t <= 4900; t += 700) {
      step(t);
    }
    expect(asked, 0);
    // A short pause between words does not start over.
    step(5000, speaking: false);
    step(5600);
    expect(asked, 1);
    step(12000);
    expect(asked, 1, reason: 'once per raised hand');
    // Lowered and raised again: asked again after another five seconds of speaking.
    step(13000, hand: false);
    step(14000);
    step(18000);
    expect(asked, 1);
    step(19000);
    expect(asked, 2);
    // A long silence starts over.
    final g = LowerHandHint();
    expect(g.update(handUp: true, speaking: true, now: 0), isFalse);
    expect(g.update(handUp: true, speaking: false, now: 3000), isFalse);
    expect(g.update(handUp: true, speaking: true, now: 4000), isFalse);
    expect(g.update(handUp: true, speaking: true, now: 8000), isFalse);
    expect(g.update(handUp: true, speaking: true, now: 9000), isTrue);
  });
}
