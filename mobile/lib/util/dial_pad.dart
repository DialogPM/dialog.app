// The dial pad of "Start a call" (features/calls/dial_pad.dart; port of app/src/lib/dialPad.ts):
// what is tapped or pasted becomes the digits of an account number (16 digits, shown as four
// groups of four).

import 'format.dart' show formatAccountNumber;

/// Every account number has 16 digits.
const int kNumberDigits = 16;

/// The digits of the number, grouped 4-4-4-4 as they are typed ("8978 6615 49").
String formatDialed(String digits) =>
    formatAccountNumber(digits.length > kNumberDigits ? digits.substring(0, kNumberDigits) : digits);

/// One more digit, unless the number is already complete.
String pressDigit(String digits, String d) {
  if (!RegExp(r'^\d$').hasMatch(d) || digits.length >= kNumberDigits) return digits;
  return digits + d;
}

/// Text that is only a number: digits with spaces (any kind), dashes or dots between them.
final _numberText = RegExp(r'^[\d\s\u00a0\u202f.\u2010-\u2015-]+$');

/// Pasted text: a whole number (16 digits, in any common form) replaces what was typed; a few
/// digits are added to it, up to 16. Anything else (a link, words, a phone number with "+")
/// gives null and leaves the number as it was.
String? pasteNumber(String digits, String text) {
  final t = text.trim();
  if (t.isEmpty || !_numberText.hasMatch(t)) return null;
  final pasted = t.replaceAll(RegExp(r'\D'), '');
  if (pasted.isEmpty) return null;
  if (pasted.length >= kNumberDigits) return pasted.length == kNumberDigits ? pasted : null;
  final joined = digits + pasted;
  return joined.length > kNumberDigits ? joined.substring(0, kNumberDigits) : joined;
}

/// All 16 digits are there.
bool isCompleteNumber(String digits) => digits.length == kNumberDigits;

/// Whether a complete number can belong to an account at all: no account number starts with 0
/// (server-rs/src/ids.rs), so such a number is "not found" without asking the server.
bool canExist(String digits) => isCompleteNumber(digits) && !digits.startsWith('0');
