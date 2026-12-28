import 'package:flutter_test/flutter_test.dart';
import 'package:chatapp/core/backend.dart' show LowData;
import 'package:chatapp/state/call_audio.dart';

const _chrome = 'v=0\r\n'
    'm=audio 9 UDP/TLS/RTP/SAVPF 111 63 9 0\r\n'
    'a=rtpmap:111 opus/48000/2\r\n'
    'a=fmtp:111 minptime=10;useinbandfec=0\r\n'
    'a=rtpmap:63 red/48000/2\r\n'
    'a=fmtp:63 111/111\r\n'
    'm=video 9 UDP/TLS/RTP/SAVPF 96 97\r\n'
    'a=rtpmap:97 red/90000\r\n';

void main() {
  test('prefers RED and turns on Opus FEC in audio only (same as the desktop app)', () {
    final out = tuneAudioSdp(_chrome);
    expect(out, contains('m=audio 9 UDP/TLS/RTP/SAVPF 63 111 9 0\r\n'));
    expect(out, contains('a=fmtp:111 minptime=10;useinbandfec=1;usedtx=1;maxaveragebitrate=32000;cbr=1\r\na=ptime:60\r\na=maxptime:120\r\n'));
    expect(out, contains('m=video 9 UDP/TLS/RTP/SAVPF 96 97\r\n'));
    expect(tuneAudioSdp(out), out);
  });

  test('adds missing lines, leaves SDPs without Opus alone', () {
    final out = tuneAudioSdp('v=0\nm=audio 9 RTP/SAVPF 111 63\na=rtpmap:111 opus/48000/2\na=rtpmap:63 red/48000/2\n');
    expect(out, contains('m=audio 9 RTP/SAVPF 63 111\n'));
    expect(out, contains('a=rtpmap:111 opus/48000/2\na=fmtp:111 minptime=10;useinbandfec=1;usedtx=1;maxaveragebitrate=32000;cbr=1\na=ptime:60\na=maxptime:120\n'));
    expect(out, contains('a=rtpmap:63 red/48000/2\na=fmtp:63 111/111\n'));
    const noOpus = 'v=0\nm=audio 9 RTP/SAVPF 0\na=rtpmap:0 PCMU/8000\n';
    expect(tuneAudioSdp(noOpus), noOpus);
  });

  test("replaces the stack's own Opus values and keeps the others", () {
    const sdp = 'v=0\nm=audio 9 RTP/SAVPF 111\na=rtpmap:111 opus/48000/2\n'
        'a=fmtp:111 stereo=1;maxaveragebitrate=510000;cbr=0;usedtx=0\na=ptime:20\na=maxptime:40\n';
    final out = tuneAudioSdp(sdp);
    expect(out, contains('a=fmtp:111 stereo=1;useinbandfec=1;usedtx=1;maxaveragebitrate=32000;cbr=1\na=ptime:60\na=maxptime:120\n'));
    expect('a=ptime:'.allMatches(out).length, 1);
    expect('a=maxptime:'.allMatches(out).length, 1);
    expect(tuneAudioSdp(out), out);
  });

  test('bitrate caps: less data, relay, normal', () {
    expect(peerBitrateCap(LowData.always, cellular: false, relayed: false), 300000);
    expect(peerBitrateCap(LowData.mobile, cellular: true, relayed: false), 300000);
    expect(peerBitrateCap(LowData.mobile, cellular: false, relayed: false), 2000000);
    expect(peerBitrateCap(LowData.mobile, cellular: false, relayed: true), 1000000);
    expect(peerBitrateCap(LowData.never, cellular: true, relayed: false), 2000000);
    expect(peerBitrateCap(LowData.always, cellular: false, relayed: true), 300000);
    expect(senderBitrates(['audio', 'video'], const SenderCaps(audio: 32000, total: 300000)), [32000, 268000]);
    expect(senderBitrates(['audio', 'video', 'video'], const SenderCaps(audio: 16000, total: 2000000)), [16000, 992000, 992000]);
    expect(senderBitrates(['audio'], const SenderCaps(audio: 32000, total: 300000)), [32000]);
  });

  test('the voice goes down under congestion and back up after 6 s of good connection', () {
    final a = AudioBitrate();
    expect(a.update(QualityLevel.good, 0), audioMaxBitrate);
    expect(a.update(QualityLevel.poor, 2000), 28000);
    expect(a.update(QualityLevel.poor, 4000), 24000);
    expect(a.update(QualityLevel.bad, 6000), audioMinBitrate);
    expect(a.update(QualityLevel.poor, 8000), audioMinBitrate);
    expect(a.update(QualityLevel.good, 10000), audioMinBitrate);
    expect(a.update(QualityLevel.good, 14000), audioMinBitrate);
    expect(a.update(QualityLevel.poor, 15000), audioMinBitrate, reason: 'a weak moment starts the wait again');
    expect(a.update(QualityLevel.good, 16000), audioMinBitrate);
    expect(a.update(QualityLevel.good, 22000), audioMaxBitrate);
  });

  test('grades loss and round trip', () {
    expect(classifyQuality(0.01, 0.1), QualityLevel.good);
    expect(classifyQuality(0.05, 0.1), QualityLevel.poor);
    expect(classifyQuality(0.2, null), QualityLevel.bad);
    expect(classifyQuality(0, 0.5), QualityLevel.poor);
  });
}
