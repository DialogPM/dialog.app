// Chat folders (state/chat_folders.dart): the same rules as the desktop's lib/chatFolders.ts.

import 'package:flutter_test/flutter_test.dart';

import 'package:chatapp/core/models.dart';
import 'package:chatapp/state/chat_folders.dart';

Conversation conv(String id, {String kind = 'direct', String? peer, String? group, int unread = 0, int? mutedUntil, bool archived = false}) =>
    Conversation.fromJson({
      'id': id,
      'kind': kind,
      'peer_account_id': peer,
      'group_id': group,
      'unread_count': unread,
      'muted_until': mutedUntil,
      'archived': archived,
    });

ChatFolder folder({String id = 'f', bool direct = false, bool groups = false, bool unreadOnly = false, bool muted = true, List<String> include = const [], List<String> exclude = const []}) =>
    ChatFolder(id: id, name: 'F', direct: direct, groups: groups, unreadOnly: unreadOnly, muted: muted, include: include, exclude: exclude);

void main() {
  final alice = conv('a', peer: 'alice');
  final bob = conv('b', peer: 'bob', unread: 2);
  final team = conv('t', kind: 'group', group: 'team', unread: 1);
  final quiet = conv('q', kind: 'group', group: 'quiet', mutedUntil: -1, unread: 4);
  final old = conv('o', peer: 'old', archived: true, unread: 1);
  final all = [alice, bob, team, quiet, old];

  test('chats are named the same way on every device', () {
    expect(chatRef(alice), 'peer:alice');
    expect(chatRef(team), 'group:team');
    expect(chatRef(conv('x', kind: 'group')), isNull);
  });

  test('the starting folders are the tabs the app always had', () {
    final unread = kDefaultFolders.folders[0];
    final groups = kDefaultFolders.folders[1];
    expect(all.where((c) => inFolder(unread, c)).map((c) => c.id), ['b', 't', 'q']);
    expect(all.where((c) => inFolder(groups, c)).map((c) => c.id), ['t', 'q']);
    expect(folderUnread(unread, all), 3);
    expect(missingPresets(kDefaultFolders.folders), ['direct']);
  });

  test('"Add to folder" ticks and takes out a chat whatever its state right now', () {
    // Read, so not shown in an "unread only" folder: still in it, and the tick takes it out.
    final unread = folder(direct: true, unreadOnly: true);
    expect(inFolder(unread, alice), isFalse);
    expect(isFolderMember(unread, alice), isTrue);
    final out = withChat([unread], 'f', 'peer:alice', !isFolderMember(unread, alice)).single;
    expect(out.exclude, ['peer:alice']);
    expect(isFolderMember(out, alice), isFalse);
    expect(isFolderMember(out, bob), isTrue);
    // Muted, in a folder that leaves muted chats out; archived.
    final loud = folder(groups: true, muted: false);
    expect(inFolder(loud, quiet), isFalse);
    expect(isFolderMember(loud, quiet), isTrue);
    expect(isFolderMember(folder(direct: true), old), isTrue);
    // Not of the folder's kind: in only when picked; a tick puts it in.
    expect(isFolderMember(loud, alice), isFalse);
    expect(isFolderMember(withChat([loud], 'f', 'peer:alice', true).single, alice), isTrue);
    // A call link's group is in no folder.
    expect(isFolderMember(loud, Conversation.fromJson({'id': 'l', 'kind': 'group', 'group_id': 'l', 'call_link': true})), isFalse);
  });

  test('rules, picked chats and left-out chats', () {
    final f = folder(groups: true, include: ['peer:alice'], exclude: ['group:quiet']);
    expect(inFolder(f, alice), isTrue);
    expect(inFolder(f, bob), isFalse);
    expect(inFolder(f, team), isTrue);
    expect(inFolder(f, quiet), isFalse);
    expect(inFolder(folder(groups: true, muted: false), quiet), isFalse);
    expect(inFolder(folder(include: ['peer:alice'], unreadOnly: true), alice), isFalse);
    expect(inFolder(folder(groups: true, muted: false), conv('m', kind: 'group', group: 'm', mutedUntil: 1000), now: 2000), isTrue);
    expect(inFolder(folder(direct: true, include: ['peer:old']), old), isFalse);
    expect(inFolder(folder(direct: true), old, ignoreArchived: true), isTrue);
  });

  test('add, remove, reorder and the JSON of the core', () {
    final list = [folder(id: '1', direct: true), folder(id: '2', groups: true, exclude: ['peer:alice'])];
    final added = withChat(list, '2', 'peer:alice', true);
    expect(added[1].include, ['peer:alice']);
    expect(added[1].exclude, isEmpty);
    final removed = withChat(added, '2', 'peer:alice', false);
    expect(removed[1].include, isEmpty);
    expect(inFolder(removed[1], alice), isFalse);
    expect(moveFolder(list, '2', -1).map((f) => f.id), ['2', '1']);
    expect(identical(moveFolder(list, '1', -1), list), isTrue);
    expect(folderOfFilter('folder:2', list)?.id, '2');
    expect(folderOfFilter('folder:9', list), isNull);

    final p = presetFolder('direct');
    expect(RegExp(r'^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$').hasMatch(p.id), isTrue);
    expect(folderName(p, (k) => '<$k>'), '<folders.preset.direct>');
    final back = ChatFolder.fromJson(p.copyWith(name: 'People', emoji: '👥').toJson());
    expect(back.name, 'People');
    expect(back.emoji, '👥');
    expect(back.preset, 'direct');
    expect(back.direct && !back.groups && back.muted, isTrue);
    // Fields missing in records of other versions have their defaults.
    final bare = ChatFolder.fromJson({'id': 'x', 'name': 'n'});
    expect(bare.muted && !bare.direct && bare.include.isEmpty, isTrue);
    final state = ChatFolders.fromJson({'folders': [p.toJson()], 'max': 10, 'untouched': false});
    expect(state.folders.single.id, p.id);
  });
}
