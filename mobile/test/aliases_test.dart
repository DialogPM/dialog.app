import 'dart:convert';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/features/chats/chat_list.dart';
import 'package:chatapp/features/conversation/request_bar.dart';
import 'package:chatapp/features/settings/aliases_page.dart';
import 'package:chatapp/features/settings/username_link.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';
import 'package:chatapp/widgets/alias_label.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

Widget _app(Widget child) => UncontrolledProviderScope(
      container: container,
      child: MaterialApp(theme: buildTheme(ChatTokens.build(Direction.a, dark: false)), home: L10n(lang: 'en', child: child)),
    );

Json _conv({Object? viaAlias, String kind = 'direct', bool accepted = false}) => {
      'id': 'c1', 'kind': kind, 'title': 'Stranger', 'peer_account_id': kind == 'direct' ? 'a1' : null,
      'is_admin': false, 'left': false, 'unread_count': 1, 'archived': false, 'pinned': false,
      'disappearing_seconds': 0, 'blocked': false, 'updated_at': 1, 'accepted': accepted, 'via_alias': viaAlias,
    };

void main() {
  group('alias models', () {
    test('via_alias on a contact, a conversation and a found account', () {
      final c = Contact.fromJson({'account_id': 'a1', 'number': '1', 'display_name': 'X', 'via_alias': 'myapp'});
      expect(c.viaAlias, 'myapp');
      expect(Contact.fromJson({'account_id': 'a1', 'via_alias': null}).viaAlias, isNull);
      // An older core leaves the field out; an empty name is no alias.
      expect(Contact.fromJson({'account_id': 'a1'}).viaAlias, isNull);
      expect(Contact.fromJson({'account_id': 'a1', 'via_alias': ''}).viaAlias, isNull);

      expect(Conversation.fromJson(_conv(viaAlias: 'shop.01')).viaAlias, 'shop.01');
      expect(Conversation.fromJson(_conv()).viaAlias, isNull);
      expect(Conversation.fromJson({'id': 'c2'}).viaAlias, isNull);
      // Direct chats only, whatever the payload says.
      expect(Conversation.fromJson(_conv(viaAlias: 'myapp', kind: 'group')).viaAlias, isNull);

      final f = FoundAccount.fromJson({'account_id': 'a1', 'number': '1', 'username': 'myapp', 'display_name': 'X', 'is_me': false, 'via_alias': 'myapp'});
      expect(f.viaAlias, 'myapp');
      expect(FoundAccount.fromJson({'account_id': 'a1'}).viaAlias, isNull);
    });

    test('alias list and its limit', () {
      final l = AliasList.fromJson(jsonDecode('{"aliases": [{"alias": "myapp", "created_at": 123}, {"alias": "shop"}], "limit": 3}') as Json);
      expect(l.aliases.map((a) => a.alias), ['myapp', 'shop']);
      expect(l.aliases.first.createdAt, 123);
      expect(l.limit, 3);
      expect(l.full, isFalse);
      final unlimited = AliasList.fromJson({'aliases': [for (var i = 0; i < 9; i++) {'alias': 'name$i', 'created_at': i}], 'limit': null});
      expect(unlimited.limit, isNull);
      expect(unlimited.full, isFalse);
      expect(AliasList.fromJson({'aliases': [{'alias': 'a1a'}], 'limit': 1}).full, isTrue);
      expect(AliasList.fromJson({}).aliases, isEmpty);
    });

    test('an alias follows the username rules', () {
      expect(usernameValid('myapp'), isTrue);
      expect(usernameValid('my_app.42'), isTrue);
      expect(usernameValid('ab'), isFalse);
      expect(usernameValid('1abc'), isFalse);
      expect(usernameValid('MyApp'), isFalse);
      expect(usernameValid('myapp.1'), isFalse);
    });
  });

  testWidgets('aliases page: list, count, add with errors, copy link, remove, limit', (tester) async {
    final calls = <(String, Object?)>[];
    var aliases = <Json>[{'alias': 'myapp', 'created_at': 1}];
    String list() => jsonEncode({'aliases': aliases, 'limit': 2});
    String? clipboard;
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
      if (call.method == 'Clipboard.setData') clipboard = (call.arguments as Map)['text'] as String?;
      return null;
    });
    addTearDown(() => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(SystemChannels.platform, null));
    container = ProviderContainer();
    backend = Backend((cmd, req) async {
      final r = jsonDecode(req);
      calls.add((cmd, r is Map ? r['alias'] : null));
      switch (cmd) {
        case 'list_aliases':
          return list();
        case 'add_alias':
          if (r['alias'] == 'taken') throw 'conflict: taken';
          aliases = [...aliases, {'alias': r['alias'], 'created_at': 2}];
          return list();
        case 'remove_alias':
          aliases = aliases.where((a) => a['alias'] != r['alias']).toList();
          return list();
        case 'get_alias_link':
          return jsonEncode({'link': 'chatapp://u?s=x#${r['alias']}', 'username': r['alias']});
      }
      return 'null';
    }, const Stream.empty());

    await tester.pumpWidget(_app(const AliasesPage()));
    await tester.pumpAndSettle();
    expect(find.text('@myapp'), findsOneWidget);
    expect(find.text('1 of 2'), findsOneWidget);
    expect(find.textContaining('not separate identities'), findsOneWidget);

    // Not signed in to the official server: the link is the core's link for that alias.
    await tester.tap(find.text('@myapp'));
    await tester.pumpAndSettle();
    expect(clipboard, 'chatapp://u?s=x#myapp');

    await tester.tap(find.byKey(const ValueKey('alias-add')));
    await tester.pumpAndSettle();
    await tester.enterText(find.byKey(const ValueKey('alias-field')), 'ab');
    await tester.pumpAndSettle();
    await tester.tap(find.text('Add'));
    await tester.pumpAndSettle();
    expect(calls.where((c) => c.$1 == 'add_alias'), isEmpty); // too short: nothing is sent

    await tester.enterText(find.byKey(const ValueKey('alias-field')), '@Taken');
    await tester.pumpAndSettle();
    await tester.tap(find.text('Add'));
    await tester.pumpAndSettle();
    expect(calls.last, ('add_alias', 'taken')); // lower case, without "@"
    expect(find.text('This alias is already in use'), findsOneWidget);

    await tester.enterText(find.byKey(const ValueKey('alias-field')), 'shop');
    await tester.pumpAndSettle();
    await tester.tap(find.text('Add'));
    await tester.pumpAndSettle();
    expect(find.text('@shop'), findsOneWidget);
    expect(find.text('2 of 2'), findsOneWidget);
    // At the limit: no "add", the limit message instead.
    expect(find.byKey(const ValueKey('alias-add')), findsNothing);
    expect(find.text('You have reached the limit of 2 aliases'), findsOneWidget);

    await tester.tap(find.descendant(of: find.byKey(const ValueKey('alias-shop')), matching: find.bySemanticsLabel('Remove alias')));
    await tester.pumpAndSettle();
    expect(find.textContaining('reserved for you for 30 days'), findsOneWidget);
    await tester.tap(find.text('Remove'));
    await tester.pumpAndSettle();
    expect(calls.last, ('remove_alias', 'shop'));
    expect(find.text('@shop'), findsNothing);
    expect(find.text('1 of 2'), findsOneWidget);
    expect(find.byKey(const ValueKey('alias-add')), findsOneWidget);
  });

  testWidgets('aliases page: nothing about limits when there is none', (tester) async {
    container = ProviderContainer();
    backend = Backend((cmd, req) async => cmd == 'list_aliases' ? jsonEncode({'aliases': [{'alias': 'one'}, {'alias': 'two'}], 'limit': null}) : 'null', const Stream.empty());
    await tester.pumpWidget(_app(const AliasesPage()));
    await tester.pumpAndSettle();
    expect(find.text('@one'), findsOneWidget);
    expect(find.byKey(const ValueKey('alias-count')), findsNothing);
    expect(find.byKey(const ValueKey('alias-limit')), findsNothing);
    expect(find.byKey(const ValueKey('alias-add')), findsOneWidget);
  });

  testWidgets('message request says which alias the stranger used', (tester) async {
    container = ProviderContainer();
    backend = Backend((cmd, req) async => 'null', const Stream.empty());
    await tester.pumpWidget(_app(Scaffold(body: Column(children: [RequestBar(conv: Conversation.fromJson(_conv(viaAlias: 'myapp')))]))));
    await tester.pumpAndSettle();
    expect(find.text('Found you through @myapp'), findsOneWidget);
    await tester.pumpWidget(_app(Scaffold(body: Column(children: [RequestBar(conv: Conversation.fromJson(_conv()))]))));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('via-alias')), findsNothing);
  });

  group('alias names', () {
    test('models: the new fields, present and absent', () {
      final l = AliasList.fromJson(jsonDecode('{"aliases": [{"alias": "myapp", "name": "My App", "created_at": 1}, {"alias": "shop", "name": null}, {"alias": "old"}, {"alias": "blank", "name": " "}], "limit": 5}') as Json);
      expect(l.aliases.map((a) => a.name), ['My App', null, null, null]);

      final c = Contact.fromJson({
        'account_id': 'a1', 'number': '1', 'display_name': 'Their Shop',
        'via_alias': 'myapp', 'via_alias_name': 'My App', 'found_alias': 'shop', 'found_alias_name': 'Their Shop',
      });
      expect((c.viaAlias, c.viaAliasName, c.foundAlias, c.foundAliasName), ('myapp', 'My App', 'shop', 'Their Shop'));
      expect(c.displayName, 'Their Shop'); // the core's name, not recomputed
      // An older core: none of them.
      final old = Contact.fromJson({'account_id': 'a1', 'via_alias': 'myapp'});
      expect((old.viaAlias, old.viaAliasName, old.foundAlias, old.foundAliasName), ('myapp', null, null, null));
      // A name without its alias means nothing.
      final stray = Contact.fromJson({'account_id': 'a1', 'via_alias_name': 'My App', 'found_alias_name': 'X'});
      expect((stray.viaAliasName, stray.foundAliasName), (null, null));

      final conv = Conversation.fromJson({..._conv(viaAlias: 'myapp'), 'via_alias_name': 'My App', 'found_alias': 'shop'});
      expect((conv.viaAlias, conv.viaAliasName, conv.foundAlias), ('myapp', 'My App', 'shop'));
      final plain = Conversation.fromJson(_conv(viaAlias: 'myapp'));
      expect((plain.viaAliasName, plain.foundAlias), (null, null));
      expect(Conversation.fromJson({'id': 'c2'}).foundAlias, isNull);
      // Direct chats only.
      final group = Conversation.fromJson({..._conv(viaAlias: 'myapp', kind: 'group'), 'via_alias_name': 'My App', 'found_alias': 'shop'});
      expect((group.viaAlias, group.viaAliasName, group.foundAlias), (null, null, null));

      final f = FoundAccount.fromJson({'account_id': 'a1', 'number': '1', 'username': 'shop', 'display_name': 'Their Shop', 'is_me': false, 'via_alias': 'shop', 'alias_name': 'Their Shop'});
      expect((f.aliasName, f.displayName, f.username), ('Their Shop', 'Their Shop', 'shop'));
      expect(FoundAccount.fromJson({'account_id': 'a1', 'via_alias': 'shop'}).aliasName, isNull);
    });

    testWidgets('aliases page: shows the name, the add form sends it, "change name" sets and removes it', (tester) async {
      final calls = <(String, Json)>[];
      var aliases = <Json>[{'alias': 'myapp', 'name': 'My App', 'created_at': 1}, {'alias': 'plain', 'created_at': 2}];
      String list() => jsonEncode({'aliases': aliases, 'limit': null});
      container = ProviderContainer();
      backend = Backend((cmd, req) async {
        final r = jsonDecode(req);
        if (r is Map) calls.add((cmd, Json.from(r)));
        switch (cmd) {
          case 'list_aliases':
            return list();
          case 'add_alias':
            aliases = [...aliases, {'alias': r['alias'], 'name': r['name'], 'created_at': 3}];
            return list();
          case 'set_alias_name':
            aliases = [for (final a in aliases) a['alias'] == r['alias'] ? {...a, 'name': r['name']} : a];
            return list();
        }
        return 'null';
      }, const Stream.empty());

      await tester.pumpWidget(_app(const AliasesPage()));
      await tester.pumpAndSettle();
      // The name on top, "@alias" under it; an alias without a name stays as it was.
      final row = find.byKey(const ValueKey('alias-myapp'));
      expect(find.descendant(of: row, matching: find.text('My App')), findsOneWidget);
      expect(find.descendant(of: row, matching: find.text('@myapp')), findsOneWidget);
      expect(tester.getTopLeft(find.text('My App')).dy, lessThan(tester.getTopLeft(find.text('@myapp')).dy));
      expect(find.text('@plain'), findsOneWidget);

      // Add with a display name.
      await tester.tap(find.byKey(const ValueKey('alias-add')));
      await tester.pumpAndSettle();
      expect(find.text('Display name (optional)'), findsOneWidget);
      expect(find.textContaining('It is public, like the alias'), findsOneWidget);
      await tester.enterText(find.byKey(const ValueKey('alias-field')), 'shop');
      await tester.enterText(find.byKey(const ValueKey('alias-name')), '  Corner Shop ');
      await tester.pumpAndSettle();
      await tester.tap(find.text('Add'));
      await tester.pumpAndSettle();
      expect(calls.last.$1, 'add_alias');
      expect(calls.last.$2, {'alias': 'shop', 'name': 'Corner Shop'});
      expect(find.text('Corner Shop'), findsOneWidget);
      expect(find.text('@shop'), findsOneWidget);

      // Add without one: no "name" at all in the request.
      await tester.tap(find.byKey(const ValueKey('alias-add')));
      await tester.pumpAndSettle();
      await tester.enterText(find.byKey(const ValueKey('alias-field')), 'noname');
      await tester.pumpAndSettle();
      await tester.tap(find.text('Add'));
      await tester.pumpAndSettle();
      expect(calls.last.$2, {'alias': 'noname'});

      // Change name on the alias that had none.
      await tester.tap(find.descendant(of: find.byKey(const ValueKey('alias-plain')), matching: find.bySemanticsLabel('Change name')));
      await tester.pumpAndSettle();
      await tester.enterText(find.byType(TextField), 'Plain Jane');
      await tester.pumpAndSettle();
      await tester.tap(find.text('Save'));
      await tester.pumpAndSettle();
      expect(calls.last.$1, 'set_alias_name');
      expect(calls.last.$2, {'alias': 'plain', 'name': 'Plain Jane'});
      expect(find.text('Plain Jane'), findsOneWidget);

      // Saving it empty removes the name.
      await tester.tap(find.descendant(of: row, matching: find.bySemanticsLabel('Change name')));
      await tester.pumpAndSettle();
      expect(tester.widget<TextField>(find.byType(TextField)).controller!.text, 'My App');
      await tester.enterText(find.byType(TextField), '');
      await tester.pumpAndSettle();
      await tester.tap(find.text('Save'));
      await tester.pumpAndSettle();
      expect(calls.last.$2, {'alias': 'myapp', 'name': null});
      expect(find.text('My App'), findsNothing);
      expect(find.text('@myapp'), findsOneWidget);
    });

    testWidgets('the "found you through" label, with and without a name', (tester) async {
      await tester.pumpWidget(_app(const Scaffold(body: ViaAliasLabel(alias: 'myapp'))));
      await tester.pumpAndSettle();
      expect(find.text('Found you through @myapp'), findsOneWidget);
      expect(find.byKey(const ValueKey('via-alias')), findsOneWidget);
      await tester.pumpWidget(_app(const Scaffold(body: ViaAliasLabel(alias: 'myapp', name: 'My App'))));
      await tester.pumpAndSettle();
      expect(find.text('Found you through My App (@myapp)'), findsOneWidget);

      // The request bar passes the name along.
      container = ProviderContainer();
      backend = Backend((cmd, req) async => 'null', const Stream.empty());
      final conv = Conversation.fromJson({..._conv(viaAlias: 'myapp'), 'via_alias_name': 'My App'});
      await tester.pumpWidget(_app(Scaffold(body: Column(children: [RequestBar(conv: conv)]))));
      await tester.pumpAndSettle();
      expect(find.text('Found you through My App (@myapp)'), findsOneWidget);
    });

    testWidgets('chat list row and header texts for both sides', (tester) async {
      container = ProviderContainer();
      backend = Backend((cmd, req) async => 'null', const Stream.empty());
      final via = Conversation.fromJson({..._conv(viaAlias: 'myapp', accepted: true), 'via_alias_name': 'My App', 'found_alias': 'shop'});
      final found = Conversation.fromJson({..._conv(accepted: true), 'id': 'c2', 'title': 'Their Shop', 'found_alias': 'shop'});
      final bare = Conversation.fromJson({..._conv(accepted: true), 'id': 'c3', 'title': '@shop', 'found_alias': 'shop'});
      final none = Conversation.fromJson({..._conv(accepted: true), 'id': 'c4'});
      late BuildContext ctx;
      await tester.pumpWidget(_app(Scaffold(
        body: Builder(builder: (c) {
          ctx = c;
          return Column(children: [for (final c in [via, found, bare, none]) ChatListItem(key: ValueKey(c.id), conv: c)]);
        }),
      )));
      await tester.pumpAndSettle();
      Finder tag(String id) => find.descendant(of: find.byKey(ValueKey(id)), matching: find.byKey(const ValueKey('alias-tag')));
      // An accepted chat keeps saying which alias of ours they used; ours wins over theirs.
      expect(tester.widget<Text>(find.descendant(of: tag('c1'), matching: find.byType(Text))).data, 'via @myapp');
      expect(tester.widget<Text>(find.descendant(of: tag('c2'), matching: find.byType(Text))).data, '@shop');
      expect(tag('c3'), findsNothing); // the title already is "@shop"
      expect(tag('c4'), findsNothing);

      expect(aliasHeaderText(ctx, via, full: true), 'Found you through My App (@myapp)');
      expect(aliasHeaderText(ctx, via, full: false), 'via @myapp');
      expect(aliasHeaderText(ctx, found, full: true), '@shop');
      expect(aliasHeaderText(ctx, bare, full: true), isNull);
      expect(aliasHeaderText(ctx, none, full: true), isNull);
    });
  });
}
