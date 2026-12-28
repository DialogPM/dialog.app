import 'dart:io';

import 'package:chatapp/features/groups/invite_pages.dart';
import 'package:chatapp/services/user_links.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('a username link leads to its name', () {
    expect(usernameOfLink('https://dialog.pm/@maria'), 'maria');
    expect(usernameOfLink('https://dialog.pm/@Maria.Pop_1/'), 'maria.pop_1');
    expect(usernameOfLink('https://DIALOG.PM/@maria?lang=ro'), 'maria');
    expect(usernameOfLink('dialog://u/maria.01'), 'maria.01');
    expect(userLink('maria'), 'https://dialog.pm/@maria');
    expect(usernameOfLink(userLink('maria.01')), 'maria.01');
  });

  test('anything else is not a username link', () {
    for (final link in [
      'http://dialog.pm/@maria', // not https
      'https://dialog.pm.evil.example/@maria',
      'https://evil.example/@maria',
      'https://dialog.pm/maria',
      'https://dialog.pm/@maria/extra',
      'https://dialog.pm/@ma', // too short
      'https://dialog.pm/@1maria', // must start with a letter
      'https://dialog.pm/@maria..pop',
      'https://dialog.pm/@maria%20pop',
      'https://dialog.pm/@${'a' * 33}',
      'dialog://x/maria',
      'dialog://u/maria/extra',
      'chatapp://u?s=x#abc',
      'not a link',
      '',
    ]) {
      expect(usernameOfLink(link), isNull, reason: link);
    }
  });

  // Group invite links come the same way as username links (a web page, another app).
  group('group invite links', () {
    const s = 'AbCdEfGhIjKlMnOpQrStUv'; // 22 characters, like a real secret
    const forms = ['https://dialog.pm/join/#$s', 'dialog://join/$s', 'chatapp://join/$s'];

    test('the three forms are recognised, alone and inside text', () {
      for (final link in forms) {
        expect(isInviteLink(link), isTrue, reason: link);
        expect(inviteLinkRe.firstMatch('Join us: $link !')?.group(0), link);
        expect(inviteLinkRe.firstMatch('$link.')?.group(0), link);
        expect(usernameOfLink(link), isNull, reason: 'not a username link: $link');
      }
    });

    test('anything else is refused', () {
      for (final bad in [
        'https://dialog.pm/join/#${s.substring(1)}', // too short
        'https://dialog.pm/join/#${s}x', // too long
        'https://dialog.pm/join/$s', // the secret must be in the fragment
        'http://dialog.pm/join/#$s',
        'https://dialog.pm.evil.example/join/#$s',
        'https://evil.example/join/#$s',
        'https://dialogxpm/join/#$s',
        'dialog://u/$s',
        'see ${forms.first}', // not the link alone
        '',
      ]) {
        expect(isInviteLink(bad), isFalse, reason: bad);
      }
      expect(inviteLinkRe.hasMatch('https://evil.example/join/#$s'), isFalse);
      expect(inviteLinkRe.hasMatch('chatapp://join/${s}x'), isFalse);
    });

    test('Android hands dialog://join/ and dialog://u/ links to the app', () {
      final manifest = File('android/app/src/main/AndroidManifest.xml').readAsStringSync();
      expect(manifest, contains('android:scheme="dialog" android:host="join"'));
      expect(manifest, contains('android:scheme="dialog" android:host="u"'));
    });
  });

  group('iOS', () {
    test('the dialog:// scheme is registered and Flutter does not route links itself', () {
      final info = File('ios/Runner/Info.plist').readAsStringSync();
      expect(info, matches(RegExp(r'<key>CFBundleURLSchemes</key>\s*<array>\s*<string>dialog</string>')));
      expect(info, matches(RegExp(r'<key>FlutterDeepLinkingEnabled</key>\s*<false/>')));
    });

    test('the web links are associated with the app, on the same host as here', () {
      final entitlements = File('ios/Runner/Runner.entitlements').readAsStringSync();
      expect(
        entitlements,
        matches(RegExp('<key>com.apple.developer.associated-domains</key>\\s*<array>\\s*<string>applinks:$kUserLinkHost</string>')),
      );
      // The site is not in the repository: checked only where it is present.
      final site = File('../site/build.py');
      if (site.existsSync()) {
        expect(site.readAsStringSync(), contains('IOS_LINKS = [{"/": "/@*"}, {"/": "/join/*", "#": "?*"}]'));
      }
    });

    test('the native side has the channel', () {
      final swift = File('ios/Runner/AppDelegate.swift').readAsStringSync();
      expect(swift, contains('FlutterMethodChannel(name: "dialog/links"'));
      expect(swift, contains('registrar.addSceneDelegate(LinkChannel.shared)'));
    });
  });

  test('the first link is asked for once, and a platform without links is fine', () async {
    final messenger = TestWidgetsFlutterBinding.ensureInitialized().defaultBinaryMessenger;
    const channel = MethodChannel('dialog/links');
    final calls = <String>[];
    messenger.setMockMethodCallHandler(channel, (call) async {
      calls.add(call.method);
      return null;
    });
    await UserLinks().start();
    expect(calls, ['initial']);
    messenger.setMockMethodCallHandler(channel, null);
    await UserLinks().start(); // MissingPluginException is swallowed.
  });
}
