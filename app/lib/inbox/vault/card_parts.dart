part of '../vault.dart';

/// An 8-pixel dot: something needs you, or a done thing's colour.
class _Dot extends StatelessWidget {
  const _Dot({required this.color, this.size = 8});

  final Color color;
  final double size;

  @override
  Widget build(BuildContext context) => Container(
    width: size,
    height: size,
    decoration: BoxDecoration(color: color, shape: BoxShape.circle),
  );
}

/// The tints of a card's square, and the ink on them.
({Color amber, Color teal, Color coral}) _tints(BuildContext context) {
  final dark = Theme.of(context).brightness == Brightness.dark;
  final t = dark ? PiumaTints.dark : PiumaTints.light;
  // In the token order: blue, soft, coral, teal, amber, stone.
  return (amber: t[4], teal: t[3], coral: t[2]);
}

PiumaTintInk _ink(BuildContext context) =>
    Theme.of(context).brightness == Brightness.dark
    ? PiumaTintInk.dark
    : PiumaTintInk.light;

/// A card's frame: a click anywhere opens the email.
class _Frame extends StatelessWidget {
  const _Frame({
    required this.child,
    required this.onTap,
    required this.label,
    this.padding = const EdgeInsets.all(PiumaSpace.s16),
    this.radius = PiumaRadius.panel,
    this.warn = false,
  });

  final Widget child;
  final VoidCallback onTap;
  final String label;
  final EdgeInsets padding;
  final double radius;

  /// A warm border: something went wrong.
  final bool warn;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return Semantics(
      container: true,
      label: label,
      child: GestureDetector(
        onTap: onTap,
        behavior: HitTestBehavior.opaque,
        // The border on top, so a ticket's strip doesn't cover it.
        child: Container(
          padding: padding,
          clipBehavior: Clip.antiAlias,
          decoration: BoxDecoration(
            color: c.surface,
            borderRadius: BorderRadius.circular(radius),
          ),
          foregroundDecoration: BoxDecoration(
            borderRadius: BorderRadius.circular(radius),
            border: Border.all(color: warn ? c.warnLine : c.line),
          ),
          child: child,
        ),
      ),
    );
  }
}

/// The square with a card's icon, 36 pixels unless told.
class _Square extends StatelessWidget {
  const _Square({
    required this.icon,
    required this.bg,
    required this.ink,
    this.size = 36,
  });

  final PiumaIcon icon;
  final Color bg;
  final Color ink;
  final double size;

  @override
  Widget build(BuildContext context) => Container(
    width: size,
    height: size,
    decoration: BoxDecoration(
      color: bg,
      borderRadius: BorderRadius.circular(size < 36 ? 9 : PiumaRadius.button),
    ),
    child: Center(
      child: PiumaIconView(icon, size: size < 36 ? 16 : 19, color: ink),
    ),
  );
}

/// A title over a muted line; [small] for rows and tiles.
class _Titled extends StatelessWidget {
  const _Titled({
    required this.title,
    required this.line,
    this.small = false,
    this.lines = 1,
  });

  final String title;
  final String line;
  final bool small;

  /// How many lines the title and the line each may take.
  final int lines;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: [
        Text(
          title,
          maxLines: lines,
          overflow: TextOverflow.ellipsis,
          style: PiumaType.body.copyWith(
            fontWeight: FontWeight.w600,
            height: small ? 1.25 : 1.3,
            color: c.fg,
          ),
        ),
        if (line.isNotEmpty)
          Text(
            line,
            maxLines: lines,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(
              fontFamily: PiumaFonts.sans,
              fontSize: small ? 12 : 13,
              height: small ? 1.25 : 1.3,
              color: c.muted,
            ),
          ),
      ],
    );
  }
}
