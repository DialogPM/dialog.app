// Confirming our phone number the other way round: the server gives a code and we send it, from
// that number, to the server's own number through a messenger. The phone step
// (features/onboarding/phone_step.dart), in the setup and in Settings, Account, talks only to
// [PhoneConfirmSource]. The confirmation by SMS code (Settings, Account) is separate.

import 'dart:async';

import 'package:flutter/foundation.dart';

@immutable
class PhoneConfirmInfo {
  const PhoneConfirmInfo({required this.enabled, this.ourNumber = ''});

  /// The server offers this confirmation.
  final bool enabled;

  /// The number the code is sent to, in E.164 form ("+40…").
  final String ourNumber;

  static const off = PhoneConfirmInfo(enabled: false);
}

@immutable
class PhoneConfirmCode {
  const PhoneConfirmCode({required this.code, required this.expiresAt});

  /// One block, without spaces.
  final String code;

  /// Milliseconds since the epoch, in this device's clock.
  final int expiresAt;
}

/// [otherNumber] and [noNumber]: the code arrived, but from another number, or without saying from
/// which one. It still counts until it expires.
enum PhoneConfirmStatus { pending, otherNumber, noNumber, confirmed, expired }

abstract class PhoneConfirmSource {
  /// What [serverUrl] offers (null: the server of the open account). Works before there is an
  /// account, so that the first screens already know how many steps there are.
  Future<PhoneConfirmInfo> available({String? serverUrl});

  /// Asks for a code for [phoneE164] ("+40712345678"); one asked for before stops counting.
  /// [status] becomes pending.
  Future<PhoneConfirmCode> start(String phoneE164);

  /// How the last [start] is doing; null when none is in progress.
  ValueListenable<PhoneConfirmStatus?> get status;

  /// Asks the server now instead of waiting to be told: the user is back from the messenger.
  Future<void> refresh();

  /// Gives up on the last [start]; [status] becomes null.
  Future<void> cancel();
}

/// The server's confirmation is not offered: the step does not appear.
class UnavailablePhoneConfirmSource implements PhoneConfirmSource {
  UnavailablePhoneConfirmSource();

  @override
  final ValueListenable<PhoneConfirmStatus?> status = ValueNotifier(null);

  @override
  Future<PhoneConfirmInfo> available({String? serverUrl}) async => PhoneConfirmInfo.off;

  @override
  Future<PhoneConfirmCode> start(String phoneE164) => Future.error(UnsupportedError('phone confirmation is not available'));

  @override
  Future<void> refresh() async {}

  @override
  Future<void> cancel() async {}
}

/// The source the app uses; set before the first screen is built.
PhoneConfirmSource phoneConfirm = UnavailablePhoneConfirmSource();

/// What the server offers, as last found: the one of the first screens, or of the open account.
/// The step indicator, the last step of the setup and Settings, Account read it.
final phoneConfirmInfo = ValueNotifier<PhoneConfirmInfo>(PhoneConfirmInfo.off);

int _loads = 0;

/// Finds out again for [serverUrl]; anything that goes wrong means the step is not offered.
Future<void> loadPhoneConfirm({String? serverUrl}) async {
  final n = ++_loads;
  PhoneConfirmInfo info;
  try {
    info = await phoneConfirm.available(serverUrl: serverUrl);
    // Without a number there is nowhere to send the code.
    if (messengerDigits(info.ourNumber).isEmpty) info = PhoneConfirmInfo.off;
  } catch (e) {
    debugPrint('phone confirmation: $e');
    info = PhoneConfirmInfo.off;
  }
  if (n == _loads) phoneConfirmInfo.value = info;
}

String messengerDigits(String number) => number.replaceAll(RegExp(r'\D'), '');

/// The address that opens the messenger on a chat with [ourNumber], with [message] already written.
/// The spaces are written %20: a "+" would show in the message.
Uri sendCodeLink(String ourNumber, String message) =>
    Uri.parse('https://wa.me/${messengerDigits(ourNumber)}?text=${Uri.encodeComponent(message)}');
