// Messages straight between phones over Bluetooth when there is no internet: the glue between
// the native pipe (services/nearby.dart) and the core (chat-core engine/nearby.rs), and what the
// screens show of it (features/nearby).
//
// The core decides everything about the people: who is recognised, what is said to them, which
// links stay. Here only: when the radio runs (the setting is on, an account is open and unlocked,
// the app is on screen, Bluetooth is allowed), which phones to connect to and when to try again,
// and that the bytes of a link reach the core and the radio in order.
//
// Nothing about the other phone is logged.

import 'dart:async';
import 'dart:collection';

import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../app/globals.dart';
import '../core/backend.dart';
import '../core/models.dart';
import '../services/nearby.dart';
import 'events.dart' show appInForeground;
import 'store.dart';

@immutable
class NearbyState {
  const NearbyState({
    this.available = false,
    this.settings = const NearbySettings(),
    this.power,
    this.locationOff = false,
    this.scanNeedsLocation = false,
    this.offline = false,
    this.peers = const [],
  });

  /// An account is open and its core and this phone's platform know the feature.
  final bool available;
  final NearbySettings settings;

  /// "on" | "off" | "unauthorized" | "unsupported"; null: not asked yet.
  final String? power;

  /// Android 11 and older: no phone is found while the phone's Location switch is off.
  final bool locationOff;

  /// Android 11 and older: the permission asked for is the location one.
  final bool scanNeedsLocation;

  /// No connection to the server for a while (not just while one is being made), or no network.
  final bool offline;
  final List<NearbyPeer> peers;

  bool get bluetoothOff => power == 'off' || power == 'unauthorized';

  /// The phone of [c]'s contact is linked: the mark. Also with internet, when what is written
  /// still goes through the server.
  bool isLinked(Conversation c) => _peerOf(c, (p) => p.linked);

  bool _peerOf(Conversation c, bool Function(NearbyPeer p) test) =>
      !c.isGroup && c.bot == null && !c.noteToSelf && c.peerAccountId != null && peers.any((p) => p.accountId == c.peerAccountId && test(p));

  /// What is written in [c] now goes straight to the other phone.
  bool isNear(Conversation c) => _peerOf(c, (p) => p.linked && p.active);

  /// The chat list says something about it: offline, turned on, and the phone can do it.
  bool get shown => available && offline && settings.enabled && (power == 'on' || bluetoothOff);

  NearbyState copyWith({
    bool? available,
    NearbySettings? settings,
    String? power,
    bool? locationOff,
    bool? scanNeedsLocation,
    bool? offline,
    List<NearbyPeer>? peers,
  }) =>
      NearbyState(
        available: available ?? this.available,
        settings: settings ?? this.settings,
        power: power ?? this.power,
        locationOff: locationOff ?? this.locationOff,
        scanNeedsLocation: scanNeedsLocation ?? this.scanNeedsLocation,
        offline: offline ?? this.offline,
        peers: peers ?? this.peers,
      );
}

final nearbyState = ValueNotifier<NearbyState>(const NearbyState());

/// The running glue; null where the platform has no such radio (and in most tests).
NearbyGlue? nearby;

ProviderSubscription<bool>? _openSub;
ProviderSubscription<String>? _connectionSub;

/// Called once at startup, before the core starts.
void startNearby() {
  if (!NearbyRadio.platformSupported) return;
  final glue = nearby = NearbyGlue(radio: NearbyRadio(), backend: backend, visible: appInForeground);
  _openSub = container.listen(
    storeProvider.select((s) => s.appState?.ready == true && s.appState?.account != null && !s.locked),
    (_, open) => glue.session(open),
    fireImmediately: true,
  );
  _connectionSub = container.listen(storeProvider.select((s) => s.connection), (_, c) => glue.connection(c), fireImmediately: true);
}

void stopNearby() {
  _openSub?.close();
  _connectionSub?.close();
  _openSub = null;
  _connectionSub = null;
  nearby?.dispose();
  nearby = null;
}

/// How turning the feature on went.
enum NearbyTurnedOn { yes, refused, unsupported }

/// How long the last bytes for a link may take after the core closed it.
const kNearbyFlush = Duration(seconds: 2);

/// Connections being made at once.
const kNearbyAttempts = 3;

/// An attempt nothing was heard of for this long is forgotten (the native side ends its own
/// after 20 s and says so).
const _attemptLost = Duration(seconds: 45);

/// The same as the connection banner's: connecting for a moment is not "no internet".
const _offlineGrace = Duration(seconds: 5);

const _long = Duration(minutes: 5);
const _minute = Duration(minutes: 1);
const _short = Duration(seconds: 15);
const _shortMax = Duration(minutes: 2);

/// When to connect again to a phone whose link the core closed; null: at the next sighting.
Duration? nearbyRetryAfter(String reason) => switch (reason) {
      // Nobody we know, or someone who misbehaves: not soon.
      'stranger' || 'protocol' || 'contact' => _long,
      // There is another link to it, or too many of them.
      'duplicate' || 'limit' => _minute,
      'settings' || 'stopped' => null,
      _ => _short,
    };

class _Link {
  _Link(this.id, {required this.outgoing, this.peerId});

  final String id;
  final bool outgoing;
  final String? peerId;

  /// What arrived and the core has not been given yet.
  final incoming = Queue<Uint8List>();
  var _wake = Completer<void>();

  /// Closed on the native side.
  bool gone = false;

  /// Closed by the core.
  bool closing = false;

  /// Sends the native side has not answered yet.
  int sending = 0;
  Completer<void>? sent;

  void wake() {
    if (!_wake.isCompleted) _wake.complete();
  }

  Future<void> wait() {
    if (_wake.isCompleted) _wake = Completer<void>();
    return _wake.future;
  }
}

class NearbyGlue {
  NearbyGlue({required this.radio, required this.backend, this._visible = true, DateTime Function()? now}) : _now = now ?? DateTime.now {
    // Before the first link is reported: the core's first bytes go out while it is told of it.
    _subs.addAll([
      backend.onNearbyLinkSend.listen((e) => _send(e.linkId, e.data)),
      backend.onNearbyLinkClose.listen((e) => _coreClosed(e.linkId, e.reason)),
      backend.onNearbyPeers.listen((p) {
        if (_open) _set((s) => s.copyWith(peers: p));
      }),
      backend.onNearbySettingsChanged.listen(_applySettings),
    ]);
  }

  final NearbyRadio radio;
  final Backend backend;
  final DateTime Function() _now;

  final _subs = <StreamSubscription<dynamic>>[];
  StreamSubscription<NearbyEvent>? _radioSub;

  bool _open = false;
  bool _visible;
  bool _disposed = false;
  int _session = 0;
  Timer? _offlineTimer;

  /// The core's last word about the server.
  String _connection = 'connecting';

  /// `start` was called and `stop` was not.
  bool _running = false;
  bool _applying = false;

  final _links = <String, _Link>{};

  /// Connections being made, by peer id, with when they began.
  final _attempts = <String, DateTime>{};
  final _notBefore = <String, DateTime>{};

  /// Attempts in a row that failed.
  final _failures = <String, int>{};

  @visibleForTesting
  bool get running => _running;

  void _set(NearbyState Function(NearbyState s) f) {
    if (!_disposed) nearbyState.value = f(nearbyState.value);
  }

  // --- when it runs ---------------------------------------------------------------------------

  bool get _wanted => _open && _visible && !_disposed && nearbyState.value.settings.enabled;

  /// Not without the permission: on iOS starting the radio is what shows the prompt, which only
  /// the switch may do ([turnOn]). While Bluetooth is off the native side waits for it.
  bool get _shouldRun => _wanted && (nearbyState.value.power == 'on' || nearbyState.value.power == 'off');

  /// An account is open and unlocked, or not anymore.
  void session(bool open) {
    if (open == _open) return;
    _open = open;
    final n = ++_session;
    if (!open) {
      _set((s) => NearbyState(offline: s.offline, power: s.power));
      unawaited(_apply());
      return;
    }
    unawaited(() async {
      try {
        final settings = await backend.getNearbySettings();
        final peers = await backend.getNearbyPeers();
        if (n != _session) return;
        _set((s) => s.copyWith(available: true, settings: settings, peers: peers));
        await _apply(refresh: true);
      } catch (_) {
        // An older core: the feature is not offered.
      }
    }());
  }

  /// The app is on screen, or not anymore: it works in the foreground only.
  void visible(bool visible) {
    _visible = visible;
    // Back on screen: the permission, Bluetooth or the location may have been changed meanwhile.
    unawaited(_apply(refresh: visible));
  }

  void connection(String state) {
    _connection = state;
    if (state == 'online') {
      _offlineTimer?.cancel();
      _offlineTimer = null;
      if (nearbyState.value.offline) _set((s) => s.copyWith(offline: false));
    } else if (!nearbyState.value.offline) {
      _offlineTimer ??= Timer(_offlineGrace, () {
        _offlineTimer = null;
        _set((s) => s.copyWith(offline: true));
      });
    }
  }

  /// The system says whether the phone has a network (state/network.dart): without one there is
  /// nothing to wait for. When one is back the core's connection decides, as always.
  void network(bool available) {
    if (available) {
      if (_connection == 'online') connection(_connection);
      return;
    }
    _offlineTimer?.cancel();
    _offlineTimer = null;
    if (!nearbyState.value.offline) _set((s) => s.copyWith(offline: true));
  }

  void _applySettings(NearbySettings settings) {
    if (!_open) return;
    final turnedOn = settings.enabled && !nearbyState.value.settings.enabled;
    _set((s) => s.copyWith(settings: settings));
    unawaited(_apply(refresh: turnedOn));
  }

  Future<void> _refreshPower() async {
    final String power;
    final bool needs, off;
    try {
      power = await radio.power();
      needs = await radio.scanNeedsLocation();
      off = await radio.locationOff();
    } catch (_) {
      return;
    }
    final found = nearbyState.value.locationOff && !off;
    _set((s) => s.copyWith(power: power, scanNeedsLocation: needs, locationOff: off));
    // Location is back on: a scan begun without it may go on finding nothing.
    if (found && _running && _shouldRun) {
      try {
        await radio.start(scan: false);
        if (_running && _shouldRun) await radio.start();
      } catch (_) {}
    }
  }

  /// Brings the radio to what it should be. [refresh]: ask the phone about Bluetooth first.
  Future<void> _apply({bool refresh = false}) async {
    if (_wanted && (refresh || nearbyState.value.power == null)) {
      _radioSub ??= radio.events.listen(_onRadio, onError: (Object _) {});
      await _refreshPower();
    }
    if (_applying) return; // the loop below sees the change
    _applying = true;
    try {
      while (_shouldRun != _running) {
        if (_running) {
          // Turned off by the user: the core says goodbye on its links first.
          const step = Duration(milliseconds: 50);
          for (var waited = Duration.zero; waited < kNearbyFlush; waited += step) {
            if (!_open || !_visible || _disposed || _shouldRun || _links.isEmpty) break;
            await Future<void>.delayed(step);
          }
          if (_shouldRun) continue;
          await _stop();
        } else {
          _running = true;
          try {
            await radio.start();
          } catch (_) {
            _running = false;
            return; // again at the next change
          }
        }
      }
    } finally {
      _applying = false;
    }
  }

  Future<void> _stop() async {
    _running = false;
    _attempts.clear();
    for (final link in _links.values.toList()) {
      _drop(link);
    }
    if (nearbyState.value.peers.isNotEmpty) _set((s) => s.copyWith(peers: const []));
    try {
      await radio.stop();
    } catch (_) {}
  }

  void dispose() {
    _disposed = true;
    _session++;
    _offlineTimer?.cancel();
    if (_running) unawaited(_stop());
    for (final s in _subs) {
      unawaited(s.cancel());
    }
    unawaited(_radioSub?.cancel());
  }

  // --- what the user does ---------------------------------------------------------------------

  /// Asks for the Bluetooth permission, and turns the feature on when it is given.
  Future<NearbyTurnedOn> turnOn() async {
    var granted = false;
    try {
      granted = await radio.requestPermission();
    } catch (_) {}
    await _refreshPower();
    if (nearbyState.value.power == 'unsupported') return NearbyTurnedOn.unsupported;
    if (!granted) return NearbyTurnedOn.refused;
    _applySettings(await backend.setNearbySettings(enabled: true));
    return NearbyTurnedOn.yes;
  }

  Future<void> turnOff() async => _applySettings(await backend.setNearbySettings(enabled: false));

  Future<void> setVisibility(NearbyVisibility v) async => _applySettings(await backend.setNearbySettings(visibility: v));

  /// Bluetooth is off or not allowed: asks the user for what is missing. False: the phone did
  /// not let us ask, or they refused.
  Future<bool> enableBluetooth() async {
    var ok = false;
    try {
      ok = nearbyState.value.power == 'unauthorized' ? await radio.requestPermission() : await radio.requestEnable();
    } catch (_) {}
    await _apply(refresh: true);
    return ok;
  }

  // --- links ----------------------------------------------------------------------------------

  void _onRadio(NearbyEvent e) {
    switch (e) {
      case NearbyPower(:final power):
        _set((s) => s.copyWith(power: power));
        unawaited(_apply());
      case NearbyFound(:final peerId):
        _found(peerId);
      case NearbyLinkOpen():
        _opened(e);
      case NearbyData(:final linkId, :final data):
        final link = _links[linkId];
        if (link == null || link.closing) return;
        link.incoming.add(data);
        link.wake();
      case NearbyLinkGone():
        _gone(e);
    }
  }

  void _found(String peerId) {
    if (!_running || !_shouldRun) return;
    final now = _now();
    _attempts.removeWhere((_, since) => now.difference(since) > _attemptLost);
    // The ids change every quarter of an hour or so: old ones are never seen again.
    _notBefore.removeWhere((_, at) => !now.isBefore(at));
    if (_failures.length > 200) _failures.clear();
    if (_attempts.containsKey(peerId) || _attempts.length >= kNearbyAttempts) return;
    if (_notBefore.containsKey(peerId) || _links.values.any((l) => l.peerId == peerId)) return;
    _attempts[peerId] = now;
    unawaited(radio.connect(peerId).catchError((Object _) => _failed(peerId)));
  }

  void _failed(String peerId) {
    if (_attempts.remove(peerId) == null) return;
    final n = _failures[peerId] = (_failures[peerId] ?? 0) + 1;
    final wait = _short * (1 << (n - 1).clamp(0, 5));
    _retry(peerId, wait > _shortMax ? _shortMax : wait);
  }

  void _retry(String? peerId, Duration? after) {
    if (peerId != null && after != null) _notBefore[peerId] = _now().add(after);
  }

  void _opened(NearbyLinkOpen e) {
    if (e.outgoing) _attempts.remove(e.peerId);
    if (!_running) {
      unawaited(radio.close(e.linkId).catchError((Object _) {}));
      return;
    }
    final link = _links[e.linkId] = _Link(e.linkId, outgoing: e.outgoing, peerId: e.peerId);
    unawaited(_feed(link));
  }

  /// Everything the core is told about one link, one call after the other: that it opened, what
  /// arrives, that it closed.
  Future<void> _feed(_Link link) async {
    var accepted = false;
    try {
      accepted = await backend.nearbyLinkOpened(link.id, outgoing: link.outgoing);
    } catch (_) {}
    if (!accepted) {
      if (link.gone || link.closing) return;
      _retry(link.peerId, _minute);
      return _hangUp(link);
    }
    _failures.remove(link.peerId);
    while (!link.closing) {
      if (link.incoming.isNotEmpty) {
        try {
          await backend.nearbyLinkData(link.id, link.incoming.removeFirst());
        } catch (_) {
          // A stream with a hole is worth nothing.
          link.incoming.clear();
          if (!link.gone) unawaited(_hangUp(link));
        }
      } else if (link.gone) {
        break;
      } else {
        await link.wait();
      }
    }
    if (link.closing) return;
    try {
      await backend.nearbyLinkClosed(link.id);
    } catch (_) {}
  }

  void _send(String linkId, Uint8List data) {
    final link = _links[linkId];
    if (link == null) return;
    link.sending++;
    unawaited(radio.send(linkId, data).then((_) => true, onError: (Object _) => false).then((ok) {
      link.sending--;
      if (link.sending == 0 && link.sent?.isCompleted == false) link.sent!.complete();
      if (ok || link.gone || link.closing) return;
      _retry(link.peerId, _short);
      unawaited(_hangUp(link));
    }));
  }

  void _coreClosed(String linkId, String reason) {
    final link = _links[linkId];
    if (link == null || link.closing) return;
    link.closing = true;
    link.wake();
    _retry(link.peerId, nearbyRetryAfter(reason));
    unawaited(() async {
      if (link.sending > 0) {
        link.sent = Completer<void>();
        await link.sent!.future.timeout(kNearbyFlush, onTimeout: () {});
      }
      if (!link.gone) await _hangUp(link);
    }());
  }

  void _gone(NearbyLinkGone e) {
    final off = e.reason == 'stopped' || e.reason == 'bluetooth_off';
    final link = _links[e.linkId];
    if (link != null) {
      if (!link.closing && !off) _retry(link.peerId, _short);
      _drop(link);
    } else if (e.peerId != null && e.reason != 'local') {
      // An attempt that never became a link ("local": one we closed ourselves).
      off ? _attempts.remove(e.peerId) : _failed(e.peerId!);
    }
  }

  /// Forgets a link; its [_feed] tells the core.
  void _drop(_Link link) {
    if (link.gone) return;
    link.gone = true;
    _links.remove(link.id);
    link.wake();
  }

  Future<void> _hangUp(_Link link) async {
    _drop(link);
    try {
      await radio.close(link.id);
    } catch (_) {}
  }
}
