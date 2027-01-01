// The order of things while a call rings (state/calls.dart, state/call_setup.dart): what the
// caller sends before the answer, and what the side that is called does and does not do. The
// WebRTC plugin and the core are stand-ins that write down what they are asked.

import 'dart:async';
import 'dart:convert';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/call_rules.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/state/call_settings.dart';
import 'package:chatapp/state/calls.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

const _fp = 'sha-256 4A:AD:B9:B1:3F:82:18:3B:54:02:12:DF:3E:5D:49:6B:19:E5:7C:AB:3D:B4:0A:3E:4E:A9:66:9F:12:E5:8A:01';

String _sdp(String setup) => [
      'v=0', 'o=- 4611731400430051336 2 IN IP4 127.0.0.1', 's=-', 't=0 0', 'a=group:BUNDLE 0',
      'm=audio 9 UDP/TLS/RTP/SAVPF 111', 'c=IN IP4 0.0.0.0', 'a=ice-ufrag:Kq3N', 'a=ice-pwd:1kJ1iCZ0Wmm0bVjgnvGgZXdr',
      'a=ice-options:trickle', 'a=fingerprint:$_fp', 'a=setup:$setup', 'a=mid:0', 'a=sendrecv', 'a=rtcp-mux', 'a=rtpmap:111 opus/48000/2', '',
    ].join('\r\n');

Map<String, Object> _candidate(int n) =>
    {'candidate': 'candidate:$n 1 udp 2122260223 192.0.2.$n 5000$n typ host generation 0 ufrag Kq3N network-id 1', 'sdpMid': '0', 'sdpMLineIndex': 0};

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
  // Everything asked of the plugin and the core, in order.
  final log = <String>[];
  final signals = <Map<String, dynamic>>[];
  Map<dynamic, dynamic>? configuration;
  var turn = true;
  var made = 0;

  Future<void> settle([int ms = 200]) => Future<void>.delayed(Duration(milliseconds: ms));
  Iterable<Map<String, dynamic>> sent(String kind) => signals.where((s) => s['kind'] == kind);

  /// Our side found a candidate.
  Future<void> found(int n) => messenger.handlePlatformMessage(
        'FlutterWebRTC/peerConnectionEventpc$made',
        const StandardMethodCodec().encodeSuccessEnvelope({'event': 'onCandidate', 'candidate': _candidate(n)}),
        (_) {},
      );

  void peer({required bool accepted}) {
    container = ProviderContainer();
    store.set((s) => s.copyWith(conversations: {
          'c': Conversation.fromJson({'id': 'c', 'kind': 'direct', 'title': 'Ana', 'peer_account_id': 'ana', 'accepted': accepted}),
        }));
  }

  Future<void> ring() async {
    await handleCallSignal(CallSignalEvent(
        accountId: 'ana', deviceId: 3, conversationId: 'c', callId: 'call-1', kind: 'offer', data: {'sdp': _sdp('actpass'), 'video': false}, fromMe: false));
    await handleCallSignal(CallSignalEvent(
        accountId: 'ana', deviceId: 3, conversationId: 'c', callId: 'call-1', kind: 'ice', data: {'candidates': [_candidate(9)]}, fromMe: false));
    await settle();
  }

  Future<void> hangup() async {
    final id = callState.value?.callId;
    if (id != null) {
      await handleCallSignal(CallSignalEvent(accountId: 'ana', deviceId: 3, conversationId: 'c', callId: id, kind: 'hangup', data: const {'reason': 'x'}, fromMe: false));
    }
    await settle(600);
  }

  setUp(() {
    log.clear();
    signals.clear();
    configuration = null;
    turn = true;
    applyCallSettings(CallSettings.defaults);
    peer(accepted: true);
    backend = Backend((cmd, req) async {
      final j = jsonDecode(req);
      final r = j is Map<String, dynamic> ? (j['req'] ?? j) as Map<String, dynamic> : const <String, dynamic>{};
      switch (cmd) {
        case 'call_signal':
          signals.add(r);
          log.add('signal ${r['kind']}');
        case 'get_ice_servers' || 'prepare_ice_servers':
          log.add(cmd);
          return jsonEncode({
            'ice_servers': [
              {'urls': [if (turn) 'turn:t.example' else 'stun:t.example'], 'username': 'u', 'credential': 'c'},
            ],
            'ttl': 3600,
          });
      }
      return 'null';
    }, const Stream.empty());
    messenger.setMockMethodCallHandler(const MethodChannel('FlutterWebRTC.Method'), (c) async {
      if (c.method != 'initialize') log.add(c.method);
      final args = c.arguments;
      switch (c.method) {
        case 'createPeerConnection':
          configuration = (args as Map)['configuration'] as Map;
          made++;
          messenger.setMockMethodCallHandler(MethodChannel('FlutterWebRTC/peerConnectionEventpc$made'), (_) async => null);
          return {'peerConnectionId': 'pc$made'};
        case 'getUserMedia':
          return {
            'streamId': 's',
            'audioTracks': [{'id': 'a', 'label': 'a', 'kind': 'audio', 'enabled': true, 'settings': <String, Object>{}}],
            'videoTracks': <Object>[],
          };
        case 'addTrack':
          return {
            'senderId': 'x', 'ownsTrack': false, 'track': <String, Object>{},
            'rtpParameters': {'transactionId': 't', 'rtcp': {'cname': '', 'reducedSize': false}, 'headerExtensions': <Object>[], 'encodings': <Object>[], 'codecs': <Object>[]},
          };
        case 'createOffer':
          return {'type': 'offer', 'sdp': _sdp('actpass')};
        case 'createAnswer':
          return {'type': 'answer', 'sdp': _sdp('active')};
        case 'getTransceivers':
          return {'transceivers': <Object>[]};
        case 'getSenders':
          return {'senders': <Object>[]};
        case 'getRtpReceiverCapabilities':
          return {'codecs': <Object>[], 'headerExtensions': <Object>[], 'fecMechanisms': <Object>[]};
      }
      return null;
    });
  });

  tearDown(hangup);

  group('the side that is called', () {
    test('opens the connection while it rings, and shows and tells nothing', () async {
      await ring();
      expect(callState.value?.phase, CallPhase.incoming);
      expect(log.where((l) => l != 'signal ringing'), ['prepare_ice_servers', 'createPeerConnection']);
      expect(configuration!['iceCandidatePoolSize'], 1);
      expect(configuration!['iceTransportPolicy'], 'all');
    });

    test('answers with that connection, and only then takes the offer and the candidates', () async {
      await ring();
      log.clear();
      await acceptCall();
      await settle();
      expect(log, isNot(contains('createPeerConnection')));
      int at(String what) => log.indexOf(what);
      expect(at('getUserMedia'), greaterThanOrEqualTo(0));
      expect(at('addTrack'), greaterThan(at('getUserMedia')));
      expect(at('setRemoteDescription'), greaterThan(at('addTrack')));
      expect(at('signal answer'), greaterThan(at('setLocalDescription')));
      expect(at('addCandidate'), greaterThan(at('signal answer')));
      expect(sent('answer').single['target_device'], 3);
      await found(1);
      await settle();
      expect(sent('ice').single['target_device'], 3);
    });

    test('closes it when the call is declined, or taken by another of our devices', () async {
      await ring();
      await declineCall();
      await settle(600);
      expect(log, contains('peerConnectionClose'));
      log.clear();
      await ring();
      await handleCallSignal(const CallSignalEvent(accountId: 'me', deviceId: 5, callId: 'call-1', kind: 'hangup', data: {'reason': 'answered_elsewhere'}, fromMe: true));
      expect(callState.value, isNull);
      await settle(600);
      expect(log, contains('peerConnectionClose'));
    });

    test('without the list of servers it does all of it when answered', () async {
      final whole = backend;
      backend = Backend((cmd, req) async => cmd == 'prepare_ice_servers' ? throw StateError('offline') : await whole.call(cmd, jsonDecode(req)).then(jsonEncode), const Stream.empty());
      await ring();
      expect(log, isNot(contains('createPeerConnection')));
      await acceptCall();
      expect(log, contains('createPeerConnection'));
      expect(configuration!.containsKey('iceCandidatePoolSize'), isFalse);
      expect(sent('answer'), hasLength(1));
    });
  });

  group('the server\'s rules', () {
    test('nothing is prepared while it rings: the answer does all of it', () async {
      applyCallSettings(const CallSettings(rules: CallRules(prepareRinging: false)));
      await ring();
      expect(callState.value?.phase, CallPhase.incoming);
      expect(log.where((l) => l != 'signal ringing'), isEmpty);
      await acceptCall();
      await settle();
      expect(configuration!.containsKey('iceCandidatePoolSize'), isFalse);
      int at(String what) => log.indexOf(what);
      expect(at('createPeerConnection'), greaterThan(at('get_ice_servers')));
      expect(at('setRemoteDescription'), greaterThan(at('createPeerConnection')));
      expect(at('addCandidate'), greaterThan(at('signal answer')));
      expect(sent('answer'), hasLength(1));
    });

    test('the caller\'s candidates wait for the answer in an accepted chat too', () async {
      applyCallSettings(const CallSettings(rules: CallRules(earlyCandidates: false)));
      await startCall('c');
      await found(1);
      await settle();
      expect(sent('offer'), hasLength(1));
      expect(sent('ice'), isEmpty);
      await handleCallSignal(CallSignalEvent(
          accountId: 'ana', deviceId: 3, conversationId: 'c', callId: callState.value!.callId, kind: 'answer', data: {'sdp': _sdp('active')}, fromMe: false));
      expect(sent('ice').single['target_device'], 3);
    });

    test('calls without captures turned off: the setting asks for nothing', () async {
      prefsNotifier.update((p) => p.copyWith(callNoCapture: true));
      applyCallSettings(const CallSettings(rules: CallRules(noCapture: false)));
      await startCall('c');
      expect((sent('offer').single['data'] as Map).containsKey('protect'), isFalse);
      expect(callState.value!.privacy.protected, isFalse);
      await hangup();
      applyCallSettings(CallSettings.defaults);
      await startCall('c');
      expect((sent('offer').last['data'] as Map)['protect'], isTrue);
    });
  });

  group('the caller', () {
    test('sends its candidates to every device of an accepted chat while it rings', () async {
      await startCall('c');
      expect(callState.value?.phase, CallPhase.outgoing);
      await found(1);
      await settle();
      final early = sent('ice').single;
      expect(early['target_device'], isNull);
      expect(log.indexOf('signal ice'), greaterThan(log.indexOf('signal offer')));
      // The device that answers has them again, and the later ones alone.
      await handleCallSignal(CallSignalEvent(
          accountId: 'ana', deviceId: 3, conversationId: 'c', callId: callState.value!.callId, kind: 'answer', data: {'sdp': _sdp('active')}, fromMe: false));
      await found(2);
      await settle();
      expect([for (final s in sent('ice')) s['target_device']], [null, 3, 3]);
      expect((sent('ice').elementAt(1)['data'] as Map)['candidates'], (early['data'] as Map)['candidates']);
    });

    test('to anyone else nothing goes out before the answer', () async {
      peer(accepted: false);
      await startCall('c');
      await found(1);
      await settle();
      expect(sent('offer'), hasLength(1));
      expect(sent('ice'), isEmpty);
      await handleCallSignal(CallSignalEvent(
          accountId: 'ana', deviceId: 3, conversationId: 'c', callId: callState.value!.callId, kind: 'answer', data: {'sdp': _sdp('active')}, fromMe: false));
      expect(sent('ice').single['target_device'], 3);
    });
  });
}
