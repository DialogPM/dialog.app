// "Show QR code" of a link (widgets/link_qr.dart) and "Invite friends" (features/settings/invite_friends.dart).

import 'dart:ui' as ui;

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/features/settings/invite_friends.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/services/user_links.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';
import 'package:chatapp/widgets/link_qr.dart';
import 'package:chatapp/widgets/qr.dart';

AccountDetails details(String? username) => AccountDetails.fromJson({
      'account': {'account_id': 'me', 'number': '1234123412341234', 'server_url': kUserLinkServer},
      'username': username,
    });

void main() {
  testWidgets('the picture of a QR code is a square PNG on white', (tester) async {
    await tester.runAsync(() async {
      final png = await qrPng(userLink('maria.01'), side: 300);
      final image = (await (await ui.instantiateImageCodec(png)).getNextFrame()).image;
      expect((image.width, image.height), (300, 300));
      final px = (await image.toByteData())!;
      expect(px.getUint32(0), 0xFFFFFFFF); // the quiet margin
      // The top left finder pattern starts right after the margin.
      final dark = [for (var i = 20; i < 40; i++) px.getUint8((i * 300 + i) * 4)].where((r) => r < 0x40);
      expect(dark, isNotEmpty);
    });
  });

  test('the invitation carries the username link in every language', () {
    for (final l in kLanguages) {
      final text = invitationText(l.code, 'maria');
      expect(text, contains('https://dialog.pm/@maria'), reason: l.code);
      expect(text, contains(kBrandName), reason: l.code);
      expect(text, isNot(contains('{{')), reason: l.code);
    }
  });

  testWidgets('invite friends: the link and its QR code, or setting a username first', (tester) async {
    container = ProviderContainer();
    Future<void> pump() => tester.pumpWidget(UncontrolledProviderScope(
          container: container,
          child: MaterialApp(
            theme: buildTheme(ChatTokens.build(Direction.a, dark: false)),
            home: const L10n(lang: 'en', child: Scaffold(body: SingleChildScrollView(child: InviteFriendsBody()))),
          ),
        ));
    store.set((d) => d.copyWith(details: details(null)));
    await pump();
    expect(find.text('Set a username'), findsOneWidget);
    expect(find.byType(QrCodeView), findsNothing);
    store.set((d) => d.copyWith(details: details('maria')));
    await tester.pump();
    expect(find.byType(QrCodeView), findsOneWidget);
    expect(find.text('https://dialog.pm/@maria'), findsOneWidget);
    expect(find.byKey(const ValueKey('invite-text')), findsOneWidget);
    expect(find.text('Save image'), findsOneWidget);
  });
}
