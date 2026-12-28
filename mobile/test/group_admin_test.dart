import 'dart:convert';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/features/info/info_page.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';
import 'package:chatapp/util/format.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

Widget _app(Widget child) => UncontrolledProviderScope(
      container: container,
      child: MaterialApp(theme: buildTheme(ChatTokens.build(Direction.a, dark: false)), home: L10n(lang: 'en', child: child)),
    );

Json _conv() => {
      'id': 'g1', 'kind': 'group', 'title': 'Stage crew', 'group_id': 'gid', 'is_admin': true, 'left': false,
      'unread_count': 0, 'archived': false, 'pinned': false, 'disappearing_seconds': 0, 'blocked': false, 'updated_at': 1,
    };

Json _group({String? label, bool adminsOnly = false, Json? ended}) => {
      'conversation_id': 'g1',
      'group_id': 'gid',
      'name': 'Stage crew',
      'description': '',
      'member_count': 2,
      'my_role': 'admin',
      'settings': {'only_admins_send': false, 'only_admins_edit': false, 'labels_admins_only': adminsOnly},
      'created_at': 1,
      'members': [
        {'account_id': 'me', 'number': '1', 'display_name': 'You', 'role': 'admin', 'is_me': true},
        {'account_id': 'bob', 'number': '2', 'display_name': 'Bob', 'role': 'member', 'is_me': false, 'label': label},
      ],
      'ended': ended,
    };

void main() {
  test('labels, the end of a group and the sender label are read from the core', () {
    final g = GroupInfo.fromJson(_group(label: '🎤 Host', adminsOnly: true, ended: {'by': 'me', 'by_name': 'You', 'at': 5}));
    expect(g.members.last.label, '🎤 Host');
    expect(g.members.first.label, isNull);
    expect(g.settings.labelsAdminsOnly, isTrue);
    expect((g.ended!.by, g.ended!.byName, g.ended!.at), ('me', 'You', 5));
    expect(GroupInfo.fromJson(_group()).ended, isNull);
    expect(GroupMember.fromJson({'account_id': 'a', 'label': ''}).label, isNull, reason: 'empty is no label');
    final m = Message.fromJson({'id': 'm', 'conversation_id': 'g1', 'sender_account_id': 'bob', 'sender_name': 'Bob', 'kind': 'text', 'sender_label': '🎤 Host'});
    expect(m.senderLabel, '🎤 Host');
    expect(systemText(const SystemEvent(type: 'group_ended', actorName: 'Ana', targetNames: []), 'en'), '\u2068Ana\u2069 ended the group');
    expect(systemText(const SystemEvent(type: 'group_ended', actorName: 'You', targetNames: []), 'en'), 'You ended the group');
  });

  testWidgets('an admin labels a member, removes them with their messages and ends the group', (tester) async {
    tester.view.physicalSize = const Size(800, 2400);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    final calls = <(String, Map<String, dynamic>?)>[];
    container = ProviderContainer();
    backend = Backend((cmd, req) async {
      calls.add((cmd, jsonDecode(req) as Map<String, dynamic>?));
      switch (cmd) {
        case 'set_member_label':
          return jsonEncode(_group(label: '🎤 Host'));
        case 'remove_group_member':
        case 'set_labels_admins_only':
          return jsonEncode(_group(adminsOnly: true));
        case 'end_group':
          return jsonEncode(_group(ended: {'by': 'me', 'by_name': 'You', 'at': 5}));
        case 'list_media':
          return '[]';
      }
      return 'null';
    }, const Stream.empty());
    store.upsertConversation(Conversation.fromJson(_conv()));
    store.upsertGroup(GroupInfo.fromJson(_group()));
    await tester.pumpWidget(_app(const InfoPage(conversationId: 'g1')));
    await tester.pumpAndSettle();

    // A label for Bob.
    await tester.tap(find.text('Bob'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Set label'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField), '🎤 Host');
    await tester.tap(find.text('Save'));
    await tester.pumpAndSettle();
    expect(calls.last.$2, {'conversation_id': 'g1', 'account_id': 'bob', 'label': '🎤 Host'});
    expect(find.text('🎤 Host'), findsOneWidget);

    // Only admins set labels.
    await tester.tap(find.byKey(const ValueKey('labels-admins-only')));
    await tester.pumpAndSettle();
    expect(calls.last.$2, {'conversation_id': 'g1', 'admins_only': true});

    // Removed with everything Bob sent.
    await tester.tap(find.text('Bob'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Remove from group'));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('remove-with-messages')));
    await tester.pump();
    await tester.tap(find.text('Remove'));
    await tester.pumpAndSettle();
    expect(calls.last.$2, {'conversation_id': 'g1', 'account_id': 'bob', 'delete_messages': true});

    // Ended, after a confirmation.
    await tester.tap(find.byKey(const ValueKey('end-group')));
    await tester.pumpAndSettle();
    expect(find.text('End this group?'), findsOneWidget);
    await tester.tap(find.text('End group').last);
    await tester.pumpAndSettle();
    expect(calls.last.$1, 'end_group');
    expect(find.byKey(const ValueKey('end-group')), findsNothing, reason: 'ended: nothing left to manage');
  });
}
