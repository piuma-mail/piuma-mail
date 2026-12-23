part of '../vault.dart';

/// "Needs you", "Today": the small heading of a part of a page.
class _SectionLabel extends StatelessWidget {
  const _SectionLabel(this.text, {this.top = true});

  final String text;

  /// Space above, after other things.
  final bool top;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return Padding(
      padding: EdgeInsets.fromLTRB(20, top ? 18 : 0, 20, 0),
      child: Semantics(
        header: true,
        child: Text(
          text,
          style: TextStyle(
            fontFamily: PiumaFonts.sans,
            fontSize: 12,
            fontWeight: FontWeight.w600,
            color: c.muted,
          ),
        ),
      ),
    );
  }
}

/// A muted line at the foot of a page.
class _Footnote extends StatelessWidget {
  const _Footnote(this.text, {this.center = true});

  final String text;
  final bool center;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return Padding(
      padding: const EdgeInsets.fromLTRB(4, 14, 4, 20),
      child: Text(
        text,
        textAlign: center ? TextAlign.center : TextAlign.start,
        style: TextStyle(
          fontFamily: PiumaFonts.sans,
          fontSize: center ? 12 : 13,
          color: c.muted,
        ),
      ),
    );
  }
}

/// A done thing in one line under Now: "3 parcels delivered this week".
class _FoldLine extends StatelessWidget {
  const _FoldLine({
    required this.dot,
    required this.label,
    required this.onTap,
    this.value = '',
  });

  final Color dot;
  final String label;
  final String value;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return Builder(
      builder: (context) => PiumaPressable(
        onTap: () {
          PiumaOrigin.from(context);
          onTap();
        },
        semanticLabel: [label, value].where((s) => s.isNotEmpty).join(', '),
        child: ExcludeSemantics(
          child: Container(
            height: 44,
            padding: const EdgeInsets.symmetric(horizontal: 4),
            decoration: BoxDecoration(
              border: Border(top: BorderSide(color: c.line)),
            ),
            child: Row(
              children: [
                _Dot(color: dot),
                const SizedBox(width: 8),
                Expanded(
                  child: Text(
                    label,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: PiumaType.body.copyWith(color: c.fg),
                  ),
                ),
                if (value.isNotEmpty) ...[
                  const SizedBox(width: 8),
                  Text(
                    value,
                    style: PiumaType.body.copyWith(
                      fontWeight: FontWeight.w600,
                      fontFeatures: const [FontFeature.tabularFigures()],
                      color: c.fg,
                    ),
                  ),
                ],
                const SizedBox(width: 4),
                PiumaIconView(PiumaIcon.chevronRight, size: 16, color: c.muted),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

/// A row that opens more: "Subscriptions · 4", "Past trips".
class _RowButton extends StatelessWidget {
  const _RowButton({
    required this.label,
    required this.onTap,
    this.value = '',
    this.icon,
    this.open,
  });

  final String label;
  final String value;
  final PiumaIcon? icon;

  /// Unfolds in place when not null: the chevron turns down when open.
  final bool? open;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return Builder(
      builder: (context) => Semantics(
        expanded: open,
        child: PiumaPressable(
          onTap: () {
            if (open == null) PiumaOrigin.from(context);
            onTap();
          },
          semanticLabel: [label, value].where((s) => s.isNotEmpty).join(', '),
          child: ExcludeSemantics(
            child: Container(
              height: 48,
              padding: const EdgeInsets.symmetric(horizontal: 14),
              decoration: BoxDecoration(
                color: c.surface,
                borderRadius: BorderRadius.circular(PiumaRadius.group),
                border: Border.all(color: c.line),
              ),
              child: Row(
                children: [
                  if (icon case final icon?) ...[
                    PiumaIconView(icon, size: 17, color: c.accent),
                    const SizedBox(width: 10),
                  ],
                  Expanded(
                    child: Text(
                      label,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: PiumaType.body.copyWith(
                        fontWeight: FontWeight.w500,
                        color: c.fg,
                      ),
                    ),
                  ),
                  if (value.isNotEmpty) ...[
                    const SizedBox(width: 10),
                    Text(value, style: PiumaType.body.copyWith(color: c.muted)),
                  ],
                  const SizedBox(width: 6),
                  PiumaIconView(
                    open == true
                        ? PiumaIcon.chevronDown
                        : PiumaIcon.chevronRight,
                    size: 16,
                    color: c.muted,
                  ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}

/// Rows in one frame, a line between them.
class _Rows extends StatelessWidget {
  const _Rows(this.children);

  final List<Widget> children;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return Container(
      clipBehavior: Clip.antiAlias,
      decoration: BoxDecoration(
        color: c.surface,
        borderRadius: BorderRadius.circular(PiumaRadius.group),
        border: Border.all(color: c.line),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          for (final (i, row) in children.indexed)
            DecoratedBox(
              decoration: BoxDecoration(
                border: Border(
                  top: i == 0 ? BorderSide.none : BorderSide(color: c.line),
                ),
              ),
              child: row,
            ),
        ],
      ),
    );
  }
}

/// A row of a category: a title over a line, a tag at the end, and a
/// button when there is something to do from here.
class _Row extends StatelessWidget {
  const _Row({
    required this.title,
    required this.line,
    required this.onTap,
    this.tag = '',
    this.warn = false,
    this.mono = false,
    this.action,
  });

  final String title;
  final String line;
  final String tag;

  /// The tag in the warning colour: soon, or something wrong.
  final bool warn;

  /// The line is a code.
  final bool mono;
  final ({PiumaIcon icon, String label, VoidCallback onTap})? action;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return Semantics(
      container: true,
      label: [title, line, tag].where((s) => s.isNotEmpty).join(', '),
      child: GestureDetector(
        onTap: onTap,
        behavior: HitTestBehavior.opaque,
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
          child: Row(
            children: [
              Expanded(
                child: ExcludeSemantics(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        title,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: PiumaType.body.copyWith(
                          fontWeight: FontWeight.w600,
                          height: 1.3,
                          color: c.fg,
                        ),
                      ),
                      if (line.isNotEmpty)
                        Text(
                          line,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: TextStyle(
                            fontFamily: mono
                                ? PiumaFonts.mono
                                : PiumaFonts.sans,
                            fontSize: 12,
                            height: 1.3,
                            color: c.muted,
                          ),
                        ),
                    ],
                  ),
                ),
              ),
              if (tag.isNotEmpty) ...[
                const SizedBox(width: 10),
                ExcludeSemantics(
                  child: Text(
                    tag,
                    style: TextStyle(
                      fontFamily: PiumaFonts.sans,
                      fontSize: 12,
                      fontWeight: FontWeight.w600,
                      color: warn ? c.warn : c.muted,
                    ),
                  ),
                ),
              ],
              if (action case final a?) ...[
                const SizedBox(width: 8),
                PiumaPressable(
                  onTap: a.onTap,
                  semanticLabel: a.label,
                  child: Container(
                    width: 36,
                    height: 36,
                    decoration: BoxDecoration(
                      color: c.surface,
                      shape: BoxShape.circle,
                      border: Border.all(color: c.line),
                    ),
                    child: Center(
                      child: PiumaIconView(a.icon, size: 16, color: c.fg),
                    ),
                  ),
                ),
              ],
            ],
          ),
        ),
      ),
    );
  }
}
