import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/state/call_links.dart';
import 'package:flutter_test/flutter_test.dart';

InvitePreview _preview({bool member = false, bool approval = true, bool requested = false, bool banned = false, bool ended = false}) =>
    InvitePreview.fromJson({
      'group_id': 'g',
      'name': 'Team call',
      'description': '',
      'member_count': 2,
      'approval': approval,
      'is_member': member,
      'requested': requested,
      'banned': banned,
      'conversation_id': member ? 'c' : null,
      'call_link': {'expires_at': null, 'ended': ended, 'max_people': 8},
    });

GroupCallInfo _call(List<Map<String, Object>> participants, {bool joined = false, bool ended = false}) => GroupCallInfo.fromJson({
      'group_id': 'g',
      'conversation_id': 'c',
      'call_id': 'x',
      'started_by': 'a',
      'started_at': 1,
      'video': true,
      'participants': participants,
      'joined': joined,
      'ringing': false,
      'ended': ended,
      'max_participants': 2,
    });

void main() {
  test('where someone who opened the link stands', () {
    expect(callLinkStanding(_preview(member: true, ended: true)), 'join');
    expect(callLinkStanding(_preview(ended: true)), 'ended');
    expect(callLinkStanding(_preview(banned: true)), 'denied');
    expect(callLinkStanding(_preview(approval: false)), 'join');
    expect(callLinkStanding(_preview()), 'ask');
    expect(callLinkStanding(_preview(requested: true)), 'waiting');
    expect(_preview().callLink?.maxPeople, 8);
    expect(_preview().copyWith(requested: true).requested, isTrue);
  });

  test('who is in the call, and when it is full', () {
    expect(callPresence(null).people, isEmpty);
    final two = _call([
      {'account_id': 'a', 'device_id': 1},
      {'account_id': 'a', 'device_id': 2},
    ]);
    expect(callPresence(two).people, ['a']);
    expect(callPresence(two).full, isTrue);
    // Already in it: not full for us; over: nobody.
    expect(callPresence(_call([{'account_id': 'a', 'device_id': 1}, {'account_id': 'b', 'device_id': 1}], joined: true)).full, isFalse);
    expect(callPresence(_call([{'account_id': 'a', 'device_id': 1}], ended: true)).people, isEmpty);
  });

  test('expiry choices', () {
    expect(callLinkExpiresAt('never', 1000), isNull);
    expect(callLinkExpiresAt('1h', 1000), 1000 + 3600000);
    expect(callLinkExpiresAt('30d', 0), 30 * 24 * 3600000);
  });

  test('models read the core', () {
    final c = CallLink.fromJson({
      'conversation_id': 'c',
      'group_id': 'g',
      'name': 'Team call',
      'link': 'https://dialog.pm/join/#x',
      'link_on': true,
      'approval': true,
      'expires_at': 5,
      'expired': false,
      'created_by': 'a',
      'mine': true,
      'admin': true,
      'member_count': 3,
      'max_people': 8,
      'join_requests': 2,
    });
    expect((c.name, c.linkOn, c.expiresAt, c.joinRequests, c.admin), ('Team call', true, 5, 2, true));
    expect(Conversation.fromJson({'id': 'c', 'kind': 'group', 'call_link': true}).callLink, isTrue);
    expect(Conversation.fromJson({'id': 'c', 'kind': 'group'}).callLink, isFalse);
  });

  test('the list does not outlive the account it belongs to', () {
    putCallLink(CallLink.fromJson({'conversation_id': 'c', 'group_id': 'g', 'name': 'Team call'}));
    callLinksSupported.value = false;
    expect(callLinks.value, hasLength(1));
    // Signed out, or another profile.
    resetCallLinks();
    expect(callLinks.value, isNull);
    expect(callLinksSupported.value, isTrue);
  });
}
