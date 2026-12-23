part of '../vault.dart';

/// A round outlined button with an icon: directions to a place.
class _RoundButton extends StatelessWidget {
  const _RoundButton({
    required this.icon,
    required this.label,
    required this.onTap,
  });

  final PiumaIcon icon;
  final String label;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return PiumaPressable(
      onTap: onTap,
      semanticLabel: label,
      child: Container(
        width: 38,
        height: 38,
        decoration: BoxDecoration(
          color: c.surface,
          shape: BoxShape.circle,
          border: Border.all(color: c.line),
        ),
        child: Center(child: PiumaIconView(icon, size: 17, color: c.fg)),
      ),
    );
  }
}

/// The accent button at the end of a ticket: Ticket, Boarding pass.
class _FilledButton extends StatelessWidget {
  const _FilledButton({required this.label, required this.onTap});

  final String label;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return PiumaPressable(
      onTap: onTap,
      semanticLabel: label,
      child: Container(
        height: 36,
        padding: const EdgeInsets.symmetric(horizontal: 12),
        decoration: BoxDecoration(
          color: c.accent,
          borderRadius: BorderRadius.circular(PiumaRadius.button),
        ),
        child: Center(
          widthFactor: 1,
          child: ExcludeSemantics(
            child: Text(
              label,
              style: TextStyle(
                fontFamily: PiumaFonts.sans,
                fontSize: 13,
                fontWeight: FontWeight.w500,
                color: c.onAccent,
              ),
            ),
          ),
        ),
      ),
    );
  }
}

/// A filter of a phone page: filled when picked, as on the canvas.
class FilterPill extends StatelessWidget {
  const FilterPill({
    super.key,
    required this.label,
    required this.selected,
    required this.onTap,
    this.count,
    this.height = 32,
    this.target = 0,
  });

  final String label;
  final bool selected;
  final VoidCallback onTap;

  /// Shown after the label, lighter.
  final int? count;
  final double height;

  /// The least it takes a tap on, when that is more than its [height].
  final double target;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final instant = reduceMotion(context);
    return Semantics(
      selected: selected,
      child: PiumaPressable(
        onTap: onTap,
        semanticLabel: label,
        target: target,
        child: AnimatedContainer(
          duration: instant ? Duration.zero : PiumaMotion.press,
          curve: PiumaMotion.curve,
          height: height,
          padding: EdgeInsets.symmetric(horizontal: height > 32 ? 14 : 13),
          decoration: BoxDecoration(
            color: selected ? c.fg : c.surface,
            borderRadius: BorderRadius.circular(PiumaRadius.pill),
            border: Border.all(color: selected ? c.fg : c.line),
          ),
          child: Center(
            widthFactor: 1,
            child: ExcludeSemantics(
              child: Row(
                mainAxisSize: MainAxisSize.min,
                crossAxisAlignment: CrossAxisAlignment.baseline,
                textBaseline: TextBaseline.alphabetic,
                children: [
                  Text(
                    label,
                    style: TextStyle(
                      fontFamily: PiumaFonts.sans,
                      fontSize: PiumaFontSize.medium,
                      fontWeight: FontWeight.w500,
                      color: selected ? c.surface : c.fg,
                    ),
                  ),
                  if (count case final n?) ...[
                    const SizedBox(width: 6),
                    Text(
                      '$n',
                      style: TextStyle(
                        fontFamily: PiumaFonts.sans,
                        fontSize: 12,
                        fontFeatures: const [FontFeature.tabularFigures()],
                        color: (selected ? c.surface : c.fg).withValues(
                          alpha: 0.7,
                        ),
                      ),
                    ),
                  ],
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}

/// A button that fits its words, at the end of a card's last line.
class _SmallButton extends StatelessWidget {
  const _SmallButton({required this.label, required this.onTap, this.icon});

  final String label;
  final VoidCallback onTap;
  final PiumaIcon? icon;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return PiumaPressable(
      onTap: onTap,
      semanticLabel: label,
      child: Container(
        height: 36,
        padding: const EdgeInsets.symmetric(horizontal: 12),
        decoration: BoxDecoration(
          color: c.surface,
          borderRadius: BorderRadius.circular(PiumaRadius.row),
          border: Border.all(color: c.line),
        ),
        child: ExcludeSemantics(
          child: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              if (icon case final icon?) ...[
                PiumaIconView(icon, size: 16, color: c.fg),
                const SizedBox(width: 6),
              ],
              Text(
                label,
                style: TextStyle(
                  fontFamily: PiumaFonts.sans,
                  fontSize: PiumaFontSize.medium,
                  fontWeight: FontWeight.w500,
                  color: c.fg,
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// An outlined button inside a card, with an icon.
class _CardButton extends StatelessWidget {
  const _CardButton({
    required this.label,
    required this.icon,
    required this.onTap,
  });

  final String label;
  final PiumaIcon icon;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return PiumaPressable(
      onTap: onTap,
      semanticLabel: label,
      child: Container(
        height: 40,
        decoration: BoxDecoration(
          color: c.surface,
          borderRadius: BorderRadius.circular(PiumaRadius.row),
          border: Border.all(color: c.line),
        ),
        child: Center(
          child: ExcludeSemantics(
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                PiumaIconView(icon, size: 16, color: c.fg),
                const SizedBox(width: 6),
                Flexible(
                  child: Text(
                    label,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      fontFamily: PiumaFonts.sans,
                      fontSize: PiumaFontSize.medium,
                      fontWeight: FontWeight.w500,
                      color: c.fg,
                    ),
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}
