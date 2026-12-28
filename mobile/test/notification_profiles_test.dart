// Notification profiles and muted chats' exceptions (state/notification_profiles.dart): the same
// rules as the desktop's lib/notificationProfiles.ts.

import 'package:flutter_test/flutter_test.dart';

import 'package:chatapp/core/models.dart';
import 'package:chatapp/state/notification_profiles.dart';

Conversation conv({String kind = 'direct', String? peer = 'p', String? group, int? mutedUntil, bool? mentions, bool? replies, bool? everyone, bool? calls}) =>
    Conversation.fromJson({
      'id': 'c',
      'kind': kind,
      'peer_account_id': kind == 'group' ? null : peer,
      'group_id': group,
      'muted_until': mutedUntil,
      'notify_mentions': ?mentions,
      'notify_replies': ?replies,
      'notify_everyone': ?everyone,
      'ring_calls': ?calls,
    });

const work = NotificationProfile(id: 'w', name: 'Work', allowed: ['peer:p']);

void main() {
  final direct = conv();
  final group = conv(kind: 'group', group: 'g');
  final muted = conv(mutedUntil: -1);

  test('older payloads keep the old behaviour', () {
    expect(direct.notifyMentions, isTrue);
    expect(direct.notifyReplies, isFalse);
    expect(direct.ringCalls, isNull);
    expect(direct.readIncognito, isFalse);
  });

  test('do not disturb and muted chats', () {
    expect(messageNotifies(direct, mentionsMe: true, repliesToMe: false, dnd: true), isFalse);
    expect(messageNotifies(direct, mentionsMe: false, repliesToMe: false, dnd: false), isTrue);
    expect(messageNotifies(muted, mentionsMe: false, repliesToMe: false, dnd: false), isFalse);
    expect(messageNotifies(muted, mentionsMe: true, repliesToMe: false, dnd: false), isTrue);
    expect(messageNotifies(conv(mutedUntil: -1, mentions: false), mentionsMe: true, repliesToMe: false, dnd: false), isFalse);
    expect(messageNotifies(muted, mentionsMe: false, repliesToMe: true, dnd: false), isFalse);
    expect(messageNotifies(conv(mutedUntil: -1, replies: true), mentionsMe: false, repliesToMe: true, dnd: false), isTrue);
  });

  test('a mention of everyone counts as a mention of us, unless turned off', () {
    bool notifies(Conversation c, {bool alert = true, bool mentionsMe = false, bool dnd = false, NotificationProfile? profile}) =>
        messageNotifies(c, mentionsMe: mentionsMe, repliesToMe: false, everyoneAlert: alert, dnd: dnd, profile: profile);
    Conversation g({bool? everyone, bool? mentions, int? mutedUntil = -1}) =>
        conv(kind: 'group', group: 'g', mutedUntil: mutedUntil, everyone: everyone, mentions: mentions);
    expect(g().notifyEveryone, isTrue, reason: 'an older core does not say');
    expect(notifies(g()), isTrue);
    expect(notifies(g(everyone: false)), isFalse);
    expect(notifies(g(everyone: false), mentionsMe: true), isTrue, reason: 'our own mention stays');
    expect(notifies(g(mentions: false)), isTrue, reason: 'its own switch');
    expect(notifies(g(), alert: false), isFalse, reason: 'too soon after the last one');
    expect(notifies(group, dnd: true), isFalse);
    expect(notifies(group, profile: work), isTrue);
    expect(notifies(group, profile: const NotificationProfile(id: 'w', mentions: false)), isFalse);
    expect(notifies(g(everyone: false, mutedUntil: null), profile: work), isFalse);
  });

  test('a profile lets only its chats through', () {
    expect(messageNotifies(direct, mentionsMe: false, repliesToMe: false, dnd: false, profile: work), isTrue);
    expect(messageNotifies(group, mentionsMe: false, repliesToMe: false, dnd: false, profile: work), isFalse);
    expect(messageNotifies(group, mentionsMe: true, repliesToMe: false, dnd: false, profile: work), isTrue);
    expect(callNotifies(group, dnd: false, profile: work), isFalse);
    expect(callNotifies(direct, dnd: false, profile: work), isTrue);
    expect(callNotifies(null, dnd: false, profile: const NotificationProfile(id: 'x', callsFromEveryone: true)), isTrue);
  });

  test('calls in muted chats ring as before unless chosen', () {
    expect(callNotifies(muted, dnd: false), isTrue);
    expect(callNotifies(conv(kind: 'group', group: 'g', mutedUntil: -1), dnd: false), isFalse);
    expect(callNotifies(conv(kind: 'group', group: 'g', mutedUntil: -1, calls: true), dnd: false), isTrue);
    expect(callNotifies(conv(mutedUntil: -1, calls: false), dnd: false), isFalse);
  });

  test('profiles parse', () {
    final st = NotificationProfiles.fromJson({
      'profiles': [
        {'id': 'w', 'name': 'Work', 'allowed': ['peer:p'], 'schedule': {'enabled': true, 'days': [0, 1], 'start': 540, 'end': 1020}},
      ],
      'active': {'id': 'w', 'until': 9223372036854775807, 'manual': true},
      'schedule_ends': {'w': 123},
      'max': 10,
    });
    expect(activeProfile(st)?.name, 'Work');
    expect(isProfileForever(st.active!.until), isTrue);
    expect(st.profiles.first.schedule!.days, [0, 1]);
    expect(st.profiles.first.mentions, isTrue);
    expect(st.scheduleEnds['w'], 123);
  });
}
