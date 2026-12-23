part of '../vault.dart';

/// "‹ Inbox", "‹ Vault": back, at the top of a phone page.
class _BackTo extends StatelessWidget {
  const _BackTo({required this.label, required this.onTap});

  final String label;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return Padding(
      padding: const EdgeInsets.fromLTRB(8, 4, 8, 4),
      child: Align(
        alignment: AlignmentDirectional.centerStart,
        child: PiumaPressable(
          onTap: onTap,
          semanticLabel: label,
          child: SizedBox(
            height: 44,
            child: Padding(
              padding: const EdgeInsetsDirectional.fromSTEB(4, 0, 10, 0),
              child: Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  PiumaIconView(
                    PiumaIcon.chevronLeft,
                    size: 22,
                    color: c.accentText,
                  ),
                  const SizedBox(width: 2),
                  ExcludeSemantics(
                    child: Text(
                      label,
                      style: TextStyle(
                        fontSize: PiumaFontSize.large,
                        color: c.accentText,
                      ),
                    ),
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

/// A phone page's title and the line under it.
class _PageTitle extends StatelessWidget {
  const _PageTitle({required this.title, required this.line});

  final String title;
  final String? line;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    return Padding(
      padding: const EdgeInsets.fromLTRB(20, 8, 20, 12),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Semantics(
            header: true,
            child: Text(
              title,
              style: TextStyle(
                fontFamily: PiumaFonts.sans,
                fontSize: 30,
                height: 1.2,
                fontWeight: FontWeight.w600,
                letterSpacing: -0.9,
                color: c.fg,
              ),
            ),
          ),
          if (line case final line?) ...[
            const SizedBox(height: 2),
            Text(
              line,
              style: TextStyle(
                fontFamily: PiumaFonts.sans,
                fontSize: PiumaFontSize.medium,
                color: c.muted,
              ),
            ),
          ],
        ],
      ),
    );
  }
}

/// `VaultRethinkToApprove` 1 and 4: Now, what needs you and what happens
/// today, what is on its way, done things in a line each, then a tile
/// per category.
class PhoneVault extends StatefulWidget {
  const PhoneVault({
    super.key,
    required this.source,
    required this.now,
    required this.onBack,
    required this.onOpen,
    required this.onToast,
    required this.onCategory,
    this.account,
  });

  final MailSource source;
  final DateTime Function() now;
  final VoidCallback onBack;
  final ValueChanged<MailRow> onOpen;
  final ValueChanged<String> onToast;

  /// Opens a category's page over this one.
  final ValueChanged<VaultCategory> onCategory;
  final int? account;

  @override
  State<PhoneVault> createState() => _PhoneVaultState();
}

class _PhoneVaultState extends State<PhoneVault>
    with AccountData<PhoneVault, List<VaultCard>>, _Cards<PhoneVault> {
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

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final locale = Localizations.localeOf(context).toLanguageTag();
    final v = view();
    final cats = v.categories;
    final sections = [
      (l.vaultNeedsYou, needCards(v)),
      (v.happensToday ? l.vaultToday : l.vaultNext, todayCards(v)),
      (l.vaultOnTheWay, onTheWay(v)),
    ];
    final folds = foldLines(v, widget.onCategory);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        _BackTo(label: l.inbox, onTap: widget.onBack),
        Expanded(
          child: ColoredBox(
            color: c.bg,
            child: ListView(
              padding: EdgeInsets.zero,
              children: [
                _PageTitle(
                  title: l.folderVault,
                  line: cards == null || (failed && v.isEmpty)
                      ? null
                      : summary(),
                ),
                if (failed && v.isEmpty)
                  Padding(
                    padding: const EdgeInsets.fromLTRB(20, 8, 20, 20),
                    child: LoadFailed(
                      text: l.vaultFailed,
                      onRetry: retry,
                      phone: true,
                    ),
                  )
                else if (cards != null && v.isEmpty)
                  Padding(
                    padding: const EdgeInsets.fromLTRB(20, 8, 20, 20),
                    child: Text(
                      l.vaultEmpty,
                      style: PiumaType.body.copyWith(color: c.muted),
                    ),
                  ),
                for (final (i, (label, items)) in sections.indexed)
                  if (items.isNotEmpty) ...[
                    _SectionLabel(label, top: i > 0),
                    for (final item in items)
                      Padding(
                        padding: const EdgeInsets.fromLTRB(16, 10, 16, 0),
                        child: item,
                      ),
                  ],
                if (folds.isNotEmpty)
                  Padding(
                    padding: const EdgeInsets.fromLTRB(16, 12, 16, 0),
                    child: Column(children: folds),
                  ),
                if (cats.isNotEmpty) ...[
                  _SectionLabel(l.vaultEverything),
                  Padding(
                    padding: const EdgeInsets.fromLTRB(16, 10, 16, 0),
                    child: Column(
                      children: [
                        for (var i = 0; i < cats.length; i += 2)
                          Padding(
                            padding: EdgeInsets.only(top: i == 0 ? 0 : 10),
                            child: Row(
                              children: [
                                for (final k in cats.skip(i).take(2)) ...[
                                  if (k != cats[i]) const SizedBox(width: 10),
                                  Expanded(
                                    child: _CategoryTile(
                                      category: k,
                                      line: vaultCategoryLine(l, v, k, locale),
                                      flagged: v.flagged(k),
                                      onTap: () => widget.onCategory(k),
                                    ),
                                  ),
                                ],
                                if (i + 1 >= cats.length) ...[
                                  const SizedBox(width: 10),
                                  const Expanded(child: SizedBox()),
                                ],
                              ],
                            ),
                          ),
                      ],
                    ),
                  ),
                  _Footnote(l.vaultNotePhone),
                ],
              ],
            ),
          ),
        ),
      ],
    );
  }
}

/// A category's page on the phone, opened from its tile with "‹ Vault".
class PhoneVaultPage extends StatefulWidget {
  const PhoneVaultPage({
    super.key,
    required this.source,
    required this.now,
    required this.category,
    required this.onBack,
    required this.onOpen,
    required this.onToast,
    required this.onCategory,
    this.account,
  });

  final MailSource source;
  final DateTime Function() now;
  final VaultCategory category;
  final VoidCallback onBack;
  final ValueChanged<MailRow> onOpen;
  final ValueChanged<String> onToast;

  /// Opens another category: Subscriptions from Spending.
  final ValueChanged<VaultCategory> onCategory;
  final int? account;

  @override
  State<PhoneVaultPage> createState() => _PhoneVaultPageState();
}

class _PhoneVaultPageState extends State<PhoneVaultPage>
    with AccountData<PhoneVaultPage, List<VaultCard>>, _Cards<PhoneVaultPage> {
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

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final v = view();
    final cat = widget.category;
    // Paid, shipped or gone since it opened: say so, not a blank page.
    final empty = cards != null && v.count(cat) == 0;
    final broken = failed && v.count(cat) == 0;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        _BackTo(label: l.folderVault, onTap: widget.onBack),
        Expanded(
          child: ColoredBox(
            color: c.bg,
            child: ListView(
              padding: const EdgeInsets.only(bottom: PiumaSpace.s20),
              children: [
                _PageTitle(
                  title: vaultCategoryName(l, cat),
                  line: cards == null || empty ? null : categorySummary(v, cat),
                ),
                if (broken)
                  Padding(
                    padding: const EdgeInsets.fromLTRB(20, 8, 20, 20),
                    child: LoadFailed(
                      text: l.vaultFailed,
                      onRetry: retry,
                      phone: true,
                    ),
                  )
                else if (empty)
                  Padding(
                    padding: const EdgeInsets.fromLTRB(20, 8, 20, 20),
                    child: Text(
                      l.vaultCategoryEmpty,
                      style: PiumaType.body.copyWith(color: c.muted),
                    ),
                  )
                else if (cards != null)
                  for (final (i, item) in categoryItems(
                    v,
                    cat,
                    widget.onCategory,
                  ).indexed)
                    Padding(
                      padding: EdgeInsets.fromLTRB(16, i == 0 ? 0 : 10, 16, 0),
                      child: item,
                    ),
              ],
            ),
          ),
        ),
      ],
    );
  }
}

/// A category's tile under Now: its square, a dot when something in it
/// needs you, its name and what waits in it.
class _CategoryTile extends StatelessWidget {
  const _CategoryTile({
    required this.category,
    required this.line,
    required this.flagged,
    required this.onTap,
  });

  final VaultCategory category;
  final String line;
  final bool flagged;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final name = vaultCategoryName(l, category);
    final tint = _categoryTint(context, category);
    return Builder(
      builder: (context) => PiumaPressable(
        onTap: () {
          PiumaOrigin.from(context);
          onTap();
        },
        semanticLabel: [name, line, if (flagged) l.vaultFlagged].join(', '),
        child: ExcludeSemantics(
          child: Container(
            height: 84,
            padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 9),
            decoration: BoxDecoration(
              color: c.surface,
              borderRadius: BorderRadius.circular(PiumaRadius.group),
              border: Border.all(color: c.line),
            ),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              mainAxisAlignment: MainAxisAlignment.spaceBetween,
              children: [
                Row(
                  children: [
                    _Square(
                      icon: _categoryIcon(category),
                      bg: tint.bg,
                      ink: tint.ink,
                      size: 30,
                    ),
                    const Spacer(),
                    if (flagged) _Dot(color: c.warn),
                  ],
                ),
                _Titled(title: name, line: line, small: true),
              ],
            ),
          ),
        ),
      ),
    );
  }
}
