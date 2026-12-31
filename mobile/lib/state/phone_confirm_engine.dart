// The phone confirmation of the core (crates/chat-core/src/engine/phone_confirm.rs) as
// [PhoneConfirmSource].

import 'dart:async';

import 'package:flutter/foundation.dart';

import '../core/backend.dart';
import '../core/models.dart';
import '../l10n/i18n.dart';
import 'phone_confirm.dart';

/// How the confirmation of [phone] is doing, from what the server says.
PhoneConfirmStatus phoneConfirmStatusFrom(PhoneConfirmProgress p, String phone) {
  if (p.pending) {
    return switch (p.problem) {
      'other_number' => PhoneConfirmStatus.otherNumber,
      'no_number' => PhoneConfirmStatus.noNumber,
      _ => PhoneConfirmStatus.pending,
    };
  }
  // The code no longer waits: it was used, or its time passed.
  return p.verifiedPhone == phone ? PhoneConfirmStatus.confirmed : PhoneConfirmStatus.expired;
}

class EnginePhoneConfirmSource implements PhoneConfirmSource {
  EnginePhoneConfirmSource(this._backend) {
    _sub = _backend.onPhoneConfirmed.listen((phone) {
      if (phone == _phone) _status.value = PhoneConfirmStatus.confirmed;
    });
  }

  final Backend _backend;
  late final StreamSubscription<String> _sub;
  final _status = ValueNotifier<PhoneConfirmStatus?>(null);

  /// The number of the last [start], until [cancel].
  String? _phone;

  /// Counts [start] and [cancel]: an answer about an earlier code is dropped.
  int _round = 0;

  void dispose() => unawaited(_sub.cancel());

  @override
  ValueListenable<PhoneConfirmStatus?> get status => _status;

  @override
  Future<PhoneConfirmInfo> available({String? serverUrl}) async {
    final bool enabled;
    final String? number;
    if (serverUrl == null) {
      final o = await _backend.phoneConfirmAvailable();
      (enabled, number) = (o.enabled, o.ourNumber);
    } else {
      final s = await _backend.checkServer(serverUrl);
      (enabled, number) = (s.phoneConfirmEnabled, s.phoneConfirmNumber);
    }
    return enabled && (number?.isNotEmpty ?? false) ? PhoneConfirmInfo(enabled: true, ourNumber: number!) : PhoneConfirmInfo.off;
  }

  @override
  Future<PhoneConfirmCode> start(String phoneE164) async {
    final round = ++_round;
    final t = await _backend.phoneConfirmStart(phoneE164, lang: currentLanguage);
    if (round == _round) {
      _phone = phoneE164;
      _status.value = PhoneConfirmStatus.pending;
    }
    return PhoneConfirmCode(code: t.code, expiresAt: t.expiresAt);
  }

  @override
  Future<void> refresh() async {
    final phone = _phone;
    if (phone == null || _status.value == PhoneConfirmStatus.confirmed) return;
    final round = _round;
    final p = await _backend.phoneConfirmStatus();
    // The event may have said "confirmed" while this answer was on its way.
    if (round != _round || _status.value == PhoneConfirmStatus.confirmed) return;
    _status.value = phoneConfirmStatusFrom(p, phone);
  }

  @override
  Future<void> cancel() async {
    _round++;
    _phone = null;
    _status.value = null;
    await _backend.phoneConfirmCancel();
  }
}
