part of '../reader.dart';

/// Reply and Forward: a quiet bordered button with its key after the
/// word.
class _KeyButton extends StatelessWidget {
  const _KeyButton({
    required this.icon,
    required this.label,
    this.keyLabel,
    required this.onTap,
  });

  final PiumaIcon icon;
  final String label;

  /// Left out in a narrow window.
  final String? keyLabel;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return PiumaPressable(
      onTap: onTap,
      semanticLabel: label,
      child: Container(
        height: 38,
        padding: const EdgeInsets.symmetric(horizontal: 14),
        decoration: BoxDecoration(
          color: c.surface,
          border: Border.all(color: c.line),
          borderRadius: BorderRadius.circular(PiumaRadius.button),
        ),
        child: ExcludeSemantics(
          child: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              PiumaIconView(icon, color: c.fg),
              const SizedBox(width: 8),
              Text(
                label,
                style: TextStyle(
                  fontSize: 15,
                  fontWeight: FontWeight.w500,
                  color: c.fg,
                ),
              ),
              if (keyLabel case final key?) ...[
                const SizedBox(width: 8),
                Text(
                  key,
                  style: PiumaType.mono.copyWith(fontSize: 12, color: c.muted),
                ),
              ],
            ],
          ),
        ),
      ),
    );
  }
}

/// Stop waiting and Write again, as on `WaitingToApprove`: a quiet
/// bordered button and the accent one.
class _WaitingButton extends StatelessWidget {
  const _WaitingButton({
    required this.label,
    required this.onTap,
    this.primary = false,
  });

  final String label;
  final VoidCallback onTap;
  final bool primary;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return PiumaPressable(
      onTap: onTap,
      semanticLabel: label,
      child: Container(
        height: 38,
        padding: const EdgeInsets.symmetric(horizontal: 14),
        alignment: Alignment.center,
        decoration: BoxDecoration(
          color: primary ? c.accent : c.surface,
          border: primary ? null : Border.all(color: c.line),
          borderRadius: BorderRadius.circular(PiumaRadius.button),
        ),
        child: ExcludeSemantics(
          child: Text(
            label,
            style: TextStyle(
              fontSize: 15,
              fontWeight: primary ? FontWeight.w600 : FontWeight.w500,
              color: primary ? c.onAccent : c.fg,
            ),
          ),
        ),
      ),
    );
  }
}

class _ToolButton extends StatelessWidget {
  const _ToolButton({
    required this.icon,
    required this.label,
    this.tooltip,
    this.onTap,
  });

  final PiumaIcon icon;
  final String label;

  /// What the tooltip says, when more than [label] (its key).
  final String? tooltip;
  final VoidCallback? onTap;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return Tooltip(
      message: tooltip ?? label,
      child: PiumaPressable(
        onTap: onTap,
        semanticLabel: label,
        child: SizedBox.square(
          dimension: 40,
          child: Center(child: PiumaIconView(icon, size: 18, color: c.fg)),
        ),
      ),
    );
  }
}
