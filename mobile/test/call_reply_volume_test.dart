// Declining a call with a message (features/calls/call_extras.dart, state/calls.dart) and how
// loud a participant of a group call is for us (state/peer_volume.dart).

import 'dart:async';
import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:flutter_webrtc/flutter_webrtc.dart';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/features/calls/call_extras.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/state/calls.dart';
import 'package:chatapp/state/group_calls.dart';
import 'package:chatapp/state/peer_volume.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';

class _Track implements MediaStreamTrack {
  _Track(this.id);
  @override
  final String id;
  @override
  dynamic noSuchMethod(Invocation i) => super.noSuchMethod(i);
}

class _Stream implements MediaStream {
  _Stream(this.tracks);
  final List<MediaStreamTrack> tracks;
  @override
  List<MediaStreamTrack> getAudioTracks() => tracks;
  @override
  dynamic noSuchMethod(Invocation i) => super.noSuchMethod(i);
}

GroupCallUi _group(MediaStream? stream) => GroupCallUi(
      conversationId: 'g',
      callId: 'k',
      title: 'G',
      video: false,
      phase: GroupCallPhase.active,
      cameraOn: false,
      peers: {'a:1': GroupPeer(key: 'a:1', accountId: 'a', deviceId: 1, name: 'Ana', stream: stream)},
    );

const _fp = 'sha-256 4A:AD:B9:B1:3F:82:18:3B:54:02:12:DF:3E:5D:49:6B:19:E5:7C:AB:3D:B4:0A:3E:4E:A9:66:9F:12:E5:8A:01';

String _section(String kind, String mid, String setup, {String? fp = _fp}) => [
      'm=$kind 9 UDP/TLS/RTP/SAVPF 111 63',
      'c=IN IP4 0.0.0.0',
      'a=ice-ufrag:Kq3N',
      'a=ice-pwd:1kJ1iCZ0Wmm0bVjgnvGgZXdr',
      'a=ice-options:trickle',
      if (fp != null) 'a=fingerprint:$fp',
      'a=setup:$setup',
      'a=mid:$mid',
      'a=sendrecv',
      'a=rtcp-mux',
      'a=rtpmap:111 opus/48000/2',
    ].join('\r\n');

const _head = 'v=0\r\no=- 4611731400430051336 2 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\na=group:BUNDLE 0 1\r\n';

void main() {
  testWidgets('declining with a message sends it to the chat of the caller', (tester) async {
    final calls = <(String, Map<String, dynamic>)>[];
    container = ProviderContainer();
    backend = Backend((cmd, req) async {
      final j = (jsonDecode(req) as Map<String, dynamic>?) ?? {};
      final r = (j['req'] ?? j) as Map<String, dynamic>;
      calls.add((cmd, r));
      if (cmd == 'send_message') {
        return jsonEncode({'id': 'm', 'conversation_id': r['conversation_id'], 'text': r['text'], 'outgoing': true, 'kind': 'text', 'status': 'sending', 'sent_at': 1});
      }
      return 'null';
    }, const Stream.empty());
    // Above the navigator, as in the app.
    await tester.pumpWidget(UncontrolledProviderScope(
      container: container,
      child: MaterialApp(
        theme: buildTheme(ChatTokens.build(Direction.a, dark: false)),
        builder: (context, child) => L10n(lang: 'en', child: Stack(children: [child!, const DeclineReplyLayer()])),
        home: const Scaffold(),
      ),
    ));
    store.set((d) => d.copyWith(conversations: {'c1': const Conversation(id: 'c1', kind: 'direct', title: 'Ana', peerAccountId: 'ana', isAdmin: false, left: false, archived: false, pinned: false, blocked: false, disappearingSeconds: 0, unreadCount: 0, updatedAt: 0)}));
    unawaited(handleCallSignal(CallSignalEvent(
      accountId: 'ana', deviceId: 1, conversationId: 'c1', callId: 'call', kind: 'offer', fromMe: false, data: {'sdp': '$_head${_section('audio', '0', 'actpass')}\r\n', 'type': 'offer'},
    )));
    await tester.pump();
    expect(callState.value?.phase, CallPhase.incoming);
    openDeclineReply();
    await tester.pump();
    expect(find.text('In a meeting'), findsOneWidget);
    // The field and its selection menu work without the navigator's overlay.
    await tester.enterText(find.byType(TextField), 'five minutes');
    await tester.longPress(find.byType(TextField));
    await tester.pump(const Duration(seconds: 1));
    expect(tester.takeException(), isNull);
    await tester.tap(find.byKey(const ValueKey('decline-send')));
    await tester.pump(const Duration(seconds: 1));
    expect(callState.value, isNull);
    final sent = calls.where((c) => c.$1 == 'send_message').single.$2;
    expect((sent['conversation_id'], sent['text']), ('c1', 'five minutes'));
    await tester.pump(const Duration(seconds: 10));
  });

  test('a participant\'s volume follows their stream and ends with the call', () async {
    final told = <(String, double)>[];
    applyVolume = (v, t) async => told.add((t.id!, v));
    groupCallState.value = _group(null);
    setPeerVolume('a:1', const PeerVolume(level: .5));
    expect(told, isEmpty);
    groupCallState.value = _group(_Stream([_Track('t1')]));
    groupCallState.value = _group(_Stream([_Track('t1')]));
    expect(told, [('t1', .5)]);
    setPeerVolume('a:1', const PeerVolume(level: .5, muted: true));
    // Their connection was rebuilt: a new track.
    groupCallState.value = _group(_Stream([_Track('t2')]));
    expect(told, [('t1', .5), ('t1', 0.0), ('t2', 0.0)]);
    groupCallState.value = null;
    expect(peerVolumes.value, isEmpty);
  });
}
