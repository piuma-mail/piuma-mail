part of '../vault.dart';

/// The cards last read, per source and account: shown at once when the
/// Vault opens again, while they're read afresh.
final _lastVault = Expando<Map<int?, List<VaultCard>>>();

/// Loads the cards and follows changes, and builds what the desktop
/// board and the phone pages share.
mixin _Cards<T extends StatefulWidget> on State<T> {
  MailSource get source;
  int? get account;
  ValueChanged<String> get onToast;
  ValueChanged<MailRow> get onOpen;
  DateTime Function() get now;

  List<VaultCard>? cards;
  StreamSubscription<void>? _changes;

  /// Bills paid or unpaid here: they keep their place until the next
  /// visit, so the card doesn't jump away from the click.
  final placed = <String, bool>{};
  final _paid = <String, bool>{};

  /// Spending's month, and whether it shows money in.
  DateTime? month;
  bool moneyIn = false;

  /// Past trips unfolded.
  bool pastOpen = false;

  @override
  void initState() {
    super.initState();
    cards = _lastVault[source]?[account];
    _load();
    _changes = source.changes.listen((_) => _load());
  }

  @override
  void dispose() {
    _changes?.cancel();
    super.dispose();
  }

  Future<void> _load() async {
    final all = await source.vaultCards(account: account);
    (_lastVault[source] ??= {})[account] = all;
    if (mounted) setState(() => cards = all);
  }

  VaultView view() => VaultView(cards ?? const [], now(), placed: placed);

  /// As things are now, wherever the cards sit: what the header tells.
  String summary() => vaultSummary(
    AppLocalizations.of(context),
    VaultView(cards ?? const [], now()),
  );

  bool paid(VaultCard c) => _paid[c.key] ?? c.paid;

  Future<void> togglePaid(VaultCard c) async {
    final l = AppLocalizations.of(context);
    final now = !paid(c);
    setState(() {
      placed.putIfAbsent(c.key, () => c.paid);
      _paid[c.key] = now;
    });
    try {
      await source.setVaultPaid(c.key, now);
    } catch (_) {
      if (mounted) setState(() => _paid[c.key] = !now);
      onToast(l.vaultPaidFailed);
    }
  }

  /// Saves the card's file in Downloads and opens it.
  Future<void> openFile(VaultCard c, [MailAttachment? file]) async {
    file ??= c.file;
    if (file == null) return;
    final l = AppLocalizations.of(context);
    try {
      final path = await source.saveAttachment(c.row, file);
      onToast(l.attachmentSaved(file.name));
      if (!mounted || !await mayOpenFile(context, source, c.row, file, path)) {
        return;
      }
      await openLocalFile(path);
    } catch (_) {
      onToast(l.attachmentNotSaved(file.name));
    }
  }

  Future<void> copyCode(String code) async {
    final l = AppLocalizations.of(context);
    await Clipboard.setData(ClipboardData(text: code));
    onToast(l.vaultCodeCopied);
  }

  /// Export month: the month's receipts and invoices in Downloads, with
  /// a CSV of its rows for the accountant.
  Future<void> exportMonth(VaultView v, DateTime month) async {
    final l = AppLocalizations.of(context);
    final locale = Localizations.localeOf(context).toLanguageTag();
    final rows = v.rowsOf(month);
    String cell(String s) =>
        s.contains(RegExp(r'[",\n]')) ? '"${s.replaceAll('"', '""')}"' : s;
    final csv = StringBuffer('${l.vaultCsvHeader}\n');
    for (final r in rows.reversed) {
      csv.writeln(
        [
          DateFormat('yyyy-MM-dd').format(r.day),
          r.who,
          r.what,
          r.amount == null ? '' : (r.amount! / 100).toStringAsFixed(2),
          r.currency,
          r.via,
          r.file?.name ?? '',
          r.card.vatNumber,
        ].map(cell).join(','),
      );
    }
    final name =
        '${l.vaultCatSpending} ${DateFormat.yMMMM(locale).format(month)}.csv';
    try {
      var pdfs = 0;
      for (final r in rows) {
        final file = r.file;
        final from = r.fileCard;
        if (file == null || from == null) continue;
        await source.saveAttachment(from.row, file);
        pdfs++;
      }
      await source.saveText(name, csv.toString());
      onToast(l.vaultExported(pdfs, name));
    } catch (_) {
      onToast(l.vaultNotExported);
    }
  }

  // -------------------------------------------------------------------------
  // What Now shows, on the phone and across the top of the desktop board.

  /// A card per thing that needs you.
  List<Widget> needCards(VaultView v) => [for (final n in v.needs) _need(n)];

  Widget _need(VaultNeed n) {
    final c = n.card;
    if (n.kind == VaultNeedKind.due) {
      return _BillCard(
        card: c,
        paid: paid(c),
        now: now(),
        onTap: () => onOpen(c.row),
        onPaid: () => togglePaid(c),
        onFile: () => openFile(c),
      );
    }
    return _NeedCard(need: n, now: now(), onTap: () => onOpen(c.row));
  }

  /// What happens today, else next: a ticket for a ride, the flight's
  /// card, a booking's.
  List<Widget> todayCards(VaultView v) => [
    for (final c in v.upcoming) legCard(c),
  ];

  Widget legCard(VaultCard c) {
    if (c.kind == VaultKind.flight) {
      return _FlightCard(
        card: c,
        now: now(),
        onTap: () => onOpen(c.row),
        onFile: () => openFile(c),
      );
    }
    if (const ['train', 'ferry', 'bus'].contains(c.travel)) {
      return _RideCard(
        card: c,
        now: now(),
        onTap: () => onOpen(c.row),
        onFile: () => openFile(c),
      );
    }
    return _BookingCard(
      card: c,
      onTap: () => onOpen(c.row),
      onDirections: () => openExternalLink(directionsTo(c.address)),
    );
  }

  /// Parcels on their way to you.
  List<Widget> onTheWay(VaultView v) => [
    for (final p in v.parcels)
      _ParcelCard(card: p, now: now(), onTap: () => onOpen(p.row)),
  ];

  /// Done things, one line each: parcels delivered, the month's spending.
  List<Widget> foldLines(VaultView v, ValueChanged<VaultCategory> onCategory) {
    final l = AppLocalizations.of(context);
    final c = PiumaTheme.of(context);
    final locale = Localizations.localeOf(context).toLanguageTag();
    final t = v.total(DateTime(v.today.year, v.today.month));
    return [
      if (v.delivered.isNotEmpty)
        _FoldLine(
          dot: c.ok,
          label: l.vaultDeliveredWeek(v.delivered.length),
          onTap: () => onCategory(VaultCategory.parcels),
        ),
      if (t.count > 0)
        _FoldLine(
          dot: c.muted,
          label: l.vaultSpentIn(DateFormat.MMMM(locale).format(v.today)),
          value: vaultMoney(t.cents, t.currency, locale),
          onTap: () => onCategory(VaultCategory.spending),
        ),
    ];
  }

  // -------------------------------------------------------------------------
  // A category's page.

  /// The line under a category's title.
  String categorySummary(VaultView v, VaultCategory cat) {
    final l = AppLocalizations.of(context);
    final locale = Localizations.localeOf(context).toLanguageTag();
    switch (cat) {
      case VaultCategory.spending:
        final m = month ?? DateTime(v.today.year, v.today.month);
        final t = v.total(m, moneyIn: moneyIn);
        return [
          DateFormat.MMMM(locale).format(m),
          vaultMoney(t.cents, t.currency, locale),
          l.vaultReceipts(t.count),
        ].join(' · ');
      case VaultCategory.trips:
        final coming = v.trips.length - (v.current == null ? 0 : 1);
        final parts = [
          if (v.current != null) l.vaultOnTripNow,
          if (coming > 0) l.vaultComingUp(coming),
        ];
        return parts.isEmpty ? l.vaultNoTrips : parts.join(' · ');
      case VaultCategory.bookings:
        return l.vaultBookingsCount(v.bookings.length);
      case VaultCategory.documents:
        return l.vaultDocumentsCount(v.documents.length);
      default:
        return vaultCategoryLine(l, v, cat, locale);
    }
  }

  /// What a category's page holds, top to bottom.
  List<Widget> categoryItems(
    VaultView v,
    VaultCategory cat,
    ValueChanged<VaultCategory> onCategory,
  ) {
    final l = AppLocalizations.of(context);
    final locale = Localizations.localeOf(context).toLanguageTag();
    final today = now();
    String day(DateTime d) => DateFormat.MMMd(locale).format(d);
    String when(DateTime d) => vaultWhen(l, d, today, locale);
    switch (cat) {
      case VaultCategory.parcels:
        return [
          for (final p in v.pickups)
            _need(VaultNeed(VaultNeedKind.pickup, card: p, day: p.until)),
          ...onTheWay(v),
          for (final p in v.delivered)
            _DeliveredRow(card: p, now: today, onTap: () => onOpen(p.row)),
        ];
      case VaultCategory.spending:
        return _spending(v, onCategory);
      case VaultCategory.trips:
        return [
          for (final t in v.trips)
            _TripCard(trip: t, now: today, onLeg: (c) => onOpen(c.row)),
          for (final c in v.undated) legCard(c),
          if (v.pastTrips.isNotEmpty) ...[
            _RowButton(
              label: l.vaultPastTrips,
              value: l.vaultThisYear(
                v.pastTrips.where((t) => t.start.year == v.today.year).length,
              ),
              open: pastOpen,
              onTap: () => setState(() => pastOpen = !pastOpen),
            ),
            if (pastOpen)
              for (final t in v.pastTrips)
                _TripCard(trip: t, now: today, onLeg: (c) => onOpen(c.row)),
          ],
          _Footnote(l.vaultTripsNote),
        ];
      case VaultCategory.sales:
        return [
          _Rows([
            for (final s in v.sales)
              _Row(
                title: s.title.isEmpty ? _who(s) : s.title,
                line: s.amount == null
                    ? l.vaultSoldOnly(bidiArg(context, _who(s)))
                    : l.vaultSoldFor(
                        bidiArg(context, _who(s)),
                        _money(s, locale),
                      ),
                tag: s.paid
                    ? l.vaultPaidOut
                    : switch (s.stage) {
                        ParcelStage.delivered => l.vaultSaleReceived,
                        ParcelStage.shipped ||
                        ParcelStage.transit => l.vaultSaleOnWay,
                        ParcelStage.ordered when s.day != null => l.vaultShipBy(
                          when(s.day!),
                        ),
                        ParcelStage.ordered => l.vaultToShip,
                      },
                warn: !s.paid && s.stage == ParcelStage.ordered,
                onTap: () => onOpen(s.row),
              ),
          ]),
        ];
      case VaultCategory.subscriptions:
        return [
          _Rows([
            for (final p in v.plans)
              _Row(
                title: p.name,
                line: p.amount == null
                    ? ''
                    : l.vaultPerPeriod(
                        vaultMoney(p.amount!, p.currency, locale),
                        p.period.isEmpty ? 'other' : p.period,
                      ),
                tag: p.failed != null
                    ? l.vaultPaymentFailed
                    : p.ends != null
                    ? l.vaultEndsWhen(day(p.ends!))
                    : p.renews != null
                    ? l.vaultRenewsWhen(day(p.renews!))
                    : '',
                warn:
                    p.failed != null ||
                    _within((p.ends ?? p.renews), v.today, 7),
                onTap: () => onOpen((p.failed ?? p.card).row),
              ),
          ]),
        ];
      case VaultCategory.returns:
        return [
          if (v.returnable.isNotEmpty) ...[
            _SectionLabel(l.vaultCanGoBack),
            _Rows([
              for (final p in v.returnable)
                _Row(
                  title: p.card.title,
                  line: l.vaultDaysToReturn(
                    bidiArg(context, _who(p.card)),
                    p.card.returnDays > 0 ? p.card.returnDays : 14,
                  ),
                  tag: l.vaultUntilDay(day(p.returnUntil!)),
                  warn: _daysTo(p.returnUntil!, v.today) <= 3,
                  onTap: () => onOpen(p.card.row),
                ),
            ]),
          ],
          if (v.underWarranty.isNotEmpty) ...[
            _SectionLabel(l.vaultUnderWarranty),
            _Rows([
              for (final p in v.underWarranty)
                _Row(
                  title: p.card.title,
                  line: '${_who(p.card)} · ${l.vaultBought(day(p.bought))}',
                  tag: l.vaultWarrantyTo(
                    DateFormat.yMMM(locale).format(p.warrantyUntil),
                  ),
                  onTap: () => onOpen(p.card.row),
                ),
            ]),
          ],
        ];
      case VaultCategory.deadlines:
        final all = [...v.toPay, ...v.deadlines]
          ..sort((a, b) => a.day!.compareTo(b.day!));
        return [
          _Rows([
            for (final c in all)
              _Row(
                title: c.title,
                line: [
                  _who(c),
                  _money(c, locale),
                ].where((s) => s.isNotEmpty).join(' · '),
                tag: day(c.day!),
                warn: _daysTo(c.day!, v.today) <= 7,
                onTap: () => onOpen(c.row),
              ),
          ]),
        ];
      case VaultCategory.bookings:
        return [for (final c in v.bookings) legCard(c)];
      case VaultCategory.vouchers:
        return [
          _Rows([
            for (final c in v.vouchers)
              _Row(
                title: c.title.isEmpty ? _who(c) : c.title,
                line: [
                  c.code,
                  _money(c, locale),
                ].where((s) => s.isNotEmpty).join(' · '),
                tag: c.until == null ? '' : l.vaultUntilDay(day(c.until!)),
                warn: c.until != null && _daysTo(c.until!, v.today) <= 14,
                mono: c.code.isNotEmpty,
                action: c.code.isEmpty
                    ? null
                    : (
                        icon: PiumaIcon.copy,
                        label: l.vaultCopyCode,
                        onTap: () => copyCode(c.code),
                      ),
                onTap: () => onOpen(c.row),
              ),
          ]),
        ];
      case VaultCategory.documents:
        return [
          _Rows([
            for (final c in v.documents)
              _Row(
                title: _documentTitle(l, c, locale),
                line: c.file == null ? _who(c) : '${_who(c)} · PDF',
                tag: day(c.row.receivedAt),
                action: c.file == null
                    ? null
                    : (
                        icon: PiumaIcon.download,
                        label: l.vaultOpenFile,
                        onTap: () => openFile(c),
                      ),
                onTap: () => onOpen(c.row),
              ),
          ]),
        ];
    }
  }

  /// Spending (`VaultRethinkToApprove` 2): the month, Export month, Spent
  /// or Money in, what needs you, subscriptions, then the receipts.
  List<Widget> _spending(VaultView v, ValueChanged<VaultCategory> onCategory) {
    final l = AppLocalizations.of(context);
    final locale = Localizations.localeOf(context).toLanguageTag();
    final months = v.months;
    final m = month ?? months.first;
    final at = months.indexOf(m);
    final out = v.total(m);
    final back = v.total(m, moneyIn: true);
    final rows = v.rowsOf(m, moneyIn: moneyIn);
    final needs = [
      for (final n in v.needs)
        if (n.kind == VaultNeedKind.failed ||
            n.kind == VaultNeedKind.due ||
            n.kind == VaultNeedKind.renews)
          n,
    ];
    final plans = v.monthlyPlans;
    return [
      _MonthBar(
        label: DateFormat.yMMMM(locale).format(m),
        onPrevious: at < months.length - 1
            ? () => setState(() => month = months[at + 1])
            : null,
        onNext: at > 0 ? () => setState(() => month = months[at - 1]) : null,
        onExport: v.rowsOf(m).isEmpty ? null : () => exportMonth(v, m),
      ),
      _Switch(
        left: l.vaultSpentTab(vaultMoney(out.cents, out.currency, locale)),
        right: l.vaultMoneyInTab(vaultMoney(back.cents, back.currency, locale)),
        rightOn: moneyIn,
        onChanged: (v) => setState(() => moneyIn = v),
      ),
      if (needs.isNotEmpty && !moneyIn)
        _NeedsBox([
          for (final n in needs)
            (
              _needTitle(l, n, now(), locale, short: true),
              [
                _who(n.card),
                if (n.card.period.isNotEmpty && n.card.amount != null)
                  l.vaultPerPeriod(
                    _money(n.card, locale),
                    n.card.period.isEmpty ? 'other' : n.card.period,
                  )
                else if (n.card.amount != null)
                  _money(n.card, locale),
              ].join(' · '),
              () => onOpen(n.card.row),
            ),
        ]),
      if (v.plans.isNotEmpty && !moneyIn)
        _RowButton(
          icon: PiumaIcon.repeat,
          label: l.vaultSubscriptionsRow(v.plans.length),
          value: plans == null
              ? ''
              : l.vaultPerPeriod(
                  vaultMoney(plans.cents, plans.currency, locale),
                  'month',
                ),
          onTap: () => onCategory(VaultCategory.subscriptions),
        ),
      if (rows.isEmpty)
        _Footnote(l.vaultNothingThisMonth, center: false)
      else
        _Ledger(
          rows: rows,
          onTap: (r) => onOpen(r.card.row),
          onFile: (r) => openFile(r.fileCard!, r.file),
        ),
      _Footnote(l.vaultSpendingNote),
    ];
  }
}
