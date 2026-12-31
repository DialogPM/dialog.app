// The order the app starts in (main.dart): the first frame (the splash of app.dart) is drawn
// before anything slow is done, then the core starts, then the platform services (notifications,
// calls, links), and only then the accounts are opened. What needs the `backend` waits for
// [Startup.ready]: until then the screens show the splash and the lifecycle callbacks of app.dart
// only remember whether the app is on screen.
//
// The services come before the accounts because of launches: the notification or call that
// started the app must be known when its account opens ([sessionStarted]).

import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter/scheduler.dart';

import '../services/notifications.dart';
import '../state/push_handling.dart';
import 'nav.dart';

enum StartPhase { starting, ready, failed }

class Startup {
  final phase = ValueNotifier<StartPhase>(StartPhase.starting);

  /// Why the core could not start ([StartPhase.failed]).
  Object? error;

  bool get ready => phase.value == StartPhase.ready;

  void fail(Object e) {
    error = e;
    phase.value = StartPhase.failed;
  }

  /// Runs the start after `runApp`. When [startCore] fails the app says so and nothing else
  /// starts; [startServices] failing costs only the services. [open] opens the accounts.
  Future<void> run({
    required Future<void> Function() startCore,
    required Future<void> Function() startServices,
    required void Function() open,
  }) async {
    await _firstFrame();
    try {
      await startCore();
    } catch (e, st) {
      debugPrint('startup failed: $e\n$st');
      fail(e);
      return;
    }
    try {
      await startServices();
    } catch (e, st) {
      debugPrint('services: $e\n$st');
    }
    phase.value = StartPhase.ready;
    open();
  }

  /// The first frame was drawn; or a moment passed, for a start in the background (a call push
  /// on iOS), where no frame may come.
  static Future<void> _firstFrame() {
    final done = Completer<void>();
    void complete([Object? _]) {
      if (!done.isCompleted) done.complete();
    }

    final timer = Timer(const Duration(milliseconds: 300), complete);
    SchedulerBinding.instance.addPostFrameCallback((_) {
      timer.cancel();
      // After the frame, not inside it: it still has to reach the screen.
      if (!done.isCompleted) Timer.run(complete);
    });
    return done.future;
  }
}

final startup = Startup();

/// An account was opened (state/actions.dart, onSessionStarted): push and permissions, and the
/// conversation of the notification that started the app.
void sessionStarted() {
  unawaited(Notifications.instance.requestPermission());
  unawaited(onPushSessionStarted());
  final launch = Notifications.instance.launchConversation;
  if (launch != null) {
    Notifications.instance.launchConversation = null;
    Future<void>.delayed(const Duration(milliseconds: 300), () => openChatFromNotification(launch));
  }
}
