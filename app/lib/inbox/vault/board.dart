part of '../vault.dart';

/// `VaultRethinkToApprove`, desktop: Now as a strip across the top,
/// Needs you and Today, then the categories as a list on the left, the
/// one picked open beside it.
class VaultBoard extends StatefulWidget {
  const VaultBoard({
    super.key,
    required this.source,
    required this.now,
    required this.onOpen,
    required this.onToast,
    this.account,
  });

  final MailSource source;
  final DateTime Function() now;
  final ValueChanged<MailRow> onOpen;
  final ValueChanged<String> onToast;
  final int? account;

  @override
  State<VaultBoard> createState() => _VaultBoardState();
}

class _VaultBoardState extends State<VaultBoard>
    with AccountData<VaultBoard, List<VaultCard>>, _Cards<VaultBoard> {
  @override
  MailSource get source => widget.source;

  @override
  int? get account => widget.account;

  @override
  ValueChanged<String> get onToast => widget.onToast;

  @override
  ValueChanged<MailRow> get onOpen => widget.onOpen;

  @override
  DateTime Function() get now => widget.now;

  VaultCategory? _picked;

  void _pick(VaultCategory c) => setState(() => _picked = c);

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final locale = Localizations.localeOf(context).toLanguageTag();
    final v = view();
    final cats = v.categories;
    // What needs you opens first.
    final cat = cats.contains(_picked)
        ? _picked!
        : cats.where(v.flagged).firstOrNull ?? cats.firstOrNull;
    final needs = needCards(v);
    final today = todayCards(v);
    return ColoredBox(
      color: c.bg,
      child: LayoutBuilder(
        builder: (context, box) {
          const gap = PiumaSpace.s20;
          final inner = box.maxWidth - 56;
          final narrow = inner < 720;
          final strip = [
            if (needs.isNotEmpty) (l.vaultNeedsYou, needs),
            if (today.isNotEmpty)
              (v.happensToday ? l.vaultToday : l.vaultNext, today),
          ];
          final columns = narrow ? 1 : 2;
          final width = (inner - gap * (columns - 1)) / columns;
          return SingleChildScrollView(
            padding: const EdgeInsets.fromLTRB(28, 22, 28, 28),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Wrap(
                  crossAxisAlignment: WrapCrossAlignment.end,
                  spacing: PiumaSpace.s12,
                  children: [
                    Semantics(
                      header: true,
                      child: Text(
                        l.folderVault,
                        style: TextStyle(
                          fontFamily: PiumaFonts.sans,
                          fontSize: 28,
                          height: 1.1,
                          fontWeight: FontWeight.w600,
                          letterSpacing: -0.84,
                          color: c.fg,
                        ),
                      ),
                    ),
                    if (cards != null && !(failed && v.isEmpty))
                      Padding(
                        padding: const EdgeInsets.only(bottom: 2),
                        child: Text(
                          summary(),
                          style: TextStyle(
                            fontFamily: PiumaFonts.sans,
                            fontSize: 13,
                            color: c.muted,
                          ),
                        ),
                      ),
                  ],
                ),
                const SizedBox(height: PiumaSpace.s20),
                if (failed && v.isEmpty)
                  LoadFailed(text: l.vaultFailed, onRetry: retry)
                else if (cards != null && v.isEmpty)
                  Text(
                    l.vaultEmpty,
                    style: PiumaType.body.copyWith(color: c.muted),
                  ),
                if (strip.isNotEmpty) ...[
                  Wrap(
                    spacing: gap,
                    runSpacing: gap,
                    children: [
                      for (final (label, items) in strip)
                        SizedBox(
                          width: width,
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.stretch,
                            children: [
                              _SectionLabel(label, top: false),
                              for (final item in items) ...[
                                const SizedBox(height: PiumaSpace.s12),
                                item,
                              ],
                            ],
                          ),
                        ),
                    ],
                  ),
                  const SizedBox(height: 28),
                ],
                if (cat != null && narrow) ...[
                  Wrap(
                    spacing: 6,
                    runSpacing: 6,
                    children: [
                      for (final k in cats)
                        FilterPill(
                          label: vaultCategoryName(l, k),
                          selected: k == cat,
                          onTap: () => _pick(k),
                        ),
                    ],
                  ),
                  const SizedBox(height: PiumaSpace.s20),
                  _page(v, cat),
                ] else if (cat != null)
                  Row(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      SizedBox(
                        width: 264,
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.stretch,
                          children: [
                            _SectionLabel(l.vaultEverything, top: false),
                            const SizedBox(height: PiumaSpace.s8),
                            for (final k in cats)
                              _CategoryItem(
                                category: k,
                                line: vaultCategoryLine(l, v, k, locale),
                                flagged: v.flagged(k),
                                selected: k == cat,
                                onTap: () => _pick(k),
                              ),
                          ],
                        ),
                      ),
                      const SizedBox(width: 28),
                      Expanded(
                        child: Align(
                          alignment: AlignmentDirectional.topStart,
                          child: ConstrainedBox(
                            constraints: const BoxConstraints(maxWidth: 720),
                            child: _page(v, cat),
                          ),
                        ),
                      ),
                    ],
                  ),
              ],
            ),
          );
        },
      ),
    );
  }

  /// The category picked: its name and line, then what it holds.
  Widget _page(VaultView v, VaultCategory cat) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Semantics(
          header: true,
          child: Text(
            vaultCategoryName(l, cat),
            style: TextStyle(
              fontFamily: PiumaFonts.sans,
              fontSize: 20,
              height: 1.2,
              fontWeight: FontWeight.w600,
              letterSpacing: -0.4,
              color: c.fg,
            ),
          ),
        ),
        const SizedBox(height: 2),
        Text(
          categorySummary(v, cat),
          style: TextStyle(
            fontFamily: PiumaFonts.sans,
            fontSize: 13,
            color: c.muted,
          ),
        ),
        for (final item in categoryItems(v, cat, _pick)) ...[
          const SizedBox(height: PiumaSpace.s12),
          item,
        ],
      ],
    );
  }
}

/// A category in the desktop board's list: picked, it opens beside.
class _CategoryItem extends StatelessWidget {
  const _CategoryItem({
    required this.category,
    required this.line,
    required this.flagged,
    required this.selected,
    required this.onTap,
  });

  final VaultCategory category;
  final String line;
  final bool flagged;
  final bool selected;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final name = vaultCategoryName(l, category);
    final tint = _categoryTint(context, category);
    final instant = reduceMotion(context);
    return Semantics(
      selected: selected,
      child: PiumaPressable(
        onTap: onTap,
        semanticLabel: [name, line, if (flagged) l.vaultFlagged].join(', '),
        child: ExcludeSemantics(
          child: AnimatedContainer(
            duration: instant ? Duration.zero : PiumaMotion.press,
            curve: PiumaMotion.curve,
            height: 54,
            padding: const EdgeInsets.symmetric(horizontal: 10),
            decoration: BoxDecoration(
              color: selected ? c.surface : c.bg,
              borderRadius: BorderRadius.circular(PiumaRadius.row),
              border: Border.all(color: selected ? c.line : c.bg),
            ),
            child: Row(
              children: [
                _Square(
                  icon: _categoryIcon(category),
                  bg: tint.bg,
                  ink: tint.ink,
                  size: 30,
                ),
                const SizedBox(width: 10),
                Expanded(
                  child: _Titled(title: name, line: line, small: true),
                ),
                if (flagged) ...[const SizedBox(width: 8), _Dot(color: c.warn)],
              ],
            ),
          ),
        ),
      ),
    );
  }
}
