// The phone confirmation kept in memory: the test decides when the code "arrives".

import 'package:flutter/foundation.dart';

import 'package:chatapp/state/phone_confirm.dart';

class FakePhoneConfirmSource implements PhoneConfirmSource {
  FakePhoneConfirmSource({this.info = const PhoneConfirmInfo(enabled: true, ourNumber: '+40700000000')});

  PhoneConfirmInfo info;

  /// The numbers a code was asked for.
  final started = <String>[];
  int cancelled = 0;
  int refreshed = 0;
  Object? failure;

  @override
  final ValueNotifier<PhoneConfirmStatus?> status = ValueNotifier(null);

  @override
  Future<PhoneConfirmInfo> available({String? serverUrl}) async => info;

  @override
  Future<PhoneConfirmCode> start(String phoneE164) async {
    if (failure != null) throw failure!;
    started.add(phoneE164);
    status.value = PhoneConfirmStatus.pending;
    return PhoneConfirmCode(code: 'K7P2QX${started.length}', expiresAt: DateTime.now().add(const Duration(minutes: 10)).millisecondsSinceEpoch);
  }

  @override
  Future<void> refresh() async => refreshed++;

  @override
  Future<void> cancel() async {
    cancelled++;
    status.value = null;
  }
}
