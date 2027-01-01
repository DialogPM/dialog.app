import 'package:chatapp/services/device_class.dart';
import 'package:chatapp/state/call_audio.dart';
import 'package:chatapp/state/call_checks.dart';
import 'package:chatapp/state/call_video.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:flutter_webrtc/flutter_webrtc.dart';

RTCRtpCodecCapability _c(String mime, [String? fmtp]) => RTCRtpCodecCapability(mimeType: 'video/$mime', clockRate: 90000, sdpFmtpLine: fmtp);

final _caps = [
  _c('VP8'),
  _c('rtx'),
  _c('H264', 'level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f'),
  _c('H264', 'level-asymmetry-allowed=1;packetization-mode=0;profile-level-id=42e01f'),
  _c('VP9', 'profile-id=0'),
  _c('VP9', 'profile-id=2'),
  _c('AV1', 'level-idx=5;profile=0;tier=0'),
  _c('H265'),
  _c('red'),
];

List<String> _names(List<RTCRtpCodecCapability> l) => [for (final c in l) '${c.mimeType.substring(6)}${c.sdpFmtpLine == null ? '' : ' ${c.sdpFmtpLine}'}'];

void main() {
  test('VP9 profile 0 first, then hardware H.264 on a phone, then VP8', () {
    expect(_names(videoCodecOrder(_caps, VideoPlatform.android, 8, vp9: true)), [
      'VP9 profile-id=0',
      'H264 level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f',
      'VP8',
      'rtx',
      'red',
    ]);
    expect(_names(videoCodecOrder(_caps, VideoPlatform.windows, 8, vp9: true)).take(3), ['VP9 profile-id=0', 'VP8', 'H264 level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f']);
  });

  test('low-end Android leaves VP9 out (denylist)', () {
    expect(codecDenied('vp9', VideoPlatform.android, 4), isTrue);
    expect(codecDenied('vp9', VideoPlatform.android, 8), isFalse);
    expect(codecDenied('vp9', VideoPlatform.apple, 2), isFalse);
    expect(_names(videoCodecOrder(_caps, VideoPlatform.android, 4, vp9: true)).first, startsWith('H264'));
  });

  test('without a VP9 encoder of the chip: H.264, then VP8, and no VP9 at all', () {
    for (final platform in [VideoPlatform.android, VideoPlatform.apple]) {
      expect(_names(videoCodecOrder(_caps, platform, 8, vp9: false)), [
        'H264 level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f',
        'VP8',
        'rtx',
        'red',
      ]);
    }
  });

  test('VP9 on iPhones and iPads from A13 on, by the machine identifier', () {
    for (final m in ['iPhone12,1', 'iPhone12,8', 'iPhone15,2', 'iPhone17,1', 'iPad12,1', 'iPad13,4', 'iPad16,3']) {
      expect(appleVp9(m), isTrue, reason: m);
    }
    for (final m in ['iPhone10,3', 'iPhone10,6', 'iPhone11,8', 'iPhone8,1', 'iPad8,11', 'iPad11,6', 'iPod9,1', 'x86_64', 'arm64', 'iPhone', '', null]) {
      expect(appleVp9(m), isFalse, reason: '$m');
    }
  });

  test('Android answers for its chip; a phone that does not answer has none', () async {
    TestWidgetsFlutterBinding.ensureInitialized();
    const channel = MethodChannel('dialog/device');
    final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
    messenger.setMockMethodCallHandler(channel, (c) async => c.method == 'hardwareVp9Encoder');
    expect(await vp9OnThisPhone(VideoPlatform.android), isTrue);
    messenger.setMockMethodCallHandler(channel, (c) async => false);
    expect(await vp9OnThisPhone(VideoPlatform.android), isFalse);
    messenger.setMockMethodCallHandler(channel, null);
    expect(await vp9OnThisPhone(VideoPlatform.android), isFalse);
  });

  test('a phone short of memory opens its camera smaller', () {
    addTearDown(() => deviceClassOverride = null);
    Object? asked() => (cameraConstraints()['mandatory']! as Map)['minHeight'];
    expect((captureStep, asked()), (0, '720'));
    deviceClassOverride = DeviceClass.lowMemory;
    expect((captureStep, asked()), (1, '480'));
    expect(cameraConstraints(2)['mandatory'], {'minWidth': '640', 'minHeight': '360', 'minFrameRate': '15'});
    // Already smaller: sent as it is, then in the same sizes as from a large picture.
    expect(videoEncoding(0, screen: false), (scale: 1, fps: 24));
    expect(videoEncoding(1, screen: false), (scale: 1, fps: 24));
    expect(videoEncoding(2, screen: false).fps, 15);
    expect(videoEncoding(2, screen: false).scale, closeTo(2 / 1.5, 1e-9));
    expect(videoEncoding(3, screen: false, capture: 2), (scale: 2, fps: 10));
    // A screen is captured whole everywhere.
    expect(videoEncoding(1, screen: true), (scale: 1, fps: 15));
    expect(videoEncoding(2, screen: true, capture: 0), (scale: 1, fps: 5));
  });

  test('never without a picture codec', () {
    final only = [_c('AV1'), _c('rtx')];
    expect(videoCodecOrder(only, VideoPlatform.apple, 8, vp9: true), same(only));
  });

  group('VideoAdapter', () {
    test('steps down on a bad reading or two weak ones, up with hysteresis', () {
      final a = VideoAdapter();
      expect(a.update(QualityLevel.bad, null, 2000000, nowMs: 0), 1);
      expect(a.update(QualityLevel.poor, 2000000, 2000000, nowMs: 2000), 1);
      expect(a.update(QualityLevel.poor, 2000000, 2000000, nowMs: 4000), 2);
      expect(a.reduced, isTrue);
      var t = 4000;
      while (a.step == 2) {
        a.update(QualityLevel.good, 2000000, 2000000, nowMs: t += 2000);
      }
      expect(t - 4000, greaterThanOrEqualTo(VideoAdapter.holdMs));
      final at = t;
      while (a.step == 1) {
        a.update(QualityLevel.good, 2000000, 2000000, nowMs: t += 2000);
      }
      expect(t - at, greaterThanOrEqualTo(VideoAdapter.upMs));
      expect(a.step, 0);
      expect(a.downs, 2);
      expect(a.deepest, 2);
      expect(a.reducedMs, greaterThan(20000));
    });

    test('too little bandwidth steps down; no room keeps it down', () {
      final a = VideoAdapter();
      a.update(QualityLevel.good, 300000, 2000000, nowMs: 0);
      expect(a.update(QualityLevel.good, 300000, 2000000, nowMs: 2000), 1);
      for (var t = 4000; t < 60000; t += 2000) {
        a.update(QualityLevel.good, cameraSteps[0].need.toDouble(), 2000000, nowMs: t);
      }
      expect(a.step, 1);
    });

    test('"use less data" caps the step without counting as reduced', () {
      final a = VideoAdapter();
      expect(a.update(QualityLevel.good, null, 268000, nowMs: 0), 2);
      expect(a.reduced, isFalse);
      expect(a.downs, 0);
      a.update(QualityLevel.bad, null, 268000, nowMs: 2000);
      expect(a.atBottom, isTrue);
    });

    group('the processor', () {
      const good = QualityLevel.good;
      var t = 0;
      setUp(() => t = 0);
      int read(VideoAdapter a, bool limited) => a.update(good, 2000000, 2000000, cpuLimited: limited, nowMs: t += 2000);

      /// Readings without it until the step changes; how long that took.
      int waitUp(VideoAdapter a) {
        final from = t, step = a.step;
        while (a.step == step && t - from < 600000) {
          read(a, false);
        }
        return t - from;
      }

      test('steps down after three readings in a row, not as a weak connection', () {
        final a = VideoAdapter(capture: 0);
        expect([read(a, true), read(a, true), read(a, false)], [0, 0, 0], reason: 'a moment is nothing');
        expect([read(a, true), read(a, true), read(a, true)], [0, 0, 1]);
        expect((a.reduced, a.downs), (false, 0));
        for (var i = 0; i < 20; i++) {
          read(a, true);
        }
        expect(a.step, 2, reason: 'never to the last step');
      });

      test('back up after a while without it, twice as long when that was too early', () {
        final a = VideoAdapter(capture: 0);
        void down() {
          for (var i = 0; i < 3; i++) {
            read(a, true);
          }
        }

        down();
        expect(a.step, 1);
        expect(waitUp(a), inInclusiveRange(VideoAdapter.cpuUpMs, VideoAdapter.cpuUpMs + 2000));
        down();
        expect(waitUp(a), inInclusiveRange(VideoAdapter.cpuUpMs * 2, VideoAdapter.cpuUpMs * 2 + 2000));
        for (var i = 0; i < 6; i++) {
          down();
          waitUp(a);
        }
        down();
        expect(waitUp(a), lessThanOrEqualTo(VideoAdapter.cpuUpMaxMs + 2000));
        expect(a.step, 0);
      });

      test('a smaller camera starts at its own step and goes back to it', () {
        final a = VideoAdapter(capture: 1);
        expect(read(a, false), 1);
        expect([read(a, true), read(a, true), read(a, true)], [1, 1, 2]);
        waitUp(a);
        expect(a.step, 1);
        final weak = VideoAdapter(capture: 1);
        expect(weak.update(QualityLevel.bad, null, 2000000, nowMs: 0), 2);
        expect(weak.reduced, isTrue);
        for (var t = 2000; t < 60000; t += 2000) {
          weak.update(good, 2000000, 2000000, nowMs: t);
        }
        expect((weak.step, weak.reduced), (1, false));
        expect(VideoAdapter(capture: 2).update(good, null, 2000000, cpuLimited: true, nowMs: 0), 2);
      });
    });
  });

  test('VP9 / H.264 / AV1 formats pass the call checks, the limits still hold', () {
    const fp = 'sha-256 4A:AD:B9:B1:3F:82:18:3B:54:02:12:DF:3E:5D:49:6B:19:E5:7C:AB:3D:B4:0A:3E:4E:A9:66:9F:12:E5:8A:01';
    final formats = [
      (96, 'VP8', ''),
      (98, 'VP9', 'profile-id=0'),
      (100, 'VP9', 'profile-id=2'),
      (102, 'H264', 'level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42001f'),
      (104, 'H264', 'level-asymmetry-allowed=1;packetization-mode=0;profile-level-id=42001f'),
      (112, 'H264', 'level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=640034'),
      (45, 'AV1', 'level-idx=5;profile=0;tier=0'),
      (49, 'H265', 'level-id=180;profile-id=1;tier-flag=0;tx-mode=SRST'),
    ];
    final video = [
      'm=video 9 UDP/TLS/RTP/SAVPF ${[for (final f in formats) '${f.$1} ${f.$1 + 1}'].join(' ')}',
      'a=ice-ufrag:Kq3N',
      'a=ice-pwd:1kJ1iCZ0Wmm0bVjgnvGgZXdr',
      'a=fingerprint:$fp',
      'a=setup:actpass',
      'a=mid:1',
      for (final f in formats) ...[
        'a=rtpmap:${f.$1} ${f.$2}/90000',
        for (final fb in ['goog-remb', 'transport-cc', 'ccm fir', 'nack', 'nack pli']) 'a=rtcp-fb:${f.$1} $fb',
        if (f.$3.isNotEmpty) 'a=fmtp:${f.$1} ${f.$3}',
        'a=rtpmap:${f.$1 + 1} rtx/90000',
        'a=fmtp:${f.$1 + 1} apt=${f.$1}',
      ],
    ].join('\r\n');
    final audio = ['m=audio 9 UDP/TLS/RTP/SAVPF 111', 'a=fingerprint:$fp', 'a=setup:actpass', 'a=mid:0', 'a=rtpmap:111 opus/48000/2'].join('\r\n');
    final offer = 'v=0\r\no=- 1 2 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\na=group:BUNDLE 0 1\r\n$audio\r\n$video\r\n';
    expect(validSdp(offer), isTrue);
    expect(validSdp('$offer${'a=x\r\n' * 4000}'), isFalse);
    expect(validSdp('${offer}m=video 9 UDP/TLS/RTP/SAVPF 96\r\na=mid:2\r\n'), isFalse);
  });
}
