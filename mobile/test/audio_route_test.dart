import 'package:flutter_test/flutter_test.dart';
import 'package:chatapp/state/audio_route.dart';

const _ear = AudioRoute(AudioRouteKind.earpiece);
const _spk = AudioRoute(AudioRouteKind.speaker);
const _bt = AudioRoute(AudioRouteKind.bluetooth, id: '7', name: 'Buds');
const _bt2 = AudioRoute(AudioRouteKind.bluetooth, id: '9', name: 'Car');
const _wired = AudioRoute(AudioRouteKind.wired, id: '3');

void main() {
  group('sortAudioRoutes', () {
    test('built-in routes first, then headsets, each device once', () {
      final out = sortAudioRoutes([
        _bt,
        _spk,
        _wired,
        _ear,
        // The same headset again (iOS: as microphone and as output), and a second listing of
        // the wired headset (headset and headphones).
        const AudioRoute(AudioRouteKind.bluetooth, id: 'other-port', name: 'Buds'),
        const AudioRoute(AudioRouteKind.wired, id: '4'),
        _spk,
      ]);
      expect(out, [_ear, _spk, _wired, _bt]);
    });

    test('keeps two different headsets in the system order, and a name that arrives later', () {
      expect(sortAudioRoutes([_bt2, _bt]), [_bt2, _bt]);
      final out = sortAudioRoutes([const AudioRoute(AudioRouteKind.bluetooth, id: '7'), _bt]);
      expect(out, [_bt]);
    });
  });

  group('initialAudioRoute', () {
    test('voice calls at the ear, video calls on the loudspeaker', () {
      expect(initialAudioRoute([_ear, _spk], speaker: false), _ear);
      expect(initialAudioRoute([_ear, _spk], speaker: true), _spk);
    });

    test('a headset connected at the start takes the sound, Bluetooth before wired', () {
      expect(initialAudioRoute([_ear, _spk, _wired], speaker: true), _wired);
      expect(initialAudioRoute([_ear, _spk, _wired, _bt], speaker: false), _bt);
    });

    test('no earpiece (tablet): the loudspeaker', () {
      expect(initialAudioRoute([_spk], speaker: false), _spk);
      expect(initialAudioRoute(const [], speaker: false), isNull);
    });
  });

  group('autoAudioRoute', () {
    test('a headset connected during the call takes the sound', () {
      expect(autoAudioRoute(before: [_ear, _spk], after: [_ear, _spk, _bt], current: _spk, speaker: true), _bt);
      expect(autoAudioRoute(before: [_ear, _spk], after: [_spk, _wired], current: _ear, speaker: false), _wired);
      // Both at once: Bluetooth.
      expect(autoAudioRoute(before: [_ear, _spk], after: [_spk, _wired, _bt], current: _ear, speaker: false), _bt);
      // Another headset while one is in use: the new one.
      expect(autoAudioRoute(before: [_ear, _spk, _bt], after: [_ear, _spk, _bt, _bt2], current: _bt, speaker: false), _bt2);
    });

    test('the headset in use goes away: back to the last built-in choice', () {
      expect(autoAudioRoute(before: [_ear, _spk, _bt], after: [_ear, _spk], current: _bt, speaker: true), _spk);
      expect(autoAudioRoute(before: [_ear, _spk, _bt], after: [_ear, _spk], current: _bt, speaker: false), _ear);
      expect(autoAudioRoute(before: [_spk, _wired], after: [_ear, _spk], current: _wired, speaker: false), _ear);
    });

    test('the headset in use goes away while another is still connected: that one', () {
      expect(autoAudioRoute(before: [_spk, _wired, _bt], after: [_spk, _wired], current: _bt, speaker: true), _wired);
    });

    test('nothing to do when the device in use stays', () {
      // A headset the user moved away from goes away: the loudspeaker stays.
      expect(autoAudioRoute(before: [_ear, _spk, _bt], after: [_ear, _spk], current: _spk, speaker: false), isNull);
      // Only a name became readable.
      expect(
        autoAudioRoute(
          before: [_ear, _spk, const AudioRoute(AudioRouteKind.bluetooth, id: '7')],
          after: [_ear, _spk, _bt],
          current: _bt,
          speaker: false,
        ),
        isNull,
      );
      expect(autoAudioRoute(before: [_ear, _spk], after: [_ear, _spk], current: _ear, speaker: true), isNull);
      // The route was not known yet.
      expect(autoAudioRoute(before: const [], after: [_ear, _spk], current: null, speaker: false), isNull);
    });
  });

  test('state: list or toggle, and when the phone is at the ear', () {
    expect(const AudioRoutesState(available: [_ear, _spk], current: _ear).hasExternal, isFalse);
    expect(const AudioRoutesState(available: [_ear, _spk, _bt], current: _ear).hasExternal, isTrue);
    expect(const AudioRoutesState(available: [_ear, _spk], current: _ear).atEar, isTrue);
    expect(const AudioRoutesState(available: [_ear, _spk, _bt], current: _bt).atEar, isFalse);
    expect(const AudioRoutesState().atEar, isFalse);
  });

  test('reads the native maps', () {
    expect(AudioRoute.fromMap({'kind': 'bluetooth', 'id': '7', 'name': ' Buds '}), _bt);
    expect(AudioRoute.fromMap({'kind': 'earpiece'}), _ear);
    expect(AudioRoute.fromMap({'kind': 'hdmi'}), isNull);
    expect(AudioRoute.fromMap(null), isNull);
    expect(AudioRoute.fromMap(_bt.toMap()), _bt);
  });
}
