import 'package:flutter/widgets.dart';

import '../design/theme.dart';
import '../design/tokens.g.dart';
import '../l10n/app_localizations.dart';
import 'button.dart';

/// In place of what couldn't be loaded, where a page would otherwise read
/// as empty: what went wrong, and "Try again".
class LoadFailed extends StatelessWidget {
  const LoadFailed({
    super.key,
    required this.text,
    required this.onRetry,
    this.phone = false,
  });

  final String text;
  final VoidCallback onRetry;
  final bool phone;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: [
        Semantics(
          liveRegion: true,
          child: Text(
            text,
            style: PiumaType.body.copyWith(
              fontWeight: FontWeight.w600,
              color: c.fg,
            ),
          ),
        ),
        const SizedBox(height: PiumaSpace.s12),
        PiumaButton(
          label: AppLocalizations.of(context).tryAgain,
          kind: PiumaButtonKind.secondary,
          size: phone ? PiumaButtonSize.touch : PiumaButtonSize.compact,
          onPressed: onRetry,
        ),
      ],
    );
  }
}
