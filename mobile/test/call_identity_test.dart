// "Show who is calling" and "Calls in the phone's call history" (state/call_identity.dart): the
// setting in effect, the name the system gets, the reference a call is listed under and what a
// call-back from the phone's call history hands back.

import 'package:chatapp/core/backend.dart';
import 'package:chatapp/state/call_identity.dart';
import 'package:chatapp/state/prefs.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  group('setting in effect', () {
    test("the user's choice, else the server's default, else on", () {
      expect(effectiveCallSetting(null, null), isTrue);
      expect(effectiveCallSetting(null, false), isFalse);
      expect(effectiveCallSetting(null, true), isTrue);
      expect(effectiveCallSetting(true, false), isTrue, reason: 'a choice wins over the default');
      expect(effectiveCallSetting(false, true), isFalse);
      expect(effectiveCallSetting(false, null), isFalse);
    });

    test('read from prefs', () {
      expect(showCallerOn(const Prefs()), isTrue);
      expect(systemHistoryOn(const Prefs()), isTrue);
      expect(showCallerOn(const Prefs(serverCallShowCaller: false)), isFalse);
      expect(showCallerOn(const Prefs(serverCallShowCaller: false, callShowCaller: true)), isTrue);
      expect(systemHistoryOn(const Prefs(serverCallSystemHistory: false)), isFalse);
      expect(systemHistoryOn(const Prefs(callSystemHistory: false, serverCallSystemHistory: true)), isFalse);
      // Message previews are a separate setting.
      expect(showCallerOn(const Prefs(notifPreview: false)), isTrue);
    });

    test('kept in prefs.json; copyWith keeps or clears them', () {
      const p = Prefs(callShowCaller: false, callSystemHistory: true, serverCallShowCaller: true, serverCallSystemHistory: false);
      final back = Prefs.fromJson(p.toJson());
      expect(back.callShowCaller, isFalse);
      expect(back.callSystemHistory, isTrue);
      expect(back.serverCallShowCaller, isTrue);
      expect(back.serverCallSystemHistory, isFalse);
      final old = Prefs.fromJson(const {'notifPreview': true});
      expect(old.callShowCaller, isNull, reason: 'prefs from before: not chosen');
      expect(old.serverCallSystemHistory, isNull);
      expect(p.copyWith(sound: false).callShowCaller, isFalse);
      expect(p.copyWith(serverCallShowCaller: null).serverCallShowCaller, isNull);
      expect(p.copyWith(serverCallShowCaller: null).callShowCaller, isFalse);
    });

    test("the server's defaults reach the app through the call settings", () {
      final c = CallSettings.fromJson({
        'allow_calls': true,
        'defaults': {'call_show_caller': false, 'call_system_history': null},
      });
      expect(c.defaultShowCaller, isFalse);
      expect(c.defaultSystemHistory, isNull);
      expect(CallSettings.fromJson({}).defaultShowCaller, isNull, reason: 'an older core or server says nothing');
      expect(CallSettings.fromJson({'defaults': 'x'}).defaultSystemHistory, isNull);
      expect(c, isNot(CallSettings.defaults));
    });
  });

  group('what the system gets', () {
    test('the name only when shown, the app name otherwise', () {
      expect(callScreenName('Ana', show: true, brand: 'Dialog'), 'Ana');
      expect(callScreenName('Ana', show: false, brand: 'Dialog'), 'Dialog');
      expect(callScreenName('  ', show: true, brand: 'Dialog'), 'Dialog', reason: 'no name known yet');
      expect(callScreenName(null, show: true, brand: 'Dialog'), 'Dialog');
    });

    test('a call is listed under the account number, else the account id, only with the history on', () {
      const id = '0b9f3c1e-6d2a-4f6e-9a51-2c7d8e9f0a1b';
      expect(callHandleRef(history: true, number: '8978661549001234', accountId: id), '8978661549001234');
      expect(callHandleRef(history: true, number: '8978 6615 4900 1234', accountId: id), '8978661549001234');
      expect(callHandleRef(history: true, number: null, accountId: id), id);
      expect(callHandleRef(history: true, number: '123', accountId: id), id, reason: 'not an account number');
      expect(callHandleRef(history: false, number: '8978661549001234', accountId: id), isNull);
    });
  });

  group('call-back from the phone', () {
    test('an account number, as listed or as the phone shows it', () {
      expect(parseCallBackRef('8978661549001234'), (number: '8978661549001234', accountId: null));
      expect(parseCallBackRef('8978 6615 4900 1234'), (number: '8978661549001234', accountId: null));
      expect(parseCallBackRef('8978-6615-4900-1234'), (number: '8978661549001234', accountId: null));
      expect(parseCallBackRef('sip:8978661549001234@chat.dialog.pm'), (number: '8978661549001234', accountId: null));
    });

    test('an account id', () {
      const id = '0b9f3c1e-6d2a-4f6e-9a51-2c7d8e9f0a1b';
      expect(parseCallBackRef(id), (number: null, accountId: id));
      expect(parseCallBackRef(id.toUpperCase()), (number: null, accountId: id));
      expect(parseCallBackRef('sip:$id@chat.dialog.pm'), (number: null, accountId: id));
    });

    test('anything else leads nowhere', () {
      expect(parseCallBackRef('Dialog'), isNull, reason: 'a group call, listed under the app name');
      expect(parseCallBackRef(''), isNull);
      expect(parseCallBackRef('0978661549001234'), isNull, reason: 'no account number starts with 0');
      expect(parseCallBackRef('+40 721 000 000'), isNull);
      expect(parseCallBackRef('tel:8978661549001234'), (number: '8978661549001234', accountId: null));
      expect(parseCallBackRef('89786615490012345'), isNull);
      expect(parseCallBackRef('50%'), isNull);
    });
  });
}
