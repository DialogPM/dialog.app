// Whether the phone has a network, as the system says it (services/network_type.dart). An open
// connection says nothing when the phone loses its networks (airplane mode): the core would only
// notice when an answer does not come. So it is told: without a network it drops its connection
// and is offline at once, and it connects again as soon as there is one (chat-core engine/net.rs
// set_network_available).

import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../app/globals.dart';
import '../services/network_type.dart';
import 'nearby.dart' show nearby;
import 'store.dart';

/// False only when the system said that there is no network.
final networkAvailable = ValueNotifier<bool>(true);

/// Something was heard from the system.
bool _known = false;
Future<void> _telling = Future<void>.value();
ProviderSubscription<bool>? _openSub;

/// Called once at startup, after [startNearby] and before the core starts.
void startNetworkWatch() {
  _known = false;
  networkAvailable.value = true;
  // The core of an account that was just opened has not been told yet.
  _openSub = container.listen(storeProvider.select((s) => s.appState?.ready == true && s.appState?.account != null), (_, open) {
    if (open && _known) _tell();
  });
  NetworkType.watch(networkChanged);
}

void stopNetworkWatch() {
  _openSub?.close();
  _openSub = null;
}

/// The system says whether there is a network; true after true: it is another one.
void networkChanged(bool available) {
  _known = true;
  networkAvailable.value = available;
  nearby?.network(available);
  _tell();
}

/// One after the other, so that the last word is the last one the core hears.
void _tell() {
  final available = networkAvailable.value;
  _telling = _telling.then((_) async {
    try {
      await backend.setNetworkAvailable(available);
    } catch (_) {
      // No account open: told when one is.
    }
  });
}
