// "QR code" modal: my contact code (copy / share) and the scanner to add a contact.

import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:share_plus/share_plus.dart';

import '../../app/globals.dart';
import '../../app/nav.dart';
import '../../core/backend.dart';
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../state/actions.dart';
import '../../state/store.dart';
import '../../theme/app_theme.dart';
import '../../util/format.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/qr.dart';
import '../../widgets/seg_tabs.dart';
import '../../widgets/ui.dart';

Future<void> showQrSheet(BuildContext context, {String initial = 'mine'}) =>
    showAppDialog<void>(context, title: context.t('qr.title'), builder: (ctx) => _QrTabs(initial: initial));

class _QrTabs extends StatefulWidget {
  const _QrTabs({required this.initial});
  final String initial;

  @override
  State<_QrTabs> createState() => _QrTabsState();
}

class _QrTabsState extends State<_QrTabs> {
  late String _tab = widget.initial;

  /// The contact whose code we just scanned and verified: offered our code in turn, so that
  /// they verify us too (mutual scan).
  Contact? _scanned;
  bool _showVerified = false;

  Future<void> _openChat() async {
    final id = _scanned?.accountId;
    Navigator.of(context).pop();
    if (id != null) await openDirect(id);
  }

  @override
  Widget build(BuildContext context) {
    final scanned = _scanned;
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, mainAxisSize: MainAxisSize.min, children: [
      SegTabs(
        tabs: [('mine', 'qr', context.t('qr.myCodeShort')), ('scan', 'scan', context.t('qr.scanShort'))],
        value: _tab,
        onChanged: (v) => setState(() => _tab = v),
      ),
      const SizedBox(height: 16),
      if (_tab == 'mine')
        MyQrCode(scanBack: scanned, onOpenChat: scanned == null ? null : _openChat)
      else if (scanned != null && _showVerified)
        _ScannedVerified(
          contact: scanned,
          onShowMine: () => setState(() {
            _showVerified = false;
            _tab = 'mine';
          }),
          onOpenChat: _openChat,
        )
      else
        _ScanContact(
          onVerified: (c) => setState(() {
            _scanned = c;
            _showVerified = true;
          }),
        ),
    ]);
  }
}

/// After a scan that verified the contact: offers to show our code so that they verify us too.
class _ScannedVerified extends StatelessWidget {
  const _ScannedVerified({required this.contact, required this.onShowMine, required this.onOpenChat});
  final Contact contact;
  final VoidCallback onShowMine;
  final VoidCallback onOpenChat;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      const SizedBox(height: 6),
      Center(child: AppIcon('shield', size: 44, color: t.accent)),
      const SizedBox(height: 12),
      Text(context.t('qr.scannedVerified', args: {'name': contact.displayName}),
          textAlign: TextAlign.center, style: ts(16, weight: 700, color: t.ink)),
      const SizedBox(height: 8),
      Text(context.t('qr.scanBack', args: {'name': contact.displayName}),
          textAlign: TextAlign.center, style: ts(13.5, color: t.muted, height: 1.45)),
      const SizedBox(height: 16),
      Btn(label: context.t('qr.showMyCode'), icon: 'qr', height: 48, onPressed: onShowMine),
      const SizedBox(height: 8),
      Btn(label: context.t('qr.openChat'), kind: BtnKind.secondary, height: 48, onPressed: onOpenChat),
    ]);
  }
}

class MyQrCode extends ConsumerStatefulWidget {
  const MyQrCode({super.key, this.scanBack, this.onOpenChat});

  /// The person whose code we just scanned, now asked to scan ours.
  final Contact? scanBack;
  final VoidCallback? onOpenChat;

  @override
  ConsumerState<MyQrCode> createState() => _MyQrCodeState();
}

class _MyQrCodeState extends ConsumerState<MyQrCode> {
  String? _link;
  bool _copied = false;

  @override
  void initState() {
    super.initState();
    backend.getMyContactLink().then((l) {
      if (mounted) setState(() => _link = l);
    }).catchError((Object _) {});
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final number = ref.watch(storeProvider.select((s) => s.details?.account.number ?? ''));
    final name = ref.watch(storeProvider.select((s) => s.profile?.name ?? ''));
    final link = _link;
    final scanBack = widget.scanBack;
    return Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      if (scanBack != null) ...[
        Container(
          padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 12),
          decoration: BoxDecoration(color: t.sunk, borderRadius: BorderRadius.circular(14)),
          child: Row(children: [
            AppIcon('scan', size: 18, color: t.accent),
            const SizedBox(width: 10),
            Expanded(child: Text(context.t('qr.scanBackHint', args: {'name': scanBack.displayName}), style: ts(13, color: t.ink, height: 1.4))),
          ]),
        ),
        const SizedBox(height: 12),
      ],
      const SizedBox(height: 6),
      Center(child: link != null ? QrCodeView(data: link) : const SizedBox(height: 250, child: Spinner())),
      const SizedBox(height: 14),
      if (name.isNotEmpty) Text(name, textAlign: TextAlign.center, style: ts(16, weight: 700, color: t.ink)),
      const SizedBox(height: 4),
      Text(formatAccountNumber(number), textAlign: TextAlign.center, style: ts(17, weight: 600, color: t.ink, mono: true, letterSpacing: 1)),
      const SizedBox(height: 14),
      Text(context.t('qr.myCodeHint'), textAlign: TextAlign.center, style: ts(13, color: t.muted, height: 1.45)),
      if (link != null) ...[
        const SizedBox(height: 14),
        Row(children: [
          Expanded(
            child: Btn(
              label: context.t(_copied ? 'qr.linkCopied' : 'qr.copyLink'),
              icon: _copied ? 'check' : 'copy',
              kind: BtnKind.soft,
              height: 44,
              onPressed: () async {
                await Clipboard.setData(ClipboardData(text: link));
                setState(() => _copied = true);
                Timer(const Duration(milliseconds: 1600), () => mounted ? setState(() => _copied = false) : null);
              },
            ),
          ),
          const SizedBox(width: 8),
          Expanded(
            child: Btn(
              label: context.t('qr.share'),
              icon: 'share',
              kind: BtnKind.secondary,
              height: 44,
              onPressed: () => SharePlus.instance.share(ShareParams(text: link, subject: context.t('qr.shareTitle'))),
            ),
          ),
        ]),
      ],
      if (scanBack != null && widget.onOpenChat != null) ...[
        const SizedBox(height: 10),
        Btn(label: context.t('qr.openChat'), height: 48, onPressed: widget.onOpenChat),
      ],
    ]);
  }
}

class _ScanContact extends StatefulWidget {
  const _ScanContact({required this.onVerified});

  /// A code read with the camera whose key matched: the contact is verified.
  final ValueChanged<Contact> onVerified;

  @override
  State<_ScanContact> createState() => _ScanContactState();
}

class _ScanContactState extends State<_ScanContact> {
  bool _busy = false;
  String? _error;

  Future<void> _handle(String link, ScanSource source) async {
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final camera = source == ScanSource.camera;
      final c = await backend.addContactFromLink(link, fromCamera: camera);
      store.upsertContact(c);
      if (camera && c.verified && c.trustOrigin?.kind == 'scanned') {
        widget.onVerified(c);
        return;
      }
      if (mounted) Navigator.of(context).pop();
      await openDirect(c.accountId);
    } catch (e) {
      final code = parseError(e).code;
      if (mounted) setState(() => _error = code == 'different_server' ? tr('qr.differentServer') : errorText(e));
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    return Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      QrScanner(onResult: _handle, busy: _busy),
      if (_error != null) ...[
        const SizedBox(height: 10),
        Text(_error!, textAlign: TextAlign.center, style: ts(13, color: context.tk.danger)),
      ],
    ]);
  }
}
