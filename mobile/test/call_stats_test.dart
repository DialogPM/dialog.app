import 'package:flutter_test/flutter_test.dart';
import 'package:chatapp/state/call_rating.dart';
import 'package:chatapp/state/call_stats.dart';

({String type, String id, Map<dynamic, dynamic> values}) _r(String type, String id, Map<String, Object?> v) => (type: type, id: id, values: v);

void main() {
  test('percentiles by nearest rank', () {
    expect(callPercentile([], 0.5), isNull);
    expect(callPercentile([30, 10, 20], 0.5), 20);
    expect(callPercentile([1, 2, 3, 4, 5, 6, 7, 8, 9, 10], 0.9), 9);
  });

  test('keeps only known codec names', () {
    expect(callCodecName('audio/opus'), 'opus');
    expect(callCodecName('video/VP8'), 'vp8');
    expect(callCodecName('audio/speex'), isNull);
  });

  test('summarizes the readings of a call', () {
    final d = CallDiagnostics()
      ..add(CallStatsReading(rtt: 0.05, jitter: 0.01, received: 100, relayed: false, audioCodec: 'opus'))
      ..add(CallStatsReading(rtt: 0.1, jitter: 0.02, lost: 10, received: 190, relayed: true, videoCodec: 'vp8', freezes: 2, freezeSeconds: 1.26))
      ..add(CallStatsReading(rtt: 0.3, jitter: 0.03, lost: 10, received: 290));
    final s = d.summary(95400, CallEnd.dropped, _Adapted());
    expect(s['duration_s'], 95);
    expect(s['rtt_p50'], 100);
    expect(s['rtt_p90'], 300);
    expect(s['jitter_p50'], 20);
    expect(s['loss_p90'], 10);
    expect(s['freezes'], 2);
    expect(s['freeze_s'], 1.3);
    expect(s['relayed'], true);
    expect(s['audio_codec'], 'opus');
    expect(s['video_codec'], 'vp8');
    expect(s['video_down'], 2);
    expect(s['video_step_max'], 2);
    expect(s['video_reduced_s'], 12);
    expect(s['end'], 'dropped');
    expect(s['samples'], 3);
  });

  test('reads a getStats report', () {
    final r = readCallStats([
      _r('transport', 'T', {'selectedCandidatePairId': 'P'}),
      _r('local-candidate', 'L', {'candidateType': 'relay'}),
      _r('remote-candidate', 'R', {'candidateType': 'srflx'}),
      _r('candidate-pair', 'P', {'localCandidateId': 'L', 'remoteCandidateId': 'R', 'currentRoundTripTime': 0.08}),
      _r('codec', 'C', {'mimeType': 'audio/opus'}),
      _r('inbound-rtp', 'A', {'kind': 'audio', 'codecId': 'C', 'packetsLost': 3, 'packetsReceived': 97, 'jitter': 0.012}),
    ]);
    expect(r.rtt, 0.08);
    expect(r.jitter, 0.012);
    expect(r.lost, 3);
    expect(r.relayed, true);
    expect(r.audioCodec, 'opus');
  });

  test('reads the types of the connection in use, never its addresses', () {
    final r = readCallStats([
      _r('transport', 'T', {'selectedCandidatePairId': 'P'}),
      _r('local-candidate', 'L', {'candidateType': 'relay', 'relayProtocol': 'tls', 'address': '192.0.2.1', 'port': 3478}),
      _r('remote-candidate', 'R', {'candidateType': 'prflx', 'address': '198.51.100.7'}),
      _r('candidate-pair', 'P', {'localCandidateId': 'L', 'remoteCandidateId': 'R'}),
    ]);
    expect(r.localCandidate, 'relay');
    expect(r.remoteCandidate, 'prflx');
    expect(r.relayProtocol, 'tls');
    final s = (CallDiagnostics()..add(r)).summary(1000, CallEnd.local);
    expect(s['path'], 'relay');
    expect(s['relay_proto'], 'tls');
    expect(s['local_cand'], 'relay');
    expect(s['remote_cand'], 'prflx');
    expect(s.values.whereType<String>().any((v) => v.contains('192.0.2') || v.contains('198.51')), isFalse);
    // A direct connection has no relay protocol; an unknown type is left out.
    final d = readCallStats([
      _r('local-candidate', 'L', {'candidateType': 'host', 'relayProtocol': 'udp'}),
      _r('remote-candidate', 'R', {'candidateType': 'weird'}),
      _r('candidate-pair', 'P', {'localCandidateId': 'L', 'remoteCandidateId': 'R', 'nominated': true, 'state': 'succeeded'}),
    ]);
    final ds = (CallDiagnostics()..add(d)).summary(1000, CallEnd.local);
    expect(ds['path'], 'direct');
    expect(ds.containsKey('relay_proto'), isFalse);
    expect(ds['local_cand'], 'host');
    expect(ds.containsKey('remote_cand'), isFalse);
  });

  test('times the setup of the call, as the caller', () {
    const t0 = 1800000000000;
    final d = CallDiagnostics()
      ..started(CallRole.caller, t0)
      ..network('wifi')
      ..answered(t0 + 4000)
      ..answered(t0 + 9000) // an ICE restart's answer: not the call's
      ..connected(t0 + 5200)
      ..disconnected()
      ..disconnected()
      ..connected(t0 + 9000)
      ..network('cellular')
      ..disconnected()
      ..connected(t0 + 12000);
    final s = d.summary(30000, CallEnd.local, null, const CallDevice(model: 'Pixel 8', os: 'Android 14'));
    expect(s['v'], 3);
    expect(s['role'], 'caller');
    expect(s['ring_ms'], 4000);
    expect(s['setup_ms'], 5200);
    expect(s['ice_ms'], 1200);
    expect(s['reconnects'], 2);
    expect(s['net'], 'cellular');
    expect(s['net_changed'], true);
    expect(s['device'], 'Pixel 8');
    expect(s['os'], 'Android 14');
  });

  test('the callee has no ringing time; times are kept within range', () {
    const t0 = 1800000000000;
    final d = CallDiagnostics()
      ..started(CallRole.callee, t0)
      ..answered(t0 + 700)
      ..connected(t0 + 700 + 20 * 60 * 1000);
    final s = d.summary(1000, CallEnd.remote);
    expect(s['role'], 'callee');
    expect(s.containsKey('ring_ms'), isFalse);
    expect(s['setup_ms'], kCallStatsMaxMs);
    expect(s['ice_ms'], kCallStatsMaxMs);
    // A clock set back gives no negative time.
    final back = CallDiagnostics()
      ..started(CallRole.caller, t0)
      ..answered(t0 - 5000)
      ..connected(t0 - 4000);
    final b = back.summary(0, CallEnd.local);
    expect(b['ring_ms'], 0);
    expect(b['setup_ms'], 0);
    expect(b['ice_ms'], 1000);
  });

  test('what is not known is not sent', () {
    final d = CallDiagnostics()
      ..started(CallRole.caller, 1000)
      ..network('satellite');
    final s = d.summary(0, CallEnd.failed);
    expect(s['role'], 'caller');
    for (final k in ['setup_ms', 'ring_ms', 'ice_ms', 'reconnects', 'path', 'relay_proto', 'local_cand', 'remote_cand', 'net', 'net_changed', 'device', 'os']) {
      expect(s.containsKey(k), isFalse, reason: k);
    }
  });

  test('model and system names keep only plain characters', () {
    expect(callStatsLabel('Pixel 8 Pro', 64), 'Pixel 8 Pro');
    expect(callStatsLabel('iPhone15,2', 64), 'iPhone15,2');
    expect(callStatsLabel('SM-G991B/DS (5G)+', 64), 'SM-G991B/DS (5G)+');
    expect(callStatsLabel("Ana's  phone™ <x>", 64), 'Anas phone x');
    expect(callStatsLabel('ÿÿ', 64), isNull);
    expect(callStatsLabel('A' * 80, 64), 'A' * 64);
    expect(callStatsLabel(null, 64), isNull);
    final s = CallDiagnostics().summary(0, CallEnd.failed, null, CallDevice(model: '™', os: 'Android 14 ${'x' * 40}'));
    expect(s.containsKey('device'), isFalse);
    expect((s['os'] as String).length, lessThanOrEqualTo(32));
  });

  test('the steps of the setup, and what the picture and the sound were made with', () {
    CallStatsReading at(int second, {String? limited, double width = 640}) => readCallStats([
          _r('codec', 'C', {'mimeType': 'video/H264'}),
          _r('outbound-rtp', 'O', {
            'kind': 'video', 'codecId': 'C', 'encoderImplementation': 'OMX.Exynos.AVC.Encoder', 'framesPerSecond': 14.6,
            'frameWidth': width, 'frameHeight': 360, 'qualityLimitationReason': limited,
          }),
          _r('inbound-rtp', 'V', {'kind': 'video', 'decoderImplementation': 'libvpx <1>', 'framesPerSecond': 24, 'frameWidth': 854, 'frameHeight': 480}),
          _r('inbound-rtp', 'A', {
            'kind': 'audio', 'packetsReceived': 50 * second, 'totalSamplesReceived': 48000 * second,
            'concealedSamples': 1000 * second, 'silentConcealedSamples': 40 * second,
          }),
          _r('remote-inbound-rtp', 'R', {'kind': 'audio', 'fractionLost': 0.02 * second}),
        ]);
    final d = CallDiagnostics()
      ..started(CallRole.callee, 1000)
      ..waitedForServers(3)
      ..waitedForMedia(420)
      ..candidate(1600)
      ..candidate(1900)
      ..answered(1610)
      ..iceUp(1850)
      ..iceUp(9000)
      ..connected(1950)
      ..add(at(1, limited: 'cpu'))
      ..add(at(2, limited: 'bandwidth'))
      ..add(at(3, limited: 'cpu'))
      ..add(at(4, limited: 'none', width: 320));
    final s = d.summary(8000, CallEnd.local);
    expect({for (final k in ['ice_fetch_ms', 'media_ms', 'first_cand_ms', 'answer_ms', 'ice_up_ms']) k: s[k]},
        {'ice_fetch_ms': 3, 'media_ms': 420, 'first_cand_ms': 600, 'answer_ms': 610, 'ice_up_ms': 850});
    expect((s['limited_cpu'], s['limited_net']), (50, 25));
    expect((s['encoder'], s['decoder']), ('OMX.Exynos.AVC.Encoder', 'libvpx 1'));
    expect((s['sent_fps'], s['sent_w'], s['sent_h']), (15, 320, 360), reason: 'the last one');
    expect((s['recv_fps'], s['recv_w'], s['recv_h']), (24, 854, 480));
    expect(s['concealed'], 2);
    expect((s['loss_out_p50'], s['loss_out_p90']), (4, 8));
    expect(s.length, lessThanOrEqualTo(60), reason: 'more fields than this are not sent (crates/chat-core/src/engine/calls.rs)');
  });

  test('a voice call has no fields about a picture', () {
    final s = (CallDiagnostics()..add(readCallStats([_r('outbound-rtp', 'O', {'kind': 'video', 'qualityLimitationReason': 'none'})]))).summary(1000, CallEnd.local);
    for (final k in ['limited_cpu', 'limited_net', 'encoder', 'decoder', 'sent_w', 'recv_w', 'concealed', 'loss_out_p50', 'media_ms', 'ice_up_ms', 'answer_ms']) {
      expect(s.containsKey(k), isFalse, reason: k);
    }
  });

  test('statistics are ticked by default for a low rating and after trouble', () {
    expect(callStatsTicked(stars: 0, trouble: false), isFalse);
    expect(callStatsTicked(stars: 0, trouble: true), isTrue);
    for (final n in [1, 2, 3]) {
      expect(callStatsTicked(stars: n, trouble: false), isTrue);
    }
    expect(callStatsTicked(stars: 4, trouble: false), isFalse);
    expect(callStatsTicked(stars: 5, trouble: false), isFalse);
    expect(callStatsTicked(stars: 5, trouble: true), isTrue);
    // Set by hand, the choice stands whatever the stars.
    expect(callStatsTicked(stars: 2, trouble: true, chosen: false), isFalse);
    expect(callStatsTicked(stars: 5, trouble: false, chosen: true), isTrue);
  });

  test('after a failed or dropped call: asked at most once a day', () {
    const t0 = 1800000000000;
    expect(shouldAskAfterTrouble(lastTroubleAt: 0, now: t0), isTrue);
    expect(shouldAskAfterTrouble(lastTroubleAt: t0, now: t0 + 3600000), isFalse);
    expect(shouldAskAfterTrouble(lastTroubleAt: t0, now: t0 + kCallRatingTroubleGapMs), isTrue);
  });
}

class _Adapted implements VideoAdaptation {
  @override
  int get downs => 2;
  @override
  int get deepest => 2;
  @override
  int get reducedMs => 12400;
}
