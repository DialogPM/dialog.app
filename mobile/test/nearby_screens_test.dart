// Messages over Bluetooth on the screens (features/nearby): the chat list, a conversation, the
// mark next to a message's time and the sheet with the options.

import 'dart:convert';
import 'dart:io';
import 'dart:ui' as ui;

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/features/chats/chat_list.dart';
import 'package:chatapp/features/conversation/conversation_page.dart';
import 'package:chatapp/features/conversation/message_list.dart';
import 'package:chatapp/features/nearby/nearby_widgets.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/services/nearby.dart';
import 'package:chatapp/state/nearby.dart';
import 'package:chatapp/state/store.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';
import 'package:chatapp/widgets/ui.dart';
import 'package:flutter/material.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:intl/date_symbol_data_local.dart';

class _Radio extends NearbyRadio {
  String powerNow = 'on';
  bool permission = true;
  bool enable = true;
  final log = <String>[];

  @override
  bool get canEnable => enable;
  @override
  Stream<NearbyEvent> get events => const Stream.empty();
  @override
  Future<String> power() async => powerNow;
  @override
  Future<bool> requestPermission() async {
    log.add('permission');
    if (permission) powerNow = 'on';
    return permission;
  }

  @override
  Future<bool> requestEnable() async {
    log.add('enable');
    powerNow = 'on';
    return true;
  }

  @override
  Future<void> start({bool advertise = true, bool scan = true}) async {}
  @override
  Future<void> stop() async {}
  @override
  Future<bool> locationOff() async => false;
}

final _today = DateTime.now();
int _at(int h, int m) => DateTime(_today.year, _today.month, _today.day, h, m).millisecondsSinceEpoch;

Json _last(String text, int at, {bool out = false}) =>
    {'id': 'l$at', 'kind': 'text', 'text': text, 'outgoing': out, 'status': 'delivered', 'sent_at': at, 'deleted': false};

Json _conv(String id, String title, {String kind = 'direct', int at = 1, Json? last, int timer = 0, int unread = 0}) => {
      'id': id, 'kind': kind, 'title': title, 'peer_account_id': kind == 'direct' ? 'acc-$id' : null, 'is_admin': false, 'left': false,
      'unread_count': unread, 'archived': false, 'pinned': false, 'disappearing_seconds': timer, 'blocked': false, 'updated_at': at, 'last_message': last ?? _last('…', at),
      'member_count': kind == 'direct' ? null : 5,
    };

Json _msg(String id, String text, int at, {bool out = false, bool nearby = false}) => {
      'id': id, 'conversation_id': 'c1', 'sender_account_id': out ? 'me' : 'acc-c1', 'sender_name': out ? 'Me' : 'Elena', 'outgoing': out, 'kind': 'text',
      'text': text, 'status': 'delivered', 'sent_at': at, 'received_at': at, 'deleted': false, 'forwarded': false, 'nearby': nearby,
    };

NearbyPeer _peer(String conv, {bool active = true}) => NearbyPeer(accountId: 'acc-$conv', conversationId: conv, linked: true, active: active);

void main() {
  late _Radio radio;
  late List<Json> messages;
  late bool enabled;
  late List<Json> convs;

  void show({bool on = true, bool offline = true, String power = 'on', List<String> near = const [], NearbyVisibility who = NearbyVisibility.contacts}) {
    enabled = on;
    nearbyState.value = NearbyState(
      available: true,
      settings: NearbySettings(enabled: on, visibility: who),
      power: power,
      offline: offline,
      peers: [for (final c in near) _peer(c)],
    );
    store.set((d) => d.copyWith(
          connection: offline ? 'offline' : 'online',
          conversations: {for (final c in convs) c['id'] as String: Conversation.fromJson(c)},
        ));
  }

  setUp(() {
    messages = [];
    enabled = false;
    convs = [_conv('c1', 'Elena', at: 5, timer: 3600), _conv('c2', 'Andrei', at: 4), _conv('c3', 'Maria', at: 3), _conv('g1', 'Trail', kind: 'group', at: 2)];
    container = ProviderContainer();
    var visibility = 'contacts';
    backend = Backend((cmd, raw) async {
      final r = (jsonDecode(raw) as Map?) ?? {};
      switch (cmd) {
        case 'set_nearby_settings':
          enabled = r['enabled'] as bool? ?? enabled;
          visibility = r['visibility'] as String? ?? visibility;
          return jsonEncode({'enabled': enabled, 'visibility': visibility});
        case 'get_nearby_settings':
          return jsonEncode({'enabled': enabled, 'visibility': visibility});
        case 'get_nearby_peers':
          return '[]';
        case 'get_messages':
          return jsonEncode(messages);
      }
      return 'null';
    }, const Stream.empty());
    radio = _Radio();
    nearby = NearbyGlue(radio: radio, backend: backend);
  });
  tearDown(() {
    nearby?.dispose();
    nearby = null;
    nearbyState.value = const NearbyState();
  });

  Widget app(Widget child, {String lang = 'en', bool dark = false}) => UncontrolledProviderScope(
        container: container,
        child: MaterialApp(
          debugShowCheckedModeBanner: false,
          theme: buildTheme(ChatTokens.build(Direction.a, dark: dark)),
          builder: (context, w) => L10n(lang: lang, child: w!),
          home: child,
        ),
      );
  Widget list() => app(const Scaffold(body: SafeArea(child: ChatsPane())));

  group('chat list', () {
    testWidgets('nearby chats first, the others out of range', (tester) async {
      show(near: ['c2', 'c1']);
      await tester.pumpWidget(list());
      expect(find.text('Nearby mode · no internet'), findsOneWidget);
      expect(find.text('NEARBY · 2'), findsOneWidget);
      expect(find.text('Only people who know me'), findsOneWidget);
      expect(find.byType(NearbyMark), findsNWidgets(2));
      double y(Finder f) => tester.getCenter(f).dy;
      final order = [find.text('NEARBY · 2'), find.text('Elena'), find.text('Andrei'), find.text('OUT OF RANGE'), find.text('Maria'), find.text('Trail')].map(y).toList();
      expect(order, [...order]..sort());

      await tester.tap(find.byKey(const ValueKey('nearby-visibility')));
      await tester.pumpAndSettle();
      expect(find.byType(NearbySheet), findsOneWidget);
    });

    testWidgets('nobody nearby, or a link that does not carry messages yet: no sections', (tester) async {
      show();
      nearbyState.value = nearbyState.value.copyWith(peers: const [NearbyPeer(accountId: 'acc-c1', conversationId: 'c1', linked: false, active: true)]);
      await tester.pumpWidget(list());
      expect(find.byKey(const ValueKey('nearby-notice')), findsOneWidget);
      expect(find.byType(NearbyLabel), findsNothing);
      expect(find.text('OUT OF RANGE'), findsNothing);
      expect(find.byType(NearbyMark), findsNothing);
      nearbyState.value = nearbyState.value.copyWith(peers: [_peer('c1')]);
      await tester.pump();
      expect(find.text('NEARBY · 1'), findsOneWidget);
    });

    testWidgets('online, or turned off: no sections, only the mark of a linked contact', (tester) async {
      show(offline: false);
      nearbyState.value = nearbyState.value.copyWith(peers: [_peer('c3', active: false)]);
      await tester.pumpWidget(list());
      expect(find.byKey(const ValueKey('nearby-notice')), findsNothing);
      expect(find.byType(NearbyLabel), findsNothing);
      expect(find.text('OUT OF RANGE'), findsNothing);
      final marked = find.ancestor(of: find.byType(NearbyMark), matching: find.byType(ChatListItem));
      expect(tester.widget<ChatListItem>(marked).conv.id, 'c3');
      // In its usual place, not on top.
      expect(tester.getCenter(find.text('Maria')).dy, greaterThan(tester.getCenter(find.text('Andrei')).dy));
      nearbyState.value = nearbyState.value.copyWith(peers: const [NearbyPeer(accountId: 'acc-c3', conversationId: 'c3', linked: false, active: false)]);
      await tester.pump();
      expect(find.byType(NearbyMark), findsNothing);
      show(on: false);
      await tester.pump();
      expect(find.byKey(const ValueKey('nearby-notice')), findsNothing);
    });

    testWidgets('Bluetooth off: the system is asked to turn it on', (tester) async {
      show(power: 'off');
      radio.powerNow = 'off';
      await tester.pumpWidget(list());
      expect(find.text('No internet · Bluetooth off'), findsOneWidget);
      expect(find.text('Details'), findsNothing);
      await tester.tap(find.text('Turn on Bluetooth'));
      await tester.pump();
      expect(radio.log, ['enable']);
    });

    testWidgets('Bluetooth off where only the user can turn it on: where to do it', (tester) async {
      show(power: 'off');
      radio.enable = false;
      await tester.pumpWidget(list());
      await tester.tap(find.text('Turn on Bluetooth'));
      await tester.pumpAndSettle();
      expect(find.textContaining('Control Center'), findsOneWidget);
      expect(radio.log, isEmpty);
    });

    testWidgets('not allowed: the permission is asked', (tester) async {
      show(power: 'unauthorized');
      await tester.pumpWidget(list());
      await tester.tap(find.text('Turn on Bluetooth'));
      await tester.pump();
      expect(radio.log, ['permission']);
    });
  });

  group('conversation', () {
    testWidgets('over Bluetooth: status, strip, no calls, placeholder, attachments wait', (tester) async {
      convs[0]['disappearing_seconds'] = 0;
      show(near: ['c1']);
      store.set((d) => d.copyWith(convMessages: {'c1': const ConvMessages(loaded: true, hasMore: false)}));
      await tester.pumpWidget(app(const ConversationPage(conversationId: 'c1')));
      await tester.pump();
      expect(find.byKey(const ValueKey('header-nearby')), findsOneWidget);
      expect(find.byType(NearbyStrip), findsOneWidget);
      expect(find.text('Message over Bluetooth'), findsOneWidget);
      for (final k in ['header-video', 'header-call']) {
        final b = tester.widget<IconBtn>(find.byKey(ValueKey(k)));
        expect(b.onPressed, isNull);
        expect(b.tooltip, 'Calls need the internet');
      }
      await tester.tap(find.byTooltip('Attach'));
      await tester.pumpAndSettle();
      expect(find.textContaining('are sent when the internet returns'), findsOneWidget);
      await tester.tap(find.byTooltip('Attach'));
      await tester.pumpAndSettle();
      expect(find.textContaining('are sent when the internet returns'), findsNothing);

      // Out of range again: as always.
      nearbyState.value = nearbyState.value.copyWith(peers: const []);
      await tester.pump();
      expect(find.byType(NearbyStrip), findsNothing);
      expect(find.byKey(const ValueKey('header-sub')), findsOneWidget);
      expect(tester.widget<IconBtn>(find.byKey(const ValueKey('header-call'))).onPressed, isNotNull);
    });

    testWidgets('linked with internet: only the mark, everything else as always', (tester) async {
      convs[0]['disappearing_seconds'] = 0;
      show(offline: false);
      nearbyState.value = nearbyState.value.copyWith(peers: [_peer('c1', active: false)]);
      store.set((d) => d.copyWith(convMessages: {'c1': const ConvMessages(loaded: true, hasMore: false)}));
      await tester.pumpWidget(app(const ConversationPage(conversationId: 'c1')));
      await tester.pump();
      expect(find.byType(NearbyMark), findsOneWidget);
      expect(find.byType(NearbyStrip), findsNothing);
      expect(find.byKey(const ValueKey('header-sub')), findsOneWidget);
      expect(tester.widget<IconBtn>(find.byKey(const ValueKey('header-call'))).onPressed, isNotNull);
      nearbyState.value = nearbyState.value.copyWith(peers: const []);
      await tester.pump();
      expect(find.byType(NearbyMark), findsNothing);
    });

    testWidgets('the mark by the time of each message, and the note where they begin', (tester) async {
      messages = [
        _msg('m1', 'before', _at(0, 1)),
        _msg('m2', 'first', _at(0, 2), nearby: true),
        _msg('m3', 'second', _at(0, 3), out: true, nearby: true),
        _msg('m4', 'after', _at(0, 4)),
      ];
      show(offline: false);
      container.read(storeProvider.notifier).set((d) => d.copyWith(
            messages: {for (final m in messages) m['id'] as String: Message.fromJson(m)},
            convMessages: {'c1': ConvMessages(ids: [for (final m in messages) m['id'] as String], loaded: true, hasMore: false)},
          ));
      await tester.pumpWidget(app(const Scaffold(body: MessageList(conversationId: 'c1', group: false))));
      await tester.pump();
      expect(find.bySemanticsLabel(RegExp('Bluetooth')), findsWidgets);
      expect(find.byWidgetPredicate((w) => w is Semantics && w.properties.label == 'Bluetooth'), findsNWidgets(2));
      expect(find.byWidgetPredicate((w) => w is SysNote && w.icon == 'bluetooth'), findsOneWidget);
    });
  });

  group('sheet', () {
    Future<void> sheet(WidgetTester tester) => tester.pumpWidget(app(const Scaffold(body: SingleChildScrollView(child: NearbySheet()))));
    bool on(WidgetTester tester) => tester.widget<ToggleRow>(find.byKey(const ValueKey('nearby-switch'))).on;

    testWidgets('permission refused: the switch goes back and says why', (tester) async {
      show(on: false, power: 'unauthorized');
      radio
        ..permission = false
        ..powerNow = 'unauthorized';
      await sheet(tester);
      expect(on(tester), isFalse);
      await tester.tap(find.text('Messages over Bluetooth'));
      await tester.pumpAndSettle();
      expect(radio.log, ['permission']);
      expect(on(tester), isFalse);
      expect(enabled, isFalse);
      expect(find.byKey(const ValueKey('nearby-problem')), findsOneWidget);
    });

    testWidgets('on, whom to show ourselves to, off', (tester) async {
      tester.view.physicalSize = const Size(800, 1800);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      show(on: false);
      nearby!.session(true);
      await tester.pump();
      await sheet(tester);
      // Nothing to choose while it is off.
      await tester.tap(find.text('Nobody'));
      await tester.pumpAndSettle();
      expect(nearbyState.value.settings.visibility, NearbyVisibility.contacts);
      await tester.tap(find.text('Messages over Bluetooth'));
      await tester.pumpAndSettle();
      expect(on(tester), isTrue);
      expect(enabled, isTrue);
      await tester.tap(find.text('Nobody'));
      await tester.pumpAndSettle();
      expect(nearbyState.value.settings.visibility, NearbyVisibility.nobody);
      await tester.tap(find.text('Messages over Bluetooth'));
      await tester.pumpAndSettle();
      expect(enabled, isFalse);
      expect(on(tester), isFalse);
    });

    testWidgets('the card in Settings opens it; absent where the core does not know it', (tester) async {
      show();
      await tester.pumpWidget(app(const Scaffold(body: NearbyCard())));
      expect(find.textContaining('Only people who know me'), findsOneWidget);
      await tester.tap(find.text('Messages over Bluetooth'));
      await tester.pumpAndSettle();
      expect(find.byType(NearbySheet), findsOneWidget);
      nearbyState.value = const NearbyState();
      await tester.pump();
      expect(find.byType(ListRow), findsNothing);
    });
  });

  // Pictures with the app's fonts, light and dark side by side, for looking at them: written
  // only when NEARBY_PNG_DIR names a folder.
  final out = Platform.environment['NEARBY_PNG_DIR'];
  testWidgets('pictures', (tester) async {
    await initializeDateFormatting('ro');
    await tester.runAsync(() async {
      for (final (family, file) in [('PlusJakartaSans', 'assets/fonts/PlusJakartaSans.ttf'), ('JetBrainsMono', 'assets/fonts/JetBrainsMono.ttf')]) {
        final bytes = File(file).readAsBytesSync();
        await (FontLoader(family)..addFont(Future.value(ByteData.view(bytes.buffer)))).load();
      }
    });
    const size = Size(390, 844);
    tester.view.physicalSize = size * 2;
    tester.view.devicePixelRatio = 2;
    addTearDown(tester.view.reset);
    convs = [
      _conv('c1', 'Elena Munteanu', at: 5, last: _last('Sunt la barieră, te văd', _at(0, 42))),
      _conv('c2', 'Andrei Rusu', at: 4, timer: 86400, last: _last('Ne vedem la intrare', _at(0, 40), out: true)),
      _conv('g1', 'Traseu Ceahlău', kind: 'group', at: 3, last: _last('Plecăm la 9', _at(0, 20))),
      _conv('c3', 'Maria Pop', at: 2, unread: 2, last: _last('Mi-ai trimis pozele?', _at(0, 5))),
    ];
    messages = [
      _msg('m1', 'Ajungem în zece minute', _at(0, 10)),
      _msg('m2', 'Nu mai am semnal, tu?', _at(0, 40), nearby: true),
      _msg('m3', 'Nici eu, dar merge prin Bluetooth', _at(0, 41), out: true, nearby: true),
      _msg('m4', 'Sunt la barieră, te văd', _at(0, 42), nearby: true),
    ];
    Future<void> picture(String name, Widget Function() screen, {Future<void> Function()? then}) async {
      final images = <ui.Image>[];
      for (final dark in [false, true]) {
        final boundary = GlobalKey();
        await tester.pumpWidget(RepaintBoundary(key: boundary, child: app(screen(), lang: 'ro', dark: dark)));
        await tester.pump();
        await then?.call();
        await tester.pump(const Duration(milliseconds: 600));
        final ro = boundary.currentContext!.findRenderObject()! as RenderRepaintBoundary;
        await tester.runAsync(() async => images.add(await ro.toImage(pixelRatio: 2)));
        await tester.pumpWidget(const SizedBox());
      }
      await tester.runAsync(() async {
        final rec = ui.PictureRecorder();
        final c = Canvas(rec);
        c.drawImage(images[0], Offset.zero, Paint());
        c.drawImage(images[1], Offset(size.width * 2, 0), Paint());
        final img = await rec.endRecording().toImage((size.width * 4).toInt(), (size.height * 2).toInt());
        File('$out/$name.png').writeAsBytesSync((await img.toByteData(format: ui.ImageByteFormat.png))!.buffer.asUint8List());
      });
    }

    show(near: ['c1', 'c2']);
    store.set((d) => d.copyWith(
          messages: {for (final m in messages) m['id'] as String: Message.fromJson(m)},
          convMessages: {'c1': ConvMessages(ids: [for (final m in messages) m['id'] as String], loaded: true, hasMore: false)},
        ));
    await picture('nearby-list', () => const Scaffold(body: SafeArea(child: ChatsPane())));
    await picture('nearby-chat', () => const ConversationPage(conversationId: 'c1'));
    await picture('nearby-sheet', () => const Scaffold(body: SafeArea(child: ChatsPane())), then: () async {
      await tester.tap(find.byKey(const ValueKey('nearby-visibility')));
      await tester.pumpAndSettle();
    });
  }, skip: out == null);
}
