import 'package:chatapp/state/call_audio.dart';
import 'package:chatapp/state/call_checks.dart';
import 'package:chatapp/state/call_video.dart';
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
    expect(_names(videoCodecOrder(_caps, VideoPlatform.android, 8)), [
      'VP9 profile-id=0',
      'H264 level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f',
      'VP8',
      'rtx',
      'red',
    ]);
    expect(_names(videoCodecOrder(_caps, VideoPlatform.windows, 8)).take(3), ['VP9 profile-id=0', 'VP8', 'H264 level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f']);
  });

  test('low-end Android leaves VP9 out (denylist)', () {
    expect(codecDenied('vp9', VideoPlatform.android, 4), isTrue);
    expect(codecDenied('vp9', VideoPlatform.android, 8), isFalse);
    expect(codecDenied('vp9', VideoPlatform.apple, 2), isFalse);
    expect(_names(videoCodecOrder(_caps, VideoPlatform.android, 4)).first, startsWith('H264'));
  });

  test('never without a picture codec', () {
    final only = [_c('AV1'), _c('rtx')];
    expect(videoCodecOrder(only, VideoPlatform.apple, 8), same(only));
  });

  group('VideoAdapter', () {
    test('steps down on a bad reading or two weak ones, up with hysteresis', () {
      final a = VideoAdapter();
      expect(a.update(QualityLevel.bad, null, 2000000, 0), 1);
      expect(a.update(QualityLevel.poor, 2000000, 2000000, 2000), 1);
      expect(a.update(QualityLevel.poor, 2000000, 2000000, 4000), 2);
      expect(a.reduced, isTrue);
      var t = 4000;
      while (a.step == 2) {
        a.update(QualityLevel.good, 2000000, 2000000, t += 2000);
      }
      expect(t - 4000, greaterThanOrEqualTo(VideoAdapter.holdMs));
      final at = t;
      while (a.step == 1) {
        a.update(QualityLevel.good, 2000000, 2000000, t += 2000);
      }
      expect(t - at, greaterThanOrEqualTo(VideoAdapter.upMs));
      expect(a.step, 0);
      expect(a.downs, 2);
      expect(a.deepest, 2);
      expect(a.reducedMs, greaterThan(20000));
    });

    test('too little bandwidth steps down; no room keeps it down', () {
      final a = VideoAdapter();
      a.update(QualityLevel.good, 300000, 2000000, 0);
      expect(a.update(QualityLevel.good, 300000, 2000000, 2000), 1);
      for (var t = 4000; t < 60000; t += 2000) {
        a.update(QualityLevel.good, cameraSteps[0].need.toDouble(), 2000000, t);
      }
      expect(a.step, 1);
    });

    test('"use less data" caps the step without counting as reduced', () {
      final a = VideoAdapter();
      expect(a.update(QualityLevel.good, null, 268000, 0), 2);
      expect(a.reduced, isFalse);
      expect(a.downs, 0);
      a.update(QualityLevel.bad, null, 268000, 2000);
      expect(a.atBottom, isTrue);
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
