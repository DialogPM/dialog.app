// "Why am I not getting messages?": what the phone answers (services/delivery_check.dart), the
// findings made of it (state/delivery_findings.dart) and the page that lists them.

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/features/settings/delivery_page.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/l10n/strings.g.dart';
import 'package:chatapp/services/delivery_check.dart';
import 'package:chatapp/state/delivery_findings.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

const _goodAndroid = DeliverySystem(
  notifications: true,
  messagesChannel: ChannelState.ok,
  callsChannel: ChannelState.ok,
  batteryExempt: true,
  backgroundRestricted: false,
  dataSaver: false,
  fullScreen: true,
  doNotDisturb: false,
);
const _goodApp = DeliveryApp(connection: 'online');

DeliveryFinding? _of(List<DeliveryFinding> l, String title) => l.where((f) => f.title == title).firstOrNull;

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  test('a phone with nothing in the way has only fine checks', () {
    final l = deliveryFindings(_goodAndroid, _goodApp);
    expect(l.map((f) => f.status).toSet(), {DeliveryStatus.ok});
    expect(l.every((f) => f.action == null), isTrue);
  });

  test('what the phone cannot tell is not listed', () {
    final titles = deliveryFindings(const DeliverySystem(), _goodApp).map((f) => f.title);
    expect(titles, isNot(contains('settings.notifications.title')));
    expect(titles, isNot(contains('mobile.battery.row')));
    expect(titles, isNot(contains('mobile.delivery.refresh')));
    // What the app itself knows is.
    expect(titles, containsAll(['mobile.delivery.connection', 'mobile.push', 'dnd.title', 'notifProfiles.title']));
  });

  test('each bad setting is a problem with its button, problems first', () {
    final l = deliveryFindings(
      const DeliverySystem(
        notifications: true,
        messagesChannel: ChannelState.silent,
        callsChannel: ChannelState.off,
        batteryExempt: false,
        backgroundRestricted: true,
        dataSaver: true,
        fullScreen: false,
        doNotDisturb: true,
        vendor: 'Acme',
      ),
      const DeliveryApp(connection: 'offline', push: DeliveryPush.unregistered, showNotifications: false, dnd: true, profile: 'Work', mutedChats: 2),
    );
    (DeliveryStatus, String, DeliveryAction?) at(String title) {
      final f = _of(l, title)!;
      return (f.status, f.text, f.action);
    }

    const bad = DeliveryStatus.problem;
    expect(at('mobile.delivery.connection'), (bad, 'connection.offline', null));
    expect(at('mobile.delivery.messages'), (bad, 'mobile.delivery.channelSilent', DeliveryAction.messagesChannel));
    expect(at('call.incomingTitle'), (bad, 'mobile.delivery.channelOff', DeliveryAction.callsChannel));
    expect(at('mobile.battery.row'), (bad, 'mobile.battery.limited', DeliveryAction.battery));
    expect(at('mobile.delivery.background'), (bad, 'mobile.delivery.backgroundOff', DeliveryAction.appInfo));
    expect(at('mobile.delivery.dataSaver'), (bad, 'mobile.delivery.dataSaverOn', DeliveryAction.dataSaver));
    expect(at('mobile.autoAnswer.fullScreenTitle'), (bad, 'mobile.delivery.fullScreenOff', DeliveryAction.fullScreen));
    expect(at('mobile.delivery.phoneDnd'), (bad, 'mobile.delivery.phoneDndOn', DeliveryAction.doNotDisturb));
    expect(at('mobile.push'), (bad, 'mobile.delivery.tokenMissing', null));
    expect(at('mobile.notifications'), (bad, 'mobile.notificationsHint', DeliveryAction.showNotifications));
    expect(at('dnd.title'), (bad, 'dnd.hint', DeliveryAction.appDndOff));
    expect(at('notifProfiles.title'), (bad, 'mobile.delivery.profileOn', DeliveryAction.profileOff));
    expect(_of(l, 'notifProfiles.title')!.args, {'name': 'Work'});
    // Muted chats are a choice and the maker's settings cannot be read: notes, not problems.
    expect(at('mobile.delivery.muted').$1, DeliveryStatus.note);
    expect(at('mobile.delivery.vendor'), (DeliveryStatus.note, 'mobile.delivery.vendorText', DeliveryAction.vendor));
    final order = l.map((f) => f.status.index).toList();
    expect(order, [...order]..sort());
  });

  test('iPhone: its own settings; the kinds of notifications say nothing while all are blocked', () {
    var l = deliveryFindings(const DeliverySystem(notifications: true, style: false, backgroundRefresh: false, lowPower: true), _goodApp);
    expect(_of(l, 'mobile.delivery.style')!.action, DeliveryAction.notifications);
    expect(_of(l, 'mobile.delivery.refresh')!.status, DeliveryStatus.problem);
    expect((_of(l, 'mobile.delivery.lowPower')!.status, _of(l, 'mobile.delivery.lowPower')!.action), (DeliveryStatus.note, null));
    l = deliveryFindings(const DeliverySystem(notifications: false, messagesChannel: ChannelState.off, style: false), _goodApp);
    expect(_of(l, 'settings.notifications.title')!.status, DeliveryStatus.problem);
    expect(_of(l, 'mobile.delivery.messages'), isNull);
    expect(_of(l, 'mobile.delivery.style'), isNull);
  });

  test('connecting and a phone without Google services are notes', () {
    final l = deliveryFindings(_goodAndroid, const DeliveryApp(connection: 'connecting', push: DeliveryPush.noGoogle));
    expect(_of(l, 'mobile.delivery.connection')!.status, DeliveryStatus.note);
    expect((_of(l, 'mobile.push')!.status, _of(l, 'mobile.push')!.text), (DeliveryStatus.note, 'mobile.pushNoGoogle'));
  });

  test('the answers of the native side are read, anything odd is unknown', () async {
    const channel = MethodChannel('dialog/delivery-test');
    final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
    messenger.setMockMethodCallHandler(channel, (call) async {
      expect(call.method, 'read');
      return {'notifications': false, 'messagesChannel': 'silent', 'callsChannel': 'loud', 'dataSaver': 1, 'vendor': ''};
    });
    final s = await DeliveryCheck.read(channel: channel);
    expect((s.notifications, s.messagesChannel, s.callsChannel, s.dataSaver, s.vendor), (false, ChannelState.silent, null, null, null));
    messenger.setMockMethodCallHandler(channel, (_) async => throw PlatformException(code: 'x'));
    expect((await DeliveryCheck.read(channel: channel)).notifications, isNull);
  });

  test('every text of a finding exists', () {
    final l = [
      ...deliveryFindings(_goodAndroid, _goodApp),
      ...deliveryFindings(
        const DeliverySystem(
          notifications: false, batteryExempt: false, backgroundRestricted: true, dataSaver: true, fullScreen: false, doNotDisturb: true, //
          vendor: 'Acme', backgroundRefresh: false, lowPower: true,
        ),
        const DeliveryApp(connection: 'offline', push: DeliveryPush.unavailable, showNotifications: false, dnd: true, profile: 'x', mutedChats: 1),
      ),
      ...deliveryFindings(const DeliverySystem(notifications: true, style: false, messagesChannel: ChannelState.off, callsChannel: ChannelState.silent), _goodApp),
    ];
    for (final f in l) {
      expect(kStrings['en'], contains(f.title));
      expect(kStrings['en'], contains(f.text));
    }
  });

  testWidgets('the page lists the checks and reads them again on coming back', (tester) async {
    tester.view.physicalSize = const Size(1200, 6000);
    addTearDown(tester.view.reset);
    container = ProviderContainer();
    var reads = 0;
    await tester.pumpWidget(UncontrolledProviderScope(
      container: container,
      child: MaterialApp(
        theme: buildTheme(ChatTokens.build(Direction.a, dark: false)),
        home: L10n(
          lang: 'en',
          child: DeliveryPage(read: () async => DeliverySystem(notifications: true, batteryExempt: true, dataSaver: reads++ == 0)),
        ),
      ),
    ));
    await tester.pumpAndSettle();
    const on = 'On: with mobile data, $kBrandName gets nothing in the background.';
    expect(find.text(on), findsOneWidget);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pumpAndSettle();
    expect(reads, 2);
    expect(find.text(on), findsNothing);
    expect(find.text('Data Saver'), findsOneWidget);
  });
}
