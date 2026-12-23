part of '../vault.dart';

/// Spending's month, back and forth, and Export month.
class _MonthBar extends StatelessWidget {
  const _MonthBar({
    required this.label,
    required this.onPrevious,
    required this.onNext,
    required this.onExport,
  });

  final String label;
  final VoidCallback? onPrevious;
  final VoidCallback? onNext;
  final VoidCallback? onExport;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    Widget arrow(PiumaIcon icon, String label, VoidCallback? onTap) =>
        PiumaPressable(
          onTap: onTap,
          semanticLabel: label,
          child: SizedBox(
            width: 36,
            height: 36,
            child: Center(
              child: PiumaIconView(
                icon,
                size: 18,
                color: onTap == null ? c.line : c.muted,
              ),
            ),
          ),
        );
    return Row(
      children: [
        arrow(PiumaIcon.chevronLeft, l.vaultPrevMonth, onPrevious),
        Expanded(
          child: Text(
            label,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: PiumaType.body.copyWith(
              fontWeight: FontWeight.w600,
              color: c.fg,
            ),
          ),
        ),
        if (onNext != null)
          arrow(PiumaIcon.chevronRight, l.vaultNextMonth, onNext),
        if (onExport case final onExport?) ...[
          const SizedBox(width: 4),
          _SmallButton(
            label: l.vaultExportMonth,
            icon: PiumaIcon.download,
            onTap: onExport,
          ),
        ],
      ],
    );
  }
}

/// Spent or Money in.
class _Switch extends StatelessWidget {
  const _Switch({
    required this.left,
    required this.right,
    required this.rightOn,
    required this.onChanged,
  });

  final String left;
  final String right;
  final bool rightOn;
  final ValueChanged<bool> onChanged;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final instant = reduceMotion(context);
    Widget tab(String label, bool on, bool value) => Expanded(
      child: Semantics(
        selected: on,
        child: PiumaPressable(
          onTap: () => onChanged(value),
          semanticLabel: label,
          child: AnimatedContainer(
            duration: instant ? Duration.zero : PiumaMotion.press,
            curve: PiumaMotion.curve,
            height: 32,
            decoration: BoxDecoration(
              color: on ? c.surface : c.chip,
              borderRadius: BorderRadius.circular(9),
            ),
            child: Center(
              child: ExcludeSemantics(
                child: Text(
                  label,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    fontFamily: PiumaFonts.sans,
                    fontSize: 13,
                    fontWeight: on ? FontWeight.w600 : FontWeight.w500,
                    color: on ? c.fg : c.muted,
                  ),
                ),
              ),
            ),
          ),
        ),
      ),
    );
    return Container(
      padding: const EdgeInsets.all(3),
      decoration: BoxDecoration(
        color: c.chip,
        borderRadius: BorderRadius.circular(PiumaRadius.row),
      ),
      child: Row(
        children: [tab(left, !rightOn, false), tab(right, rightOn, true)],
      ),
    );
  }
}

/// What in Spending needs you, in a warm box: one line each.
class _NeedsBox extends StatelessWidget {
  const _NeedsBox(this.lines);

  final List<(String, String, VoidCallback)> lines;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 6),
      decoration: BoxDecoration(
        color: c.warnSoft,
        borderRadius: BorderRadius.circular(PiumaRadius.group),
        border: Border.all(color: c.warnLine),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          for (final (title, rest, onTap) in lines)
            Semantics(
              container: true,
              button: true,
              label: [title, rest].where((s) => s.isNotEmpty).join(', '),
              child: GestureDetector(
                onTap: onTap,
                behavior: HitTestBehavior.opaque,
                child: Padding(
                  padding: const EdgeInsets.symmetric(vertical: 6),
                  child: ExcludeSemantics(
                    child: Row(
                      children: [
                        _Dot(color: c.warn, size: 7),
                        const SizedBox(width: 8),
                        Expanded(
                          child: Text.rich(
                            TextSpan(
                              children: [
                                TextSpan(
                                  text: title,
                                  style: const TextStyle(
                                    fontWeight: FontWeight.w600,
                                  ),
                                ),
                                if (rest.isNotEmpty) TextSpan(text: ' · $rest'),
                              ],
                            ),
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: TextStyle(
                              fontFamily: PiumaFonts.sans,
                              fontSize: 13,
                              color: c.fg,
                            ),
                          ),
                        ),
                      ],
                    ),
                  ),
                ),
              ),
            ),
        ],
      ),
    );
  }
}

/// Spending's rows: who, what and "via PayPal", the sum, PDF and day.
class _Ledger extends StatelessWidget {
  const _Ledger({
    required this.rows,
    required this.onTap,
    required this.onFile,
  });

  final List<SpendRow> rows;
  final ValueChanged<SpendRow> onTap;
  final ValueChanged<SpendRow> onFile;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final locale = Localizations.localeOf(context).toLanguageTag();
    final tints = _tints(context);
    final ink = _ink(context);
    final squares = [
      (tints.amber, ink.amber),
      (c.soft, c.accentText),
      (tints.teal, ink.teal),
      (tints.coral, ink.coral),
      (c.chip, c.muted),
    ];
    return _Rows([
      for (final r in rows)
        Builder(
          builder: (context) {
            final money = r.amount == null
                ? ''
                : '${r.moneyIn ? '+' : ''}${vaultMoney(r.amount!, r.currency, locale)}';
            final what = [
              r.what,
              if (r.via.isNotEmpty) l.vaultVia(r.via),
            ].where((s) => s.isNotEmpty).join(' · ');
            final day = DateFormat.MMMd(locale).format(r.day);
            final who = r.who.trim();
            final (bg, fg) =
                squares[who.toLowerCase().codeUnits.fold(0, (a, b) => a + b) %
                    squares.length];
            return Semantics(
              container: true,
              label: [who, what, money, day].join(', '),
              child: GestureDetector(
                onTap: () => onTap(r),
                behavior: HitTestBehavior.opaque,
                child: Padding(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 14,
                    vertical: 11,
                  ),
                  child: Row(
                    children: [
                      ExcludeSemantics(
                        child: Container(
                          width: 34,
                          height: 34,
                          decoration: BoxDecoration(
                            color: bg,
                            borderRadius: BorderRadius.circular(
                              PiumaRadius.button,
                            ),
                          ),
                          child: Center(
                            child: Text(
                              who.isEmpty
                                  ? '·'
                                  : String.fromCharCode(who.runes.first)
                                        .toUpperCase(),
                              style: TextStyle(
                                fontFamily: PiumaFonts.sans,
                                fontSize: 13,
                                fontWeight: FontWeight.w600,
                                color: fg,
                              ),
                            ),
                          ),
                        ),
                      ),
                      const SizedBox(width: 12),
                      Expanded(
                        child: ExcludeSemantics(
                          child: _Titled(title: who, line: what, small: true),
                        ),
                      ),
                      const SizedBox(width: 10),
                      Column(
                        crossAxisAlignment: CrossAxisAlignment.end,
                        children: [
                          ExcludeSemantics(
                            child: Text(
                              money,
                              style: PiumaType.body.copyWith(
                                fontWeight: FontWeight.w600,
                                height: 1.3,
                                fontFeatures: const [
                                  FontFeature.tabularFigures(),
                                ],
                                color: r.moneyIn ? c.ok : c.fg,
                              ),
                            ),
                          ),
                          Row(
                            mainAxisSize: MainAxisSize.min,
                            children: [
                              if (r.file != null) ...[
                                PiumaPressable(
                                  onTap: () => onFile(r),
                                  semanticLabel: l.vaultOpenFile,
                                  child: Container(
                                    height: 16,
                                    padding: const EdgeInsets.symmetric(
                                      horizontal: 5,
                                    ),
                                    decoration: BoxDecoration(
                                      color: c.chip,
                                      borderRadius: BorderRadius.circular(4),
                                    ),
                                    child: Center(
                                      widthFactor: 1,
                                      child: ExcludeSemantics(
                                        child: Text(
                                          'PDF',
                                          style: TextStyle(
                                            fontFamily: PiumaFonts.sans,
                                            fontSize: PiumaFontSize.label,
                                            fontWeight: FontWeight.w600,
                                            letterSpacing: 0.4,
                                            color: c.muted,
                                          ),
                                        ),
                                      ),
                                    ),
                                  ),
                                ),
                                const SizedBox(width: 4),
                              ],
                              ExcludeSemantics(
                                child: Text(
                                  day,
                                  style: TextStyle(
                                    fontFamily: PiumaFonts.sans,
                                    fontSize: 12,
                                    height: 1.3,
                                    color: c.muted,
                                  ),
                                ),
                              ),
                            ],
                          ),
                        ],
                      ),
                    ],
                  ),
                ),
              ),
            );
          },
        ),
    ]);
  }
}
