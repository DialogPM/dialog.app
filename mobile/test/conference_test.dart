import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/l10n/strings.g.dart';
import 'package:chatapp/state/group_calls.dart' show groupCallErrorText;
import 'package:chatapp/util/conference.dart';
import 'package:chatapp/util/format.dart';
import 'package:flutter_test/flutter_test.dart';

const _min = 60000;
const _hour = 60 * _min;

Conference _conf({
  int startsAt = 100 * _hour,
  int durationMin = 60,
  String state = 'upcoming',
  bool cancelled = false,
  bool mine = false,
}) =>
    Conference(
      conversationId: 'c',
      title: 'Weekly',
      startsAt: startsAt,
      durationMin: durationMin,
      endsAt: startsAt + durationMin * _min,
      opensAt: startsAt - 15 * _min,
      state: state,
      cancelled: cancelled,
      mine: mine,
    );

GroupCallParticipant _p(String account, int device, {bool recording = false, bool me = false}) =>
    GroupCallParticipant(accountId: account, deviceId: device, recording: recording, me: me);

void main() {
  setUp(() => currentLanguage = 'en');

  group('models', () {
    test('a conference parses', () {
      final c = Conference.fromJson({
        'conversation_id': 'conv',
        'group_id': 'grp',
        'title': 'Planning',
        'starts_at': 1000000,
        'duration_min': 45,
        'ends_at': 3700000,
        'opens_at': 100000,
        'recording': 'creator',
        'created_by': 'acc',
        'mine': true,
        'cancelled': false,
        'state': 'open',
        'link': 'chatapp://join/AAAAAAAAAAAAAAAAAAAAAA',
        'member_count': 3,
        'max_people': 8,
        'can_record': false,
      });
      expect(c.conversationId, 'conv');
      expect(c.groupId, 'grp');
      expect(c.title, 'Planning');
      expect(c.startsAt, 1000000);
      expect(c.durationMin, 45);
      expect(c.endsAt, 3700000);
      expect(c.opensAt, 100000);
      expect(c.recording, 'creator');
      expect(c.mine, isTrue);
      expect(c.state, 'open');
      expect(c.link, 'chatapp://join/AAAAAAAAAAAAAAAAAAAAAA');
      expect(c.memberCount, 3);
      expect(c.maxPeople, 8);
      expect(c.canRecord, isFalse);
    });

    test('a conference with fields missing gets safe defaults', () {
      final c = Conference.fromJson({'conversation_id': 'conv', 'title': 'T', 'starts_at': 600000, 'duration_min': 30});
      expect(c.endsAt, 600000 + 30 * _min);
      expect(c.opensAt, 600000);
      expect(c.recording, 'none');
      expect(c.link, isNull);
      expect(c.mine, isFalse);
      expect(c.cancelled, isFalse);
      expect(c.state, 'upcoming');
      expect(c.maxPeople, 8);
      expect(Conference.fromJson({'cancelled': true}).state, 'cancelled');
    });

    test('group info: with and without a conference', () {
      final base = {'conversation_id': 'c', 'group_id': 'g', 'name': 'N', 'members': <Object>[], 'settings': <String, Object>{}};
      expect(GroupInfo.fromJson(base).conference, isNull);
      expect(GroupInfo.fromJson({...base, 'conference': null}).conference, isNull);
      final g = GroupInfo.fromJson({
        ...base,
        'conference': {'conversation_id': 'c', 'title': 'N', 'starts_at': 5, 'duration_min': 60, 'recording': 'all', 'state': 'ended'},
      });
      expect(g.conference!.recording, 'all');
      expect(g.conference!.state, 'ended');
    });

    test('invite preview: with and without a conference', () {
      final base = {'group_id': 'g', 'name': 'N', 'description': '', 'member_count': 8, 'approval': false, 'is_member': false, 'requested': false};
      expect(InvitePreview.fromJson(base).conference, isNull);
      final p = InvitePreview.fromJson({
        ...base,
        'conference': {'starts_at': 7, 'duration_min': 90, 'ends_at': 5400007, 'recording': 'none', 'cancelled': false, 'ended': false, 'full': true, 'max_people': 8},
      });
      expect(p.conference!.full, isTrue);
      expect(p.conference!.closed, isTrue);
      expect(p.conference!.durationMin, 90);
      final open = InvitePreview.fromJson({...base, 'conference': {'starts_at': 7, 'duration_min': 30}});
      expect(open.conference!.closed, isFalse);
      expect(open.conference!.endsAt, 7 + 30 * _min);
      expect(open.conference!.maxPeople, 8);
      expect(ConferenceInvite.fromJson({'ended': true}).closed, isTrue);
      expect(ConferenceInvite.fromJson({'cancelled': true}).closed, isTrue);
    });

    test('group call: recording per participant, rule and can_record; absent in old payloads', () {
      final old = GroupCallInfo.fromJson({
        'group_id': 'g',
        'conversation_id': 'c',
        'call_id': 'k',
        'participants': [
          {'account_id': 'a', 'device_id': 1, 'me': true},
        ],
      });
      expect(old.participants.single.recording, isFalse);
      expect(old.recordingRule, isNull);
      expect(old.canRecord, isFalse);
      final now = GroupCallInfo.fromJson({
        'group_id': 'g',
        'conversation_id': 'c',
        'call_id': 'k',
        'participants': [
          {'account_id': 'a', 'device_id': 1, 'me': true, 'recording': false},
          {'account_id': 'b', 'device_id': 2, 'recording': true},
        ],
        'recording_rule': 'all',
        'can_record': true,
      });
      expect(now.participants.last.recording, isTrue);
      expect(now.recordingRule, 'all');
      expect(now.canRecord, isTrue);
    });

    test('a reminder parses, also from the raw event', () {
      final e = CoreEvent.tryParse(
          '{"event":"conference_reminder","payload":{"conversation_id":"c","group_id":"g","title":"Planning","starts_at":9,"kind":"start"}}')!;
      expect(e.name, Events.conferenceReminder);
      final r = ConferenceReminder.fromJson(e.json);
      expect(r.conversationId, 'c');
      expect(r.title, 'Planning');
      expect(r.startsAt, 9);
      expect(r.kind, 'start');
      expect(ConferenceReminder.fromJson({'conversation_id': 'c'}).kind, 'soon');
    });
  });

  group('state over time', () {
    test('upcoming, then open 15 minutes before, then ended', () {
      final c = _conf();
      expect(conferenceStateAt(c, c.startsAt - _hour), 'upcoming');
      expect(conferenceStateAt(c, c.opensAt - 1), 'upcoming');
      expect(conferenceStateAt(c, c.opensAt), 'open');
      expect(conferenceStateAt(c, c.startsAt + 10 * _min), 'open');
      expect(conferenceStateAt(c, c.endsAt), 'ended');
    });

    test('what the core says is final for cancelled and ended; open is kept until the end', () {
      expect(conferenceStateAt(_conf(cancelled: true), 0), 'cancelled');
      expect(conferenceStateAt(_conf(state: 'cancelled'), 0), 'cancelled');
      expect(conferenceStateAt(_conf(state: 'ended'), 0), 'ended');
      final open = _conf(state: 'open');
      expect(conferenceStateAt(open, 0), 'open');
      expect(conferenceStateAt(open, open.endsAt + 1), 'ended');
    });

    test('who can start the call', () {
      final theirs = _conf(), ours = _conf(mine: true);
      final early = theirs.startsAt - 2 * _hour;
      expect(conferenceCanStart(theirs, early), isFalse);
      expect(conferenceCanStart(ours, early), isTrue);
      expect(conferenceCanStart(theirs, theirs.opensAt), isTrue);
      expect(conferenceCanStart(ours, ours.endsAt), isFalse);
      expect(conferenceCanStart(_conf(mine: true, cancelled: true), early), isFalse);
    });

    test('upcoming first (soonest first), then ended and cancelled (latest first)', () {
      final a = _conf(startsAt: 10 * _hour), b = _conf(startsAt: 20 * _hour);
      final old1 = _conf(startsAt: 1 * _hour), old2 = _conf(startsAt: 2 * _hour);
      final gone = _conf(startsAt: 15 * _hour, cancelled: true);
      final sorted = sortConferences([b, old1, gone, a, old2], 5 * _hour);
      expect(sorted, [a, b, gone, old2, old1]);
    });
  });

  group('texts', () {
    test('durations', () {
      expect(conferenceDurationLabel(30, 'en'), '30 min');
      expect(conferenceDurationLabel(60, 'en'), '1 h');
      expect(conferenceDurationLabel(90, 'en'), '1 h 30 min');
      expect(conferenceDurationLabel(180, 'en'), '3 h');
      expect(conferenceDurationLabel(90, 'de'), '1 Std. 30 Min.');
      expect(kConferenceDurations, [30, 45, 60, 90, 120, 180]);
    });

    test('countdown', () {
      const now = 1000 * _hour;
      expect(conferenceStartsIn(now + 12 * _min, now, 'en'), 'Starts in 12 min');
      expect(conferenceStartsIn(now + 2 * _hour + 5 * _min, now, 'en'), 'Starts in 2 h 5 min');
      expect(conferenceStartsIn(now + 76 * _hour, now, 'en'), 'Starts in 3 d 4 h');
      expect(conferenceStartsIn(now + 30000, now, 'en'), 'Starting now');
      expect(conferenceStartsIn(now - _hour, now, 'en'), 'Starting now');
    });

    test('state label', () {
      final c = _conf();
      expect(conferenceStateLabel(c, c.startsAt - 30 * _min, 'en'), 'Starts in 30 min');
      expect(conferenceStateLabel(c, c.startsAt, 'en'), 'Open now');
      expect(conferenceStateLabel(c, c.endsAt, 'en'), 'Ended');
      expect(conferenceStateLabel(_conf(cancelled: true), 0, 'en'), 'Cancelled');
    });

    test('recording rule in words', () {
      expect(recordingRuleLabel('none', 'en'), 'Recording: nobody');
      expect(recordingRuleLabel('creator', 'en'), 'Recording: only the organiser');
      expect(recordingRuleLabel('all', 'en'), 'Recording: everyone');
      expect(recordingRuleLabel(null, 'en'), 'Recording: nobody');
      expect(recordingRuleLabel('something_new', 'en'), 'Recording: nobody');
    });

    test('utc offset and time zone', () {
      expect(formatUtcOffset(Duration.zero), '+00:00');
      expect(formatUtcOffset(const Duration(hours: 2)), '+02:00');
      expect(formatUtcOffset(const Duration(hours: -3, minutes: -30)), '-03:30');
      expect(formatUtcOffset(const Duration(hours: 5, minutes: 45)), '+05:45');
      final utc = DateTime.utc(2026, 11, 29, 12);
      expect(timeZoneLabel(utc), 'UTC (UTC+00:00)');
    });

    test('picked local date and time to UTC milliseconds', () {
      final ms = localToUtcMs(2026, 12, 24, 18, 30);
      final back = DateTime.fromMillisecondsSinceEpoch(ms);
      expect([back.year, back.month, back.day, back.hour, back.minute], [2026, 12, 24, 18, 30]);
      expect(ms, DateTime(2026, 12, 24, 18, 30).toUtc().millisecondsSinceEpoch);
    });

    test('default start: the next full hour, at least 30 minutes away', () {
      expect(defaultConferenceStart(DateTime(2026, 11, 29, 10, 10)), DateTime(2026, 11, 29, 11));
      expect(defaultConferenceStart(DateTime(2026, 11, 29, 10, 45)), DateTime(2026, 11, 29, 12));
      expect(defaultConferenceStart(DateTime(2026, 11, 29, 23, 50)), DateTime(2026, 11, 30, 1));
    });

    test('reminder text hides the title when previews are off', () {
      const soon = ConferenceReminder(conversationId: 'c', title: 'Budget', startsAt: 0, kind: 'soon');
      const start = ConferenceReminder(conversationId: 'c', title: 'Budget', startsAt: 0, kind: 'start');
      expect(reminderText(soon, 'en', preview: true), '${isolate('Budget')} starts in 10 minutes');
      expect(reminderText(start, 'en', preview: true), '${isolate('Budget')} is starting now');
      expect(reminderText(soon, 'en', preview: false), 'A conference starts in 10 minutes');
      expect(reminderText(start, 'en', preview: false), 'A conference is starting now');
      expect(reminderText(start, 'en', preview: false), isNot(contains('Budget')));
      const untitled = ConferenceReminder(conversationId: 'c', title: ' ', startsAt: 0, kind: 'soon');
      expect(reminderText(untitled, 'en', preview: true), 'A conference starts in 10 minutes');
    });

    test('the cancelled system message; unknown types give no text and do not throw', () {
      expect(systemText(const SystemEvent(type: 'conference_cancelled', actorName: 'Ana', targetNames: []), 'en'), '${isolate('Ana')} cancelled the conference');
      expect(systemText(const SystemEvent(type: 'conference_cancelled', actorName: 'You', targetNames: []), 'en'), 'You cancelled the conference');
      expect(systemText(const SystemEvent(type: 'conference_something_new', targetNames: []), 'en'), '');
    });

    test('errors of joining and of starting the call', () {
      for (final code in ['conference_full', 'conference_ended', 'conference_cancelled', 'conference_not_open']) {
        expect(hasTranslation('errors.$code'), isTrue, reason: code);
      }
      expect(groupCallErrorText(const CoreError('conference_not_open', 'x')), tr('errors.conference_not_open'));
      expect(groupCallErrorText('conference_cancelled: nope'), tr('errors.conference_cancelled'));
      expect(groupCallErrorText(const CoreError('internal', 'boom')), tr('groupCall.joinFailed'));
      expect(groupCallErrorText(const CoreError('conference_full', 'x')), tr('groupCall.joinFailed'));
    });

    test('every language has every conference string, with the same placeholders', () {
      final en = kStrings['en']!;
      final keys = en.keys.where((k) => k.startsWith('mobile.conf.')).toList();
      expect(keys.length, greaterThan(50));
      final ph = RegExp(r'\{\{(\w+)\}\}');
      List<String> holes(String s) => ph.allMatches(s).map((m) => m.group(1)!).toList()..sort();
      for (final l in kLanguages) {
        final table = kStrings[l.code]!;
        for (final k in keys) {
          expect(table.containsKey(k), isTrue, reason: '${l.code} $k');
          expect(holes(table[k]!), holes(en[k]!), reason: '${l.code} $k');
        }
      }
    });
  });

  group('who records', () {
    test('nobody', () {
      final ps = [_p('a', 1, me: true), _p('b', 1)];
      expect(recordingKeys(ps), isEmpty);
      expect(recordingAccounts(ps), isEmpty);
      expect(recordingLabel(const [], 'en'), isNull);
    });

    test('one person, also with two devices in the call', () {
      final ps = [_p('a', 1, me: true), _p('b', 1, recording: true), _p('b', 2, recording: true), _p('c', 1)];
      expect(recordingKeys(ps), {'b:1', 'b:2'});
      expect(recordingAccounts(ps), ['b']);
      expect(recordingLabel(const ['Ana'], 'en'), '${isolate('Ana')} is recording this call');
    });

    test('several people', () {
      final ps = [_p('a', 1, recording: true), _p('b', 1, recording: true), _p('c', 1, recording: true)];
      expect(recordingAccounts(ps), ['a', 'b', 'c']);
      expect(recordingLabel(const ['Ana', 'Bob', 'Cy'], 'en'), '3 people are recording this call');
    });

    test('a recorder without a known name', () {
      expect(recordingLabel(const [''], 'en'), 'Someone is recording this call');
    });

    test('who started recording since the last list', () {
      expect(newRecorders(const [], const ['a']), ['a']);
      expect(newRecorders(const ['a'], const ['a', 'b']), ['b']);
      expect(newRecorders(const ['a', 'b'], const ['b']), isEmpty);
      expect(newRecorders(const ['a'], const ['a']), isEmpty);
    });
  });
}
