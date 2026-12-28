// Live locations of ours (crates/chat-core/src/engine/live_location.rs): which run, and this
// phone's positions for those it started.
//
// Foreground only. Positions are read and sent while the app is open; when it goes to the
// background the position stream stops (it pauses: the others see "updated N min ago" age),
// and it resumes when the app comes back, until the chosen end. Sending in the background
// would need, on Android, a foreground service of type "location" (the
// FOREGROUND_SERVICE_LOCATION permission, which AndroidManifest.xml removes today, a
// persistent notification and the Play Console declaration of that foreground service type
// and of background location) and, on iOS, the "location" background mode in Info.plist with
// its App Store review justification. None of that is declared: see docs/API.md "Live
// locations" for what turning it on would take.
//
// The core throttles what is sent (10 s apart and 30 m moved, or every 5 minutes); the stream
// here asks for positions every 10 m, and the last one is offered again every minute so that
// a phone standing still still says it is there.

import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:geolocator/geolocator.dart';

import '../app/globals.dart';
import '../core/models.dart';
import 'actions.dart';
import 'events.dart' show appInForeground;

/// Our live locations still running (on any of our devices).
final liveLocations = ValueNotifier<List<ActiveLiveLocation>>(const []);

/// Choices of how long a live location runs (seconds).
const liveDurations = [15 * 60, 3600, 8 * 3600];

StreamSubscription<Position>? _stream;
StreamSubscription<List<ActiveLiveLocation>>? _events;
Timer? _tick;
Position? _last;

/// Called once the core runs (state/events.dart).
void startLiveLocations() {
  _events ??= backend.onLiveLocations.listen(_apply);
  _tick ??= Timer.periodic(const Duration(minutes: 1), (_) => _onTick());
  unawaited(refreshLiveLocations());
}

Future<void> refreshLiveLocations() async {
  try {
    _apply(await backend.liveLocationsActive());
  } catch (_) {
    // Not logged in yet.
  }
}

void _apply(List<ActiveLiveLocation> list) {
  final now = DateTime.now().millisecondsSinceEpoch;
  liveLocations.value = list.where((a) => a.until > now).toList();
  _sync();
}

List<ActiveLiveLocation> get _mine => liveLocations.value.where((a) => a.thisDevice).toList();

/// The app came to the foreground or left it (app.dart).
void liveLocationsVisible(bool visible) => _sync();

/// Starts or stops this phone's position stream: on while the app is in the foreground and a
/// live location started here runs.
void _sync() {
  if (_mine.isEmpty || !appInForeground) {
    unawaited(_stream?.cancel());
    _stream = null;
    return;
  }
  _stream ??= Geolocator.getPositionStream(
    locationSettings: const LocationSettings(accuracy: LocationAccuracy.high, distanceFilter: 10),
  ).listen(_onPosition, onError: (Object e) {
    debugPrint('live location: $e');
    _stream = null;
  });
}

void _onTick() {
  final now = DateTime.now().millisecondsSinceEpoch;
  if (liveLocations.value.any((a) => a.until <= now)) _apply(liveLocations.value);
  final p = _last;
  if (p != null && appInForeground) unawaited(_send(p));
}

Future<void> _onPosition(Position p) async {
  _last = p;
  await _send(p);
}

Future<void> _send(Position p) async {
  for (final a in _mine) {
    try {
      await backend.liveLocationUpdate(a.messageId, p.latitude, p.longitude, accuracy: p.accuracy);
    } catch (e) {
      // Ended (stopped on another device, expired, deleted): the list says so.
      debugPrint('live location update: $e');
      await refreshLiveLocations();
    }
  }
}

/// The current position (access asked for if needed), or null when it cannot be read.
Future<Position?> _position() async {
  try {
    if (!await Geolocator.isLocationServiceEnabled()) return null;
    var perm = await Geolocator.checkPermission();
    if (perm == LocationPermission.denied) perm = await Geolocator.requestPermission();
    if (perm == LocationPermission.denied || perm == LocationPermission.deniedForever) return null;
    return await Geolocator.getCurrentPosition(
      locationSettings: const LocationSettings(accuracy: LocationAccuracy.high, timeLimit: Duration(seconds: 15)),
    );
  } catch (_) {
    return null;
  }
}

/// Starts sharing this phone's position live with a chat. Returns false when the position
/// cannot be read (location off, or access denied).
Future<bool> startLiveLocation(String conversationId, int durationSecs, {bool silent = false}) async {
  final p = await _position();
  if (p == null) return false;
  final m = await attempt(() => backend.liveLocationStart(conversationId, p.latitude, p.longitude, accuracy: p.accuracy, durationSecs: durationSecs, silent: silent));
  if (m == null) return true;
  store.upsertMessage(m);
  _last = p;
  await refreshLiveLocations();
  return true;
}

/// Stops one of our live locations (from any of our devices).
Future<void> stopLiveLocation(String messageId, {bool keepLast = false}) async {
  final m = await attempt(() => backend.liveLocationStop(messageId, keepLast: keepLast));
  if (m != null) store.upsertMessage(m);
  await refreshLiveLocations();
}
