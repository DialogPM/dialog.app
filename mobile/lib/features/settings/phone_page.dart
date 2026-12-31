// Settings, Account: our phone number where the server confirms it by a code we send
// (state/phone_confirm.dart). A row with the number, or the offer to add one, and the page that
// confirms it: the phone step of the first setup, on its own.

import 'dart:async';

import 'package:flutter/material.dart';

import '../../l10n/i18n.dart';
import '../../state/actions.dart' show refreshDetails;
import '../../state/phone_confirm.dart';
import '../../util/phone_countries.dart' show formatPhone;
import '../../widgets/app_icon.dart';
import '../../widgets/ui.dart';
import '../onboarding/phone_step.dart';

class PhoneConfirmRow extends StatelessWidget {
  const PhoneConfirmRow({super.key, required this.phone});

  /// The confirmed number (E.164); null when there is none.
  final String? phone;

  @override
  Widget build(BuildContext context) => ListRow(
        key: const ValueKey('phone-confirm-row'),
        icon: 'phone',
        // The number stays left to right in any language.
        title: phone != null ? '\u2066${formatPhone(phone!)}\u2069' : context.t('mobile.phoneStep.addTitle'),
        sub: context.t(phone != null ? 'common.change' : 'settings.account.phoneHint'),
        trailing: phone != null
            ? Row(mainAxisSize: MainAxisSize.min, children: [
                SoftBadge(context.t('settings.account.verified')),
                const SizedBox(width: 6),
                AppIcon('chevron', size: 17, color: context.tk.faint),
              ])
            : null,
        onTap: () => Navigator.of(context).push(MaterialPageRoute<void>(builder: (_) => PhoneConfirmPage(ourNumber: phoneConfirmInfo.value.ourNumber))),
      );
}

class PhoneConfirmPage extends StatefulWidget {
  const PhoneConfirmPage({super.key, required this.ourNumber});

  /// Where the code is sent (E.164).
  final String ourNumber;

  @override
  State<PhoneConfirmPage> createState() => _PhoneConfirmPageState();
}

class _PhoneConfirmPageState extends State<PhoneConfirmPage> {
  final _step = GlobalKey<PhoneStepState>();
  bool _confirmed = false;

  void _onConfirmed() {
    setState(() => _confirmed = true);
    unawaited(refreshDetails());
  }

  @override
  Widget build(BuildContext context) => PopScope(
        canPop: _confirmed,
        onPopInvokedWithResult: (didPop, _) {
          // From the code back to the number first.
          if (!didPop && !(_step.currentState?.goBack() ?? false)) Navigator.of(context).pop();
        },
        child: PaneScaffold(
          header: PaneHeader(title: context.t('settings.account.phone')),
          background: context.tk.canvas,
          body: SingleChildScrollView(
            padding: const EdgeInsets.fromLTRB(22, 20, 22, 28),
            child: Center(
              child: ConstrainedBox(
                constraints: const BoxConstraints(maxWidth: 440),
                child: PhoneStep(
                  key: _step,
                  ourNumber: widget.ourNumber,
                  closeLabel: context.t('common.close'),
                  onConfirmed: _onConfirmed,
                  onDone: () => Navigator.of(context).pop(),
                ),
              ),
            ),
          ),
        ),
      );
}
