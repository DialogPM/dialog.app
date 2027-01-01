// Calls without captures (state/call_privacy.dart, features/calls/capture_privacy.dart): what is
// asked and answered, that it lasts until the call ends, the line of the call screen, the setting.

import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:flutter_webrtc/flutter_webrtc.dart';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/call_rules.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/features/calls/capture_privacy.dart';
import 'package:chatapp/features/calls/conference_consent.dart';
import 'package:chatapp/features/settings/settings_pages.dart' show CallNoCaptureRow;
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/services/security.dart';
import 'package:chatapp/state/call_camera.dart';
import 'package:chatapp/state/call_pip.dart';
import 'package:chatapp/state/call_privacy.dart';
import 'package:chatapp/state/call_settings.dart';
import 'package:chatapp/state/calls.dart';
import 'package:chatapp/state/group_calls.dart';
import 'package:chatapp/state/prefs.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';

class _Track implements MediaStreamTrack {
  @override
  String get id => 'v';
  @override
  dynamic noSuchMethod(Invocation i) => super.noSuchMethod(i);
}

class _Stream implements MediaStream {
  @override
  List<MediaStreamTrack> getVideoTracks() => [_Track()];
  @override
  dynamic noSuchMethod(Invocation i) => super.noSuchMethod(i);
}

const _sdp = 'v=0\r\no=- 4611731400430051336 2 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\na=group:BUNDLE 0\r\n'
    'm=audio 9 UDP/TLS/RTP/SAVPF 111\r\nc=IN IP4 0.0.0.0\r\na=ice-ufrag:Kq3N\r\na=ice-pwd:1kJ1iCZ0Wmm0bVjgnvGgZXdr\r\n'
    'a=fingerprint:sha-256 4A:AD:B9:B1:3F:82:18:3B:54:02:12:DF:3E:5D:49:6B:19:E5:7C:AB:3D:B4:0A:3E:4E:A9:66:9F:12:E5:8A:01\r\n'
    'a=setup:actpass\r\na=mid:0\r\na=sendrecv\r\na=rtcp-mux\r\na=rtpmap:111 opus/48000/2\r\n';

CallSignalEvent _ev(String kind, {Map<String, dynamic>? data, int device = 1, CallPrivacy? privacy}) =>
    CallSignalEvent(accountId: 'ana', deviceId: device, conversationId: 'c1', callId: 'k', kind: kind, data: data, fromMe: false, privacy: privacy);

CallState _call(CallPrivacy privacy, {CallPhase phase = CallPhase.active, MediaStream? remote}) => CallState(
      callId: 'k', conversationId: 'c1', peerAccountId: 'ana', peerName: 'Ana', outgoing: true, phase: phase,
      video: true, cameraOn: false, remoteCameraOn: true, remoteStream: remote, startedAt: 0, privacy: privacy);

GroupCallParticipant _in(String account, bool? can, {bool outdated = false}) =>
    GroupCallParticipant(accountId: account, deviceId: 1, me: account == 'zoe', noCapture: can, outdated: outdated);

/// We are "zoe": everyone else makes the offer of our pair, so no connection is opened here.
GroupCallInfo _info(List<GroupCallParticipant> people, {bool ringing = false, bool protected = false, bool mine = false, bool ended = false}) => GroupCallInfo(
    groupId: 'g', conversationId: 'cg', callId: 'gk', startedBy: 'ana', startedAt: 0, video: false, participants: people,
    joined: !ringing, ringing: ringing, ended: ended, maxParticipants: 8, protected: protected, protectAskedByMe: mine);

const _zoe = {'account_id': 'zoe', 'device_id': 1, 'me': true, 'no_capture': true};

void main() {
  late List<Map<String, dynamic>> signals;
  late List<Map<String, dynamic>> groupSignals;
  late List<(String, Object?)> entered;
  /// What the core says of the conference we enter (null: an ordinary group call).
  Map<String, Object?>? conference;
  String? refuse;
  Iterable<Object?> protects() => signals.where((s) => s['kind'] == 'protect').map((s) => s['data']);

  Widget app(Widget child) => UncontrolledProviderScope(
        container: container,
        child: MaterialApp(
          theme: buildTheme(ChatTokens.build(Direction.a, dark: false)),
          home: L10n(lang: 'en', child: Scaffold(body: Center(child: child))),
        ),
      );

  setUp(() {
    signals = [];
    groupSignals = [];
    entered = [];
    conference = null;
    refuse = null;
    groupCallsOngoing.value = const {};
    container = ProviderContainer();
    backend = Backend((cmd, req) async {
      final j = (jsonDecode(req) as Map<String, dynamic>?) ?? {};
      final body = (j['req'] ?? j) as Map<String, dynamic>;
      if (cmd == 'call_signal') signals.add(body);
      if (cmd == 'group_call_signal') {
        groupSignals.add(body);
        if (refuse != null) throw CoreError(refuse!, '');
      }
      if (cmd == 'group_for_call') {
        return jsonEncode({'id': 'cg', 'kind': 'group', 'group_id': 'g', 'title': 'Ana, Bob', 'created_at': 0, 'updated_at': 0});
      }
      if (cmd == 'group_call_start' || cmd == 'group_call_join') {
        entered.add((cmd, body['privacy']));
        final p = body['privacy'] as Map;
        return jsonEncode({
          'group_id': 'g', 'conversation_id': 'cg', 'call_id': 'gk', 'started_by': 'zoe', 'started_at': 0, 'video': false,
          'participants': [_zoe], 'joined': true, 'ringing': false, 'ended': false, 'max_participants': 8,
          'privacy': {'protected': p['ask'] == true || p['carry'] == true, 'asked_by_me': p['ask']},
          ...?conference,
        });
      }
      return 'null';
    }, const Stream.empty());
  });

  /// A call that rang here and is now in progress.
  Future<void> inCall(WidgetTester tester, CallPrivacy privacy) async {
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(const MethodChannel('dialog/audio_route'), (_) async => null);
    await tester.runAsync(() => handleCallSignal(_ev('offer', data: {'sdp': _sdp, 'video': false}, privacy: privacy)));
    expect(callState.value?.phase, CallPhase.incoming);
    callState.value = callState.value!.copyWith(phase: CallPhase.active);
  }

  /// The peer hangs up; the call's timers run out.
  Future<void> hangup(WidgetTester tester) async {
    await tester.runAsync(() => handleCallSignal(_ev('hangup', data: {'reason': 'answered'})));
    expect(callState.value, isNull);
    await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 600)));
    await tester.pump(const Duration(seconds: 5));
  }

  test('what this phone says it can do', () {
    expect(oneToOneCaps(inProtected: false, canBlock: true), [...callCaps, 'no_capture']);
    expect(oneToOneCaps(inProtected: true, canBlock: false), callCaps);
    // Turned off by the server: only in a call that is kept out of captures already.
    applyCallSettings(const CallSettings(rules: CallRules(noCapture: false)));
    addTearDown(() => applyCallSettings(CallSettings.defaults));
    expect(oneToOneCaps(inProtected: false, canBlock: true), callCaps);
    expect(oneToOneCaps(inProtected: true, canBlock: true), [...callCaps, 'no_capture']);
    expect(const GroupPrivacy().request(canBlock: true)['can'], isFalse);
    expect(const GroupPrivacy(protected: true).request(canBlock: true)['can'], isTrue);
  });

  test('the core\'s word is read, and a request is never taken back', () {
    final p = CallPrivacy.fromJson({'asked_by_me': false, 'asked_by_peer': true, 'peer_can': null})!;
    expect((p.protected, p.peerCan), (true, null));
    expect(CallPrivacy.fromJson(null), isNull);
    final m = p.merge(const CallPrivacy(peerCan: false)).merge(null);
    expect((m.askedByPeer, m.peerCan), (true, false));
  });

  test('the line of the call screen', () {
    PrivacyLine line(bool me, bool peer, bool? can, {bool meCan = true}) =>
        privacyLine(CallPrivacy(askedByMe: me, askedByPeer: peer, peerCan: can), meCan: meCan);
    expect(line(false, false, true), PrivacyLine.off);
    expect(line(true, false, true), PrivacyLine.blocked);
    expect(line(false, true, true), PrivacyLine.blocked);
    expect(line(true, false, false), PrivacyLine.peerCannot);
    // Only the side that asked is told about the other device.
    expect(line(false, true, false), PrivacyLine.on);
    expect(line(true, false, null), PrivacyLine.on);
    expect(line(false, true, true, meCan: false), PrivacyLine.on);
  });

  test('the system\'s floating window on iOS does not show such a call', () {
    final open = _call(const CallPrivacy(), remote: _Stream());
    final kept = _call(const CallPrivacy(askedByPeer: true), remote: _Stream());
    expect(pipSourceOf(open, null, ios: true), isNotNull);
    expect(pipSourceOf(kept, null, ios: true), isNull);
    expect(pipSourceOf(kept, null, ios: false), isNotNull);
  });

  testWidgets('asking tells the peer once and holds the screen security until the call ends', (tester) async {
    await inCall(tester, const CallPrivacy(peerCan: true));
    expect(screenSecurityHeld, isFalse);
    // Nobody asked: a screenshot is not told.
    reportCallCapture('screenshot');
    await tester.pumpWidget(app(ValueListenableBuilder(
      valueListenable: callState,
      builder: (_, call, _) => call == null ? const SizedBox() : CapturePrivacyLine(call: call, meCan: true),
    )));
    await tester.tap(find.text('No captures'));
    await tester.pump();
    expect(find.text('Captures are blocked in this call'), findsOneWidget);
    expect(find.byKey(const ValueKey('call-no-capture')), findsNothing);
    expect(protects(), [{'on': true}]);
    expect(screenSecurityHeld, isTrue);
    protectCall();
    // The peer cannot take it back.
    await tester.runAsync(() => handleCallSignal(_ev('protect', data: {'on': true}, privacy: const CallPrivacy(peerCan: true))));
    expect(callState.value!.privacy.askedByMe, isTrue);
    reportCallCapture('screenshot');
    expect(protects(), [{'on': true}, {'captured': 'screenshot'}]);
    await hangup(tester);
    expect(screenSecurityHeld, isFalse);
  });

  testWidgets('the peer\'s request counts from the ringing on, only from its device', (tester) async {
    await inCall(tester, const CallPrivacy(peerCan: true));
    await tester.runAsync(() => handleCallSignal(_ev('protect', device: 9, data: {'on': true}, privacy: const CallPrivacy(askedByPeer: true))));
    expect(screenSecurityHeld, isFalse);
    await hangup(tester);
    await inCall(tester, const CallPrivacy(askedByPeer: true, peerCan: true));
    expect(screenSecurityHeld, isTrue);
    await hangup(tester);
    expect(screenSecurityHeld, isFalse);
  });

  testWidgets('one quiet line, without choices', (tester) async {
    Future<void> show(CallPrivacy p, {CallPhase phase = CallPhase.active}) => tester.pumpWidget(app(CapturePrivacyLine(call: _call(p, phase: phase), meCan: true)));
    await show(const CallPrivacy(askedByMe: true, peerCan: false));
    expect(find.text("Ana's device cannot block captures"), findsOneWidget);
    expect(find.byType(TextButton), findsNothing);
    await show(const CallPrivacy(askedByPeer: true, peerCan: false));
    expect(find.text('No captures'), findsOneWidget);
    await show(const CallPrivacy(peerCan: true), phase: CallPhase.incoming);
    expect(find.byType(Text), findsNothing);
  });

  testWidgets('turned off by the server: no button, and what someone asks for is still kept', (tester) async {
    addTearDown(() => applyCallSettings(CallSettings.defaults));
    await inCall(tester, const CallPrivacy(peerCan: true));
    await tester.pumpWidget(app(ValueListenableBuilder(
      valueListenable: callState,
      builder: (_, call, _) => call == null ? const SizedBox() : CapturePrivacyLine(call: call, meCan: true),
    )));
    expect(find.byKey(const ValueKey('call-no-capture')), findsOneWidget);
    applyCallSettings(const CallSettings(rules: CallRules(noCapture: false)));
    await tester.pump();
    expect(find.byType(Text), findsNothing, reason: 'also during a call');
    await tester.runAsync(() => handleCallSignal(_ev('protect', data: {'on': true}, privacy: const CallPrivacy(askedByPeer: true, peerCan: true))));
    await tester.pump();
    expect(find.text('Captures are blocked in this call'), findsOneWidget);
    expect(screenSecurityHeld, isTrue);
    await hangup(tester);
    await tester.pumpWidget(app(GroupCapturePrivacyLine(
        call: GroupCallUi(conversationId: 'cg', callId: 'gk', title: 'Team', avatar: null, video: false, phase: GroupCallPhase.active, cameraOn: false), meCan: true)));
    expect(find.byType(Text), findsNothing);
  });

  testWidgets('the setting is off until turned on', (tester) async {
    expect(const Prefs().callNoCapture, isFalse);
    await tester.pumpWidget(app(const CallNoCaptureRow()));
    expect(find.text('Always ask for calls without captures'), findsOneWidget);
    await tester.tap(find.byType(CallNoCaptureRow));
    await tester.pump();
    expect(prefs.callNoCapture, isTrue);
  });

  // --- group calls ----------------------------------------------------------------------------

  /// A microphone and no native side.
  void natives(WidgetTester tester) {
    final m = tester.binding.defaultBinaryMessenger;
    for (final c in ['dialog/audio_route', 'dialog/voip', 'dialog/voice_fx']) {
      m.setMockMethodCallHandler(MethodChannel(c), (_) async => null);
    }
    m.setMockStreamHandler(const EventChannel('FlutterWebRTC.Event'), MockStreamHandler.inline(onListen: (_, _) {}));
    m.setMockMethodCallHandler(const MethodChannel('FlutterWebRTC.Method'), (call) async => switch (call.method) {
          'getUserMedia' => {
              'streamId': 's',
              'audioTracks': [{'id': 'a', 'label': 'mic', 'kind': 'audio', 'enabled': true}],
              'videoTracks': <Object>[],
            },
          'frameCryptorFactoryCreateKeyProvider' => {'keyProviderId': 'k'},
          _ => null,
        });
  }

  /// A group call that rang here and is now in progress.
  Future<void> inGroup(WidgetTester tester, {bool protected = false}) async {
    natives(tester);
    await tester.runAsync(() => handleGroupCall(_info([_in('ana', true)], ringing: true, protected: protected)));
    expect(groupCallState.value?.phase, GroupCallPhase.incoming);
    expect(screenSecurityHeld, protected);
    groupCallState.value = groupCallState.value!.copyWith(phase: GroupCallPhase.active);
    await tester.runAsync(() => handleGroupCall(_info([_in('zoe', true), _in('ana', true)], protected: protected)));
  }

  Future<void> leave(WidgetTester tester) async {
    await tester.runAsync(leaveGroupCall);
    await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 600)));
    await tester.pump(const Duration(seconds: 10));
    expect((groupCallState.value, screenSecurityHeld), (null, false));
  }

  Iterable<Object?> asked() => groupSignals.where((s) => s['kind'] == 'protect').map((s) => s['data']);

  Widget groupLine() => app(ValueListenableBuilder(
        valueListenable: groupCallState,
        builder: (_, call, _) => call == null ? const SizedBox() : GroupCapturePrivacyLine(call: call, meCan: true),
      ));

  testWidgets('a group call: asked once, the line follows who cannot, until we leave', (tester) async {
    await inGroup(tester);
    reportCallCapture('screenshot');
    await tester.pumpWidget(groupLine());
    await tester.tap(find.text('No captures'));
    await tester.pump();
    protectGroupCall();
    expect(asked(), [{'on': true}]);
    expect(screenSecurityHeld, isTrue);
    expect(find.text('Captures are blocked in this call'), findsOneWidget);

    Future<void> people(List<GroupCallParticipant> others) async {
      await tester.runAsync(() => handleGroupCall(_info([_in('zoe', true), ...others], protected: true, mine: true)));
      await tester.pump();
    }

    await people([_in('ana', true), _in('bob', false)]);
    expect(find.text("Someone's device cannot block captures"), findsOneWidget);
    await people([_in('ana', false), _in('bob', false)]);
    expect(find.text('Devices that cannot block captures: 2'), findsOneWidget);
    await people([_in('ana', null)]);
    expect(find.text('No captures'), findsOneWidget);
    await people([_in('ana', true), _in('bob', false, outdated: true)]);
    expect(find.text('Captures are blocked in this call'), findsOneWidget);
    expect(find.byKey(const ValueKey('call-no-capture')), findsNothing);

    reportCallCapture('screenshot');
    expect(asked(), [{'on': true}, {'captured': 'screenshot'}]);
    await leave(tester);
  });

  testWidgets('a group call asked for by someone else counts from the ringing on', (tester) async {
    await inGroup(tester, protected: true);
    await tester.pumpWidget(groupLine());
    expect(find.text('Captures are blocked in this call'), findsOneWidget);
    // Who cannot is for those who asked.
    await tester.runAsync(() => handleGroupCall(_info([_in('zoe', true), _in('ana', false)])));
    await tester.pump();
    expect(find.text('No captures'), findsOneWidget);
    expect(screenSecurityHeld, isTrue);
    expect(asked(), isEmpty);
    await leave(tester);
  });

  testWidgets('adding a person to a call without captures keeps it so in the group call', (tester) async {
    natives(tester);
    await inCall(tester, const CallPrivacy(askedByPeer: true, peerCan: true));
    callState.value = callState.value!.copyWith(peerCanGroup: true);
    await tester.runAsync(() => addToCall(['bob']));
    expect(entered.single.$1, 'group_call_start');
    expect(entered.single.$2, {'can': captureBlockable(), 'ask': false, 'carry': true, 'consent': true});
    expect(groupCallState.value?.privacy.protected, isTrue);
    expect(signals.where((s) => s['kind'] == 'move'), hasLength(1));
    // Asked now, in the middle of the move: the group call hears of it too.
    protectCall();
    expect([...protects(), ...asked()], [{'on': true}, {'on': true}]);
    // The one-to-one call ends; the group call goes on, still kept.
    await hangup(tester);
    expect((groupCallState.value?.phase, screenSecurityHeld), (GroupCallPhase.active, true));
    await leave(tester);
  });

  testWidgets('the setting asks in group calls too', (tester) async {
    natives(tester);
    await tester.pumpWidget(app(const CallNoCaptureRow()));
    await tester.tap(find.byType(CallNoCaptureRow));
    await tester.pump();
    store.upsertConversation(Conversation.fromJson({'id': 'cg', 'kind': 'group', 'group_id': 'g', 'title': 'Team', 'created_at': 0, 'updated_at': 0}));
    await tester.runAsync(() => startGroupCall('cg'));
    expect(entered.single.$2, {'can': captureBlockable(), 'ask': true, 'carry': true, 'consent': true});
    expect(screenSecurityHeld, isTrue);
    await leave(tester);
  });

  // --- conferences ----------------------------------------------------------------------------

  Map<String, Object?> conf({bool protected = false, bool mine = false, bool asking = false, bool decides = false, List<String> consentTo = const [], List<String> requests = const []}) => {
        'recording_rule': 'creator',
        'privacy': {'protected': protected, 'asked_by_me': mine, 'asking': asking, 'decides': decides},
        'consent_to': consentTo,
        'capture_requests': requests,
      };

  Future<void> say(WidgetTester tester, Map<String, Object?> what) async {
    await tester.runAsync(() => handleGroupCall(GroupCallInfo.fromJson({
          'group_id': 'g', 'conversation_id': 'cg', 'call_id': 'gk', 'started_by': 'ana', 'started_at': 0, 'video': false,
          'participants': [_zoe, {'account_id': 'ana', 'device_id': 1, 'no_capture': true, 'recording': (what['consent_to'] as List).isNotEmpty}],
          'joined': true, 'ringing': false, 'ended': false, 'max_participants': 8, ...what,
        })));
    await tester.pump();
  }

  Future<void> enter(WidgetTester tester, Map<String, Object?> what) async {
    natives(tester);
    conference = what;
    store.upsertConversation(Conversation.fromJson({'id': 'cg', 'kind': 'group', 'group_id': 'g', 'title': 'Sync', 'created_at': 0, 'updated_at': 0}));
    await tester.runAsync(() => startGroupCall('cg'));
    expect(groupCallState.value?.phase, GroupCallPhase.active);
  }

  Future<void> hear(WidgetTester tester, String from, String kind, Map<String, dynamic> data) => tester.runAsync(() => handleGroupCallSignal(
      GroupCallSignalEvent.fromJson({'group_id': 'g', 'conversation_id': 'cg', 'call_id': 'gk', 'account_id': from, 'device_id': 1, 'kind': kind, 'data': data, 'relay': false})));

  bool microphone() => groupCallState.value!.localStream!.getAudioTracks().single.enabled;

  Widget conferenceUi() => app(ValueListenableBuilder(
        valueListenable: groupCallState,
        builder: (_, call, _) => call == null
            ? const SizedBox()
            : Column(children: [GroupCapturePrivacyLine(call: call, meCan: true), CaptureRequest(call: call), SizedBox(height: 300, child: RecordingConsent(call: call))]),
      ));

  testWidgets('a conference: a participant asks the organiser, who declines, then allows', (tester) async {
    await enter(tester, conf());
    await tester.pumpWidget(conferenceUi());
    await tester.tap(find.text('No captures'));
    await tester.pump();
    protectGroupCall();
    expect(asked(), [{'on': true}]);
    expect(find.text('The organiser was asked'), findsOneWidget);
    expect(screenSecurityHeld, isFalse);
    await say(tester, conf());
    await hear(tester, 'ana', 'protect', {'declined': true});
    expect(find.text('No captures'), findsOneWidget);
    // Again at once: refused by the core.
    refuse = 'rate_limited';
    await tester.runAsync(() async => protectGroupCall());
    await tester.pump();
    expect(groupCallState.value!.privacy.asking, isFalse);
    await say(tester, conf(protected: true, mine: true));
    expect(find.text('Captures are blocked in this call'), findsOneWidget);
    expect(screenSecurityHeld, isTrue);
    await leave(tester);
  });

  testWidgets('a conference: the setting is a request for a participant, the switch for the organiser', (tester) async {
    await tester.pumpWidget(app(const CallNoCaptureRow()));
    await tester.tap(find.byType(CallNoCaptureRow));
    await tester.pump();
    await enter(tester, conf(asking: true));
    expect((entered.single.$2 as Map)['ask'], isTrue);
    expect((groupCallState.value!.privacy.protected, groupCallState.value!.privacy.asking, screenSecurityHeld), (false, true, false));
    expect(asked(), isEmpty);
    await leave(tester);
    await enter(tester, conf(protected: true, mine: true, decides: true));
    expect(screenSecurityHeld, isTrue);
    await leave(tester);
  });

  testWidgets('a conference: the organiser answers requests', (tester) async {
    await enter(tester, conf(decides: true, requests: ['ana', 'bob']));
    await tester.pumpWidget(conferenceUi());
    expect(find.text('Someone asks for a conference without captures'), findsOneWidget);
    await tester.tap(find.text('Decline'));
    await tester.pump();
    expect([groupSignals.last['account_id'], groupSignals.last['data']], ['ana', {'decline': true}]);
    expect(screenSecurityHeld, isFalse);
    await tester.tap(find.text('Allow'));
    await tester.pump();
    expect(asked().last, {'on': true});
    expect(screenSecurityHeld, isTrue);
    await leave(tester);
  });

  testWidgets('a conference: nothing of ours is sent until we agree to a recording', (tester) async {
    await enter(tester, conf());
    await tester.pumpWidget(conferenceUi());
    expect(microphone(), isTrue);
    groupCallMinimized.value = true;
    await say(tester, conf(consentTo: ['ana']));
    expect(find.text('Someone wants to record this conference'), findsOneWidget);
    expect((microphone(), groupCallMinimized.value), (false, false));
    setGroupMuted(true);
    setGroupMuted(false);
    expect(microphone(), isFalse);
    await tester.tap(find.text('Agree'));
    await tester.pump();
    expect([groupSignals.last['kind'], groupSignals.last['data']], ['consent', {'agree': true}]);
    await say(tester, conf());
    expect(find.text('Agree'), findsNothing);
    expect(microphone(), isTrue);
    // Not agreeing: out.
    await say(tester, conf(consentTo: ['ana']));
    await tester.tap(find.text('Leave'));
    await leave(tester);
  });

  testWidgets('a conference: asked on coming in, and out without an answer', (tester) async {
    await enter(tester, conf(consentTo: ['ana']));
    expect(microphone(), isFalse);
    await hear(tester, 'ana', 'consent', {'left': true});
    expect(groupCallState.value, isNotNull);
    await hear(tester, 'zoe', 'consent', {'left': true});
    expect(groupCallState.value, isNull);
    await leave(tester);
  });

  test('the system\'s floating window on iOS does not show such a group call', () {
    GroupCallUi group(GroupPrivacy p) => GroupCallUi(
        conversationId: 'cg', callId: 'gk', title: '', video: true, phase: GroupCallPhase.active, cameraOn: false, privacy: p,
        peers: {'ana:1': GroupPeer(key: 'ana:1', accountId: 'ana', deviceId: 1, name: 'Ana', stream: _Stream())});
    expect(pipSourceOf(null, group(const GroupPrivacy()), ios: true), isNotNull);
    expect(pipSourceOf(null, group(const GroupPrivacy(protected: true)), ios: true), isNull);
    expect(pipSourceOf(null, group(const GroupPrivacy(protected: true)), ios: false), isNotNull);
  });
}
