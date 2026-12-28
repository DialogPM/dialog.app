// Where the sound of a call goes (1:1 and group calls): the earpiece, the loudspeaker, a
// Bluetooth headset or wired headphones. The call screens show the routes there are right now
// and the one in use (features/calls/audio_output.dart).
//
// Native side, channel "dialog/audio_route":
// - Android: android/app/src/main/kotlin/pm/dialog/chat/AudioRoutes.kt (AudioManager). It owns
//   the call's audio mode and focus from begin() to end(); flutter_webrtc's own audio routing is
//   turned off (DialogActivity.kt), otherwise both would switch the output on every headset
//   event.
// - iOS: AudioRoutes in ios/Runner/AppDelegate.swift (AVAudioSession). CallKit activates the
//   session; only the route is chosen here.
// Elsewhere (and when the channel is missing) only earpiece / speaker exist, switched through
// flutter_webrtc as before.
//
// A headset connected during the call takes the sound; when it goes away the sound returns to
// the earpiece or the loudspeaker, whichever was chosen last. The rules are the pure functions
// at the top (test/audio_route_test.dart).

import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter_webrtc/flutter_webrtc.dart' show Helper;

enum AudioRouteKind { earpiece, speaker, bluetooth, wired }

@immutable
class AudioRoute {
  const AudioRoute(this.kind, {this.id = '', this.name = ''});

  final AudioRouteKind kind;
  /// The system's id of the device (Android: AudioDeviceInfo id; iOS: port UID); empty for the
  /// built-in ones.
  final String id;
  /// The device's own name (a Bluetooth headset's), empty when the system does not give one.
  final String name;

  /// A headset: it takes the sound when it is connected.
  bool get external => kind == AudioRouteKind.bluetooth || kind == AudioRouteKind.wired;

  static AudioRoute? fromMap(Object? m) {
    if (m is! Map) return null;
    final kind = switch (m['kind']) {
      'earpiece' => AudioRouteKind.earpiece,
      'speaker' => AudioRouteKind.speaker,
      'bluetooth' => AudioRouteKind.bluetooth,
      'wired' => AudioRouteKind.wired,
      _ => null,
    };
    if (kind == null) return null;
    return AudioRoute(kind, id: (m['id'] as String?) ?? '', name: ((m['name'] as String?) ?? '').trim());
  }

  Map<String, String> toMap() => {'kind': kind.name, 'id': id, 'name': name};

  /// The same device (the name may arrive later, once Bluetooth may be read).
  bool same(AudioRoute other) => kind == other.kind && id == other.id;

  @override
  bool operator ==(Object other) => other is AudioRoute && other.kind == kind && other.id == id && other.name == name;

  @override
  int get hashCode => Object.hash(kind, id, name);

  @override
  String toString() => 'AudioRoute(${kind.name}, $id, $name)';
}

@immutable
class AudioRoutesState {
  const AudioRoutesState({this.available = const [], this.current});

  /// For display: deduplicated, in [sortAudioRoutes] order.
  final List<AudioRoute> available;
  /// Where the sound goes now (as the system reports it).
  final AudioRoute? current;

  /// More than the two built-in choices: the call screens open the list instead of toggling.
  bool get hasExternal => available.any((r) => r.external);

  /// The phone is held at the ear (the proximity sensor darkens the screen then).
  bool get atEar => current?.kind == AudioRouteKind.earpiece;
}

// --- pure rules ------------------------------------------------------------------------------

const _order = [AudioRouteKind.earpiece, AudioRouteKind.speaker, AudioRouteKind.wired, AudioRouteKind.bluetooth];

/// The routes as the list shows them: built-in ones first, then headsets; each device once
/// (iOS lists a Bluetooth headset both as a microphone and as an output; Android may list a
/// wired headset as headset and as headphones). Within a kind the system's order is kept.
List<AudioRoute> sortAudioRoutes(Iterable<AudioRoute> routes) {
  final out = <AudioRoute>[];
  for (final r in routes) {
    final dup = out.indexWhere((o) =>
        o.kind == r.kind &&
        (o.id == r.id ||
            // Built-in routes exist once; a headset seen twice has the same name.
            !r.external ||
            (r.name.isNotEmpty && o.name == r.name) ||
            // Only one wired headset can be plugged in.
            r.kind == AudioRouteKind.wired));
    if (dup < 0) {
      out.add(r);
    } else if (out[dup].name.isEmpty && r.name.isNotEmpty) {
      out[dup] = AudioRoute(out[dup].kind, id: out[dup].id, name: r.name);
    }
  }
  final indexed = [for (var i = 0; i < out.length; i++) (i, out[i])];
  indexed.sort((a, b) {
    final k = _order.indexOf(a.$2.kind).compareTo(_order.indexOf(b.$2.kind));
    return k != 0 ? k : a.$1.compareTo(b.$1);
  });
  return [for (final e in indexed) e.$2];
}

/// The first headset: Bluetooth before wired (as the system itself prefers).
AudioRoute? _headset(List<AudioRoute> routes) =>
    routes.where((r) => r.kind == AudioRouteKind.bluetooth).firstOrNull ??
    routes.where((r) => r.kind == AudioRouteKind.wired).firstOrNull;

/// The built-in choice: the loudspeaker or the earpiece (whichever exists when the other does
/// not: a tablet has no earpiece).
AudioRoute? builtInRoute(List<AudioRoute> routes, {required bool speaker}) {
  final want = speaker ? AudioRouteKind.speaker : AudioRouteKind.earpiece;
  final other = speaker ? AudioRouteKind.earpiece : AudioRouteKind.speaker;
  return routes.where((r) => r.kind == want).firstOrNull ?? routes.where((r) => r.kind == other).firstOrNull;
}

/// Where a call's sound starts: a headset connected at the start, otherwise the loudspeaker
/// ([speaker]: video calls and group calls) or the earpiece.
AudioRoute? initialAudioRoute(List<AudioRoute> routes, {required bool speaker}) =>
    _headset(routes) ?? builtInRoute(routes, speaker: speaker);

/// What to switch to when the list of routes changes from [before] to [after]; null: leave it.
/// [current]: where the sound went before the change; [speaker]: the built-in choice to return
/// to (the user's last one).
///
/// - A headset connected now takes the sound.
/// - The device in use went away: another headset still there, otherwise the built-in choice.
/// - Anything else (a device that was not in use went away) changes nothing.
AudioRoute? autoAudioRoute({
  required List<AudioRoute> before,
  required List<AudioRoute> after,
  required AudioRoute? current,
  required bool speaker,
}) {
  final added = [for (final r in after) if (r.external && !before.any(r.same)) r];
  final connected = _headset(added);
  if (connected != null) return connected;
  if (current != null && !after.any(current.same)) {
    return _headset(after) ?? builtInRoute(after, speaker: speaker);
  }
  return null;
}

/// The built-in routes when the platform tells nothing (no channel): both, as before.
const fallbackAudioRoutes = [AudioRoute(AudioRouteKind.earpiece), AudioRoute(AudioRouteKind.speaker)];

// --- the controller ---------------------------------------------------------------------------

class AudioOutput {
  AudioOutput._();

  static final instance = AudioOutput._();

  static const _channel = MethodChannel('dialog/audio_route');

  /// What the call screens show.
  final state = ValueNotifier<AudioRoutesState>(const AudioRoutesState());

  /// A call's audio is being routed (between [begin] and [end]).
  bool _active = false;
  /// The native side answers (false: earpiece / speaker through flutter_webrtc).
  bool _native = true;
  bool _listening = false;
  /// The built-in choice to return to when a headset goes away.
  bool _speaker = false;
  /// The route last asked for (also what the fallback reports as current).
  AudioRoute? _chosen;

  bool get active => _active;

  /// The proximity sensor applies (voice call held at the ear).
  bool get atEar => state.value.atEar;

  void _listen() {
    if (_listening) return;
    _listening = true;
    _channel.setMethodCallHandler((call) async {
      if (call.method == 'changed') _onNative(call.arguments);
      return null;
    });
  }

  Future<Object?> _invoke(String method, [Object? args]) async {
    if (!_native) return null;
    try {
      _listen();
      return await _channel.invokeMethod<Object?>(method, args);
    } on MissingPluginException {
      _native = false;
    } catch (e) {
      debugPrint('audio route $method: $e');
    }
    return null;
  }

  /// The call's media has started: the sound goes to a headset if one is connected, otherwise
  /// to the loudspeaker ([speaker]) or the earpiece. A call that continues as a group call
  /// keeps the route it had (the second call is a no-op).
  Future<void> begin({required bool speaker}) async {
    if (_active) return;
    _active = true;
    _speaker = speaker;
    final reply = await _invoke('start');
    if (!_active) return;
    final parsed = _parse(reply);
    final routes = parsed?.$1 ?? fallbackAudioRoutes;
    final route = initialAudioRoute(routes, speaker: speaker);
    state.value = AudioRoutesState(available: routes, current: parsed?.$2);
    if (route != null) await _apply(route);
  }

  /// No call left: the system's audio returns to normal.
  Future<void> end() async {
    if (!_active) return;
    _active = false;
    _chosen = null;
    state.value = const AudioRoutesState();
    await _invoke('stop');
  }

  /// The user picked [route] in the list (or toggled the loudspeaker).
  Future<void> select(AudioRoute route) async {
    if (!_active) return;
    if (!route.external) _speaker = route.kind == AudioRouteKind.speaker;
    await _apply(route);
  }

  /// Earpiece <-> loudspeaker (the button when no headset is connected).
  Future<void> toggleSpeaker() async {
    final s = state.value;
    final onSpeaker = s.current?.kind == AudioRouteKind.speaker;
    final route = builtInRoute(s.available, speaker: !onSpeaker);
    if (route != null) await select(route);
  }

  /// The camera was turned on in a voice call: the phone is held in front of the face now, so
  /// the loudspeaker, unless a headset has the sound.
  Future<void> preferSpeaker() async {
    if (!_active) return;
    _speaker = true;
    final s = state.value;
    if (s.current?.external ?? false) return;
    final route = builtInRoute(s.available, speaker: true);
    if (route != null) await _apply(route);
  }

  /// The audio session starts with the media (the connection is up): the chosen route again.
  Future<void> reapply() async {
    final route = _chosen;
    if (_active && route != null) await _apply(route);
  }

  Future<void> _apply(AudioRoute route) async {
    _chosen = route;
    if (_native) {
      final reply = await _invoke('select', route.toMap());
      if (_native) {
        if (reply != null) _onNative(reply, auto: false);
        return;
      }
    }
    // No channel: the two built-in routes through flutter_webrtc.
    state.value = AudioRoutesState(available: fallbackAudioRoutes, current: route);
    try {
      await Helper.setSpeakerphoneOn(route.kind == AudioRouteKind.speaker);
    } catch (e) {
      debugPrint('speakerphone: $e');
    }
  }

  static (List<AudioRoute>, AudioRoute?)? _parse(Object? m) {
    if (m is! Map) return null;
    final list = m['routes'];
    final routes = sortAudioRoutes([
      if (list is List)
        for (final r in list) ?AudioRoute.fromMap(r),
    ]);
    final current = AudioRoute.fromMap(m['current']);
    // The current device as listed (with its name).
    final listed = current == null ? null : routes.where(current.same).firstOrNull;
    return (routes, listed ?? current);
  }

  /// A report of the native side: [auto] (a device came or went, or the system moved the sound)
  /// may switch the route by [autoAudioRoute].
  void _onNative(Object? m, {bool auto = true}) {
    if (!_active) return;
    final parsed = _parse(m);
    if (parsed == null) return;
    final (routes, current) = parsed;
    final before = state.value;
    state.value = AudioRoutesState(available: routes, current: current);
    if (!auto) return;
    final next = autoAudioRoute(before: before.available, after: routes, current: before.current, speaker: _speaker);
    if (next != null && !(current != null && current.same(next))) unawaited(_apply(next));
  }
}

final audioOutput = AudioOutput.instance;
