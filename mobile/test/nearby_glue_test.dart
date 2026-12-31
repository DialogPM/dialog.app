// Messages over Bluetooth: the glue between the native pipe and the core (state/nearby.dart) and
// the channel wrapper (services/nearby.dart), with a fake radio and a fake core.

import 'dart:async';
import 'dart:convert';

import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/services/nearby.dart';
import 'package:chatapp/state/nearby.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

class FakeRadio implements NearbyRadio {
  final log = <String>[];
  final out = StreamController<NearbyEvent>.broadcast(sync: true);
  String powerNow = 'on';
  bool permission = true;
  bool noLocation = false;
  bool startFails = false;

  /// Sends wait for this when set; an error in it is a failed send.
  Completer<void>? sendGate;
  bool sendFails = false;

  @override
  bool canEnable = true;
  @override
  Stream<NearbyEvent> get events => out.stream;
  @override
  Future<String> power() async {
    log.add('state');
    return powerNow;
  }

  @override
  Future<bool> requestPermission() async {
    log.add('permission');
    if (permission && powerNow == 'unauthorized') powerNow = 'on';
    return permission;
  }

  @override
  Future<bool> requestEnable() async {
    log.add('enable');
    powerNow = 'on';
    return true;
  }

  @override
  Future<void> start({bool advertise = true, bool scan = true}) async {
    log.add('start $advertise $scan');
    if (startFails) throw PlatformException(code: 'x');
  }

  @override
  Future<void> stop() async => log.add('stop');
  @override
  Future<void> connect(String peerId) async => log.add('connect $peerId');
  @override
  Future<void> send(String linkId, Uint8List data) async {
    log.add('send $linkId ${data.join(',')}');
    if (sendFails) throw PlatformException(code: 'closed');
    await sendGate?.future;
  }

  @override
  Future<void> close(String linkId) async => log.add('close $linkId');
  @override
  Future<bool> scanNeedsLocation() async => false;
  @override
  Future<bool> locationOff() async => noLocation;

  List<String> of(String word) => log.where((l) => l.split(' ').first == word).toList();
}

class FakeCore {
  final log = <String>[];
  final events = StreamController<String>.broadcast(sync: true);
  bool enabled = true;
  String visibility = 'contacts';
  bool accepted = true;
  Completer<void>? openGate;
  Completer<void>? dataGate;
  bool dataFails = false;
  bool old = false;

  late final backend = Backend((cmd, raw) async {
    final r = (jsonDecode(raw) as Map?) ?? {};
    if (old) throw Exception('unknown command');
    switch (cmd) {
      case 'get_nearby_settings':
        return jsonEncode({'enabled': enabled, 'visibility': visibility});
      case 'set_nearby_settings':
        enabled = r['enabled'] as bool? ?? enabled;
        visibility = r['visibility'] as String? ?? visibility;
        log.add('set ${jsonEncode(r)}');
        return jsonEncode({'enabled': enabled, 'visibility': visibility});
      case 'get_nearby_peers':
        return '[]';
      case 'nearby_link_opened':
        log.add('opened ${r['link_id']} ${r['outgoing']}');
        await openGate?.future;
        return jsonEncode({'accepted': accepted});
      case 'nearby_link_data':
        log.add('data ${r['link_id']} ${base64Decode(r['data'] as String).join(',')}');
        await dataGate?.future;
        if (dataFails) throw Exception('no');
        return 'null';
      case 'nearby_link_closed':
        log.add('closed ${r['link_id']}');
        return 'null';
    }
    return 'null';
  }, events.stream);

  void emit(String name, Map<String, Object?> payload) => events.add(jsonEncode({'event': name, 'payload': payload}));
  void send(String link, List<int> bytes) => emit('nearby_link_send', {'link_id': link, 'data': base64Encode(bytes)});
  void close(String link, String reason) => emit('nearby_link_close', {'link_id': link, 'reason': reason});
}

Uint8List _b(List<int> l) => Uint8List.fromList(l);

void main() {
  late FakeRadio radio;
  late FakeCore core;
  late NearbyGlue glue;
  late DateTime now;

  Future<void> settle() => Future<void>.delayed(const Duration(milliseconds: 5));

  Future<void> open({bool visible = true}) async {
    glue = NearbyGlue(radio: radio, backend: core.backend, visible: visible, now: () => now);
    glue.session(true);
    await settle();
  }

  setUp(() {
    nearbyState.value = const NearbyState();
    radio = FakeRadio();
    core = FakeCore();
    now = DateTime(2026, 12, 26, 12);
  });
  tearDown(() => glue.dispose());

  void link(String id, {String? peer, bool outgoing = true}) => radio.out.add(NearbyLinkOpen(id, outgoing: outgoing, peerId: peer));
  void found(String peer) => radio.out.add(NearbyFound(peer));

  group('when the radio runs', () {
    test('disabled: never started, nothing asked of the phone', () async {
      core.enabled = false;
      await open();
      glue.visible(false);
      glue.visible(true);
      await settle();
      expect(radio.log, isEmpty);
      expect(nearbyState.value.available, isTrue);
    });

    test('an older core: not offered', () async {
      core.old = true;
      await open();
      expect(nearbyState.value.available, isFalse);
      expect(radio.log, isEmpty);
    });

    test('enabled: starts with the session, stops in the background, starts again', () async {
      await open();
      expect(radio.of('start'), ['start true true']);
      expect(radio.of('permission'), isEmpty);
      link('L1', peer: 'p');
      await settle();
      glue.visible(false);
      await settle();
      expect(radio.of('stop'), hasLength(1));
      expect(core.log.last, 'closed L1');
      expect(glue.running, isFalse);
      glue.visible(true);
      glue.visible(true); // shown and resumed
      await settle();
      expect(radio.of('start'), hasLength(2));
    });

    test('opened in the background: waits to be on screen', () async {
      await open(visible: false);
      expect(radio.log, isEmpty);
      glue.visible(true);
      await settle();
      expect(glue.running, isTrue);
    });

    test('locked or signed out: stops, and shows nobody', () async {
      await open();
      core.emit('nearby_peers', {
        'peers': [{'account_id': 'ana', 'conversation_id': 'c1', 'linked': true, 'active': true}],
      });
      await settle();
      expect(nearbyState.value.peers, hasLength(1));
      glue.session(false);
      await settle();
      expect(radio.of('stop'), hasLength(1));
      expect(nearbyState.value.peers, isEmpty);
      expect(nearbyState.value.available, isFalse);
    });

    test('without the permission it is not started: that would ask for it', () async {
      radio.powerNow = 'unauthorized';
      await open();
      expect(radio.of('start'), isEmpty);
      expect(radio.of('permission'), isEmpty);
      // Allowed in the phone's settings meanwhile.
      radio.powerNow = 'on';
      glue.visible(false);
      glue.visible(true);
      await settle();
      expect(radio.of('start'), hasLength(1));
    });

    test('Bluetooth off: started, and the state says so', () async {
      radio.powerNow = 'off';
      await open();
      expect(glue.running, isTrue);
      expect(nearbyState.value.bluetoothOff, isTrue);
      radio.out.add(const NearbyPower('on'));
      expect(nearbyState.value.bluetoothOff, isFalse);
    });

    test('Location turned back on begins the scan again', () async {
      radio.noLocation = true;
      await open();
      expect(nearbyState.value.locationOff, isTrue);
      radio.noLocation = false;
      glue.visible(true);
      await settle();
      expect(radio.of('start'), ['start true true', 'start true false', 'start true true']);
    });

    test('a failed start is tried again at the next change', () async {
      radio.startFails = true;
      await open();
      expect(glue.running, isFalse);
      radio.startFails = false;
      glue.visible(true);
      await settle();
      expect(glue.running, isTrue);
    });

    test('turned off: the links say goodbye before the radio stops', () async {
      await open();
      link('L1', peer: 'p');
      await settle();
      radio.sendGate = Completer();
      core.send('L1', [9]);
      core.close('L1', 'settings');
      core.enabled = false;
      core.emit('nearby_settings_changed', {'enabled': false, 'visibility': 'contacts'});
      await settle();
      expect(radio.of('stop'), isEmpty);
      radio.sendGate!.complete();
      await Future<void>.delayed(const Duration(milliseconds: 120));
      expect(radio.log.sublist(radio.log.length - 3), ['send L1 9', 'close L1', 'stop']);
    });
  });

  group('turning it on', () {
    test('asks, then starts', () async {
      core.enabled = false;
      radio.powerNow = 'unauthorized';
      await open();
      expect(await glue.turnOn(), NearbyTurnedOn.yes);
      await settle();
      expect(radio.log.first, 'permission');
      expect(radio.of('start'), hasLength(1));
      expect(nearbyState.value.settings.enabled, isTrue);
    });

    test('refused: stays off', () async {
      core.enabled = false;
      radio
        ..powerNow = 'unauthorized'
        ..permission = false;
      await open();
      expect(await glue.turnOn(), NearbyTurnedOn.refused);
      expect(core.log, isEmpty);
      expect(radio.of('start'), isEmpty);
      expect(nearbyState.value.settings.enabled, isFalse);
    });

    test('a phone that cannot', () async {
      core.enabled = false;
      radio.powerNow = 'unsupported';
      await open();
      expect(await glue.turnOn(), NearbyTurnedOn.unsupported);
      expect(core.log, isEmpty);
    });

    test('whom to show ourselves to goes to the core, not to the radio', () async {
      await open();
      await glue.setVisibility(NearbyVisibility.nobody);
      await settle();
      expect(core.log, ['set {"visibility":"nobody"}']);
      expect(nearbyState.value.settings.visibility, NearbyVisibility.nobody);
      expect(radio.of('start'), hasLength(1));
      expect(radio.of('stop'), isEmpty);
    });
  });

  group('links', () {
    test('data waits for the core to take the link, then goes one at a time and in order', () async {
      await open();
      core
        ..openGate = Completer()
        ..dataGate = Completer();
      link('L1', peer: 'p');
      radio.out
        ..add(NearbyData('L1', _b([1])))
        ..add(NearbyData('L1', _b([2])));
      await settle();
      expect(core.log, ['opened L1 true']);
      // The core's first bytes go out while it is being told.
      core.send('L1', [7]);
      await settle();
      expect(radio.of('send'), ['send L1 7']);
      core.openGate!.complete();
      await settle();
      expect(core.log, ['opened L1 true', 'data L1 1']);
      core.dataGate!.complete();
      radio.out.add(NearbyData('L1', _b([3])));
      await settle();
      expect(core.log, ['opened L1 true', 'data L1 1', 'data L1 2', 'data L1 3']);
    });

    test('closed by the other phone: what arrived is still given, then the core is told', () async {
      await open();
      core.dataGate = Completer();
      link('L1', outgoing: false);
      radio.out
        ..add(NearbyData('L1', _b([1])))
        ..add(NearbyData('L1', _b([2])))
        ..add(const NearbyLinkGone('L1', 'disconnected'));
      await settle();
      core.dataGate!.complete();
      await settle();
      expect(core.log, ['opened L1 false', 'data L1 1', 'data L1 2', 'closed L1']);
      expect(radio.of('close'), isEmpty);
    });

    test('not taken: the pipe is closed and nothing reaches the core', () async {
      core.accepted = false;
      await open();
      link('L1', peer: 'p');
      radio.out.add(NearbyData('L1', _b([1])));
      await settle();
      expect(core.log, ['opened L1 true']);
      expect(radio.of('close'), ['close L1']);
      found('p');
      expect(radio.of('connect'), isEmpty);
    });

    test('closed by the core: the last bytes go first', () async {
      await open();
      link('L1', peer: 'p');
      await settle();
      radio.sendGate = Completer();
      core
        ..send('L1', [1])
        ..send('L1', [2])
        ..close('L1', 'bye');
      await settle();
      radio.out.add(NearbyData('L1', _b([5]))); // too late
      await settle();
      expect(radio.of('close'), isEmpty);
      radio.sendGate!.complete();
      await settle();
      expect(radio.log.sublist(radio.log.length - 3), ['send L1 1', 'send L1 2', 'close L1']);
      radio.out.add(const NearbyLinkGone('L1', 'local'));
      await settle();
      expect(core.log, ['opened L1 true']);
    });

    test('closed by the core, and the last bytes never go: closed anyway', () async {
      await open();
      link('L1', peer: 'p');
      await settle();
      radio.sendGate = Completer();
      core
        ..send('L1', [1])
        ..close('L1', 'bye');
      await Future<void>.delayed(kNearbyFlush + const Duration(milliseconds: 100));
      expect(radio.of('close'), ['close L1']);
    });

    test('a failed send closes the link', () async {
      await open();
      link('L1', peer: 'p');
      await settle();
      radio.sendFails = true;
      core.send('L1', [1]);
      await settle();
      expect(radio.of('close'), ['close L1']);
      expect(core.log.last, 'closed L1');
    });

    test('data the core did not take closes the link', () async {
      await open();
      core.dataFails = true;
      link('L1', peer: 'p');
      radio.out
        ..add(NearbyData('L1', _b([1])))
        ..add(NearbyData('L1', _b([2])));
      await settle();
      expect(radio.of('close'), ['close L1']);
      expect(core.log, ['opened L1 true', 'data L1 1', 'closed L1']);
    });

    test('two links do not hold each other up', () async {
      await open();
      core.openGate = Completer();
      link('L1', peer: 'p');
      await settle();
      core.openGate = null;
      link('L2', peer: 'q');
      radio.out.add(NearbyData('L2', _b([1])));
      await settle();
      expect(core.log, ['opened L1 true', 'opened L2 true', 'data L2 1']);
    });
  });

  group('connecting', () {
    test('once per phone, not to one with a link, a few at a time', () async {
      await open();
      found('a');
      found('a');
      expect(radio.of('connect'), ['connect a']);
      link('L1', peer: 'a');
      await settle();
      found('a');
      expect(radio.of('connect'), hasLength(1));
      for (final p in ['b', 'c', 'd', 'e']) {
        found(p);
      }
      expect(radio.of('connect'), hasLength(1 + kNearbyAttempts));
    });

    test('a failed attempt waits, longer each time, and frees its place', () async {
      await open();
      found('a');
      radio.out.add(const NearbyLinkGone('x1', 'timeout', peerId: 'a'));
      found('a');
      expect(radio.of('connect'), hasLength(1));
      now = now.add(const Duration(seconds: 16));
      found('a');
      expect(radio.of('connect'), hasLength(2));
      radio.out.add(const NearbyLinkGone('x2', 'no_service', peerId: 'a'));
      now = now.add(const Duration(seconds: 16));
      found('a');
      expect(radio.of('connect'), hasLength(2));
      now = now.add(const Duration(seconds: 16));
      found('a');
      expect(radio.of('connect'), hasLength(3));
      expect(core.log, isEmpty);
    });

    test('how long, by the reason of the core', () async {
      await open();
      var n = 0;
      Future<Duration> waited(String reason) async {
        final id = 'L${++n}', peer = 'p$n';
        link(id, peer: peer);
        await settle();
        core.close(id, reason);
        await settle();
        final from = now;
        while (true) {
          radio.log.clear();
          found(peer);
          if (radio.of('connect').isNotEmpty) break;
          now = now.add(const Duration(seconds: 5));
        }
        radio.out.add(NearbyLinkGone('y$n', 'stopped', peerId: peer));
        return now.difference(from);
      }

      for (final r in ['stranger', 'protocol', 'contact']) {
        expect(await waited(r), const Duration(minutes: 5), reason: r);
      }
      expect(await waited('duplicate'), const Duration(minutes: 1));
      for (final r in ['timeout', 'silent', 'bye']) {
        expect(await waited(r), const Duration(seconds: 15), reason: r);
      }
      expect(await waited('settings'), Duration.zero);
    });
  });

  test('offline only after a while without the server', () async {
    TestWidgetsFlutterBinding.ensureInitialized();
    await open();
    glue.connection('connecting');
    await settle();
    expect(nearbyState.value.offline, isFalse);
    glue.connection('online');
    await Future<void>.delayed(const Duration(milliseconds: 5100));
    expect(nearbyState.value.offline, isFalse);
    glue.connection('offline');
    await Future<void>.delayed(const Duration(milliseconds: 5100));
    expect(nearbyState.value.offline, isTrue);
    glue.connection('online');
    expect(nearbyState.value.offline, isFalse);
  });

  test('no network: offline at once, until the server is reached again', () async {
    await open();
    glue.connection('online');
    glue.network(false);
    expect(nearbyState.value.offline, isTrue);
    glue.connection('offline'); // the core, told of it
    glue.network(true);
    expect(nearbyState.value.offline, isTrue, reason: 'a network is not the server');
    glue.connection('connecting');
    expect(nearbyState.value.offline, isTrue);
    glue.connection('online');
    expect(nearbyState.value.offline, isFalse);
    // Gone and back before the core said anything: it is still connected.
    glue.network(false);
    glue.network(true);
    expect(nearbyState.value.offline, isFalse);
  });

  test('linked also while the messages go through the server', () {
    glue = NearbyGlue(radio: radio, backend: core.backend);
    NearbyState peer({required bool linked}) => NearbyState(peers: [NearbyPeer(accountId: 'ana', linked: linked, active: false)]);
    Conversation conv(String kind, [String who = 'ana']) => Conversation.fromJson({'id': 'c1', 'kind': kind, 'title': 'Ana', 'peer_account_id': who});
    expect(peer(linked: true).isLinked(conv('direct')), isTrue);
    expect(peer(linked: false).isLinked(conv('direct')), isFalse);
    expect(peer(linked: true).isLinked(conv('direct', 'dan')), isFalse);
    expect(peer(linked: true).isLinked(conv('group')), isFalse);
  });

  test('near only when linked and active, and only a direct chat', () {
    glue = NearbyGlue(radio: radio, backend: core.backend);
    NearbyState peer({bool linked = true, bool active = true}) => NearbyState(peers: [NearbyPeer(accountId: 'ana', linked: linked, active: active)]);
    Conversation conv(String kind) => Conversation.fromJson({'id': 'c1', 'kind': kind, 'title': 'Ana', 'peer_account_id': 'ana'});
    expect(peer().isNear(conv('direct')), isTrue);
    expect(peer(linked: false).isNear(conv('direct')), isFalse);
    expect(peer(active: false).isNear(conv('direct')), isFalse);
    expect(peer().isNear(conv('group')), isFalse);
  });

  test('the channels', () async {
    glue = NearbyGlue(radio: radio, backend: core.backend);
    TestWidgetsFlutterBinding.ensureInitialized();
    final m = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    const channel = MethodChannel('dialog/nearby');
    final calls = <MethodCall>[];
    m.setMockMethodCallHandler(channel, (c) async {
      calls.add(c);
      return switch (c.method) { 'state' => {'supported': true, 'power': 'off'}, 'requestPermission' => true, _ => null };
    });
    m.setMockStreamHandler(
      const EventChannel('dialog/nearby/events'),
      MockStreamHandler.inline(onListen: (_, sink) {
        sink
          ..success({'type': 'power', 'power': 'on'})
          ..success({'type': 'new kind'})
          ..success({'type': 'found', 'peerId': 'a', 'rssi': -50})
          ..success({'type': 'link', 'linkId': '1', 'role': 'peripheral', 'mtu': 100})
          ..success({'type': 'data', 'linkId': '1', 'data': _b([1, 2])})
          ..success({'type': 'closed', 'linkId': '1', 'reason': 'timeout', 'peerId': 'a'})
          ..endOfStream();
      }),
    );
    final real = NearbyRadio();
    expect(await real.power(), 'off');
    expect(await real.requestPermission(), isTrue);
    await real.start();
    await real.send('1', _b([3]));
    expect(calls[2].arguments, {'advertise': true, 'scan': true});
    expect(calls[3].arguments, {'linkId': '1', 'data': [3]});
    final events = await real.events.toList();
    expect(events.map((e) => e.runtimeType), [NearbyPower, NearbyFound, NearbyLinkOpen, NearbyData, NearbyLinkGone]);
    expect((events[2] as NearbyLinkOpen).outgoing, isFalse);
    expect((events[3] as NearbyData).data, [1, 2]);
    expect((events[4] as NearbyLinkGone).peerId, 'a');
    m.setMockMethodCallHandler(channel, null);
  });
}
