part of '../vault.dart';

/// Days from today to [day], by the calendar.
int _daysTo(DateTime day, DateTime now) => vaultDaysTo(day, now);

/// "Today", "Tomorrow", the weekday this week, else "Oct 30".
String vaultWhen(
  AppLocalizations l,
  DateTime day,
  DateTime now,
  String locale, {
  bool lower = false,
}) {
  final days = _daysTo(day, now);
  if (days == 0) return lower ? l.dayToday : l.vaultToday;
  if (days == 1) return lower ? l.dayTomorrow : l.vaultTomorrow;
  if (days > 1 && days < 7) return DateFormat.EEEE(locale).format(day);
  return DateFormat.MMMd(locale).format(day);
}

/// "Fri 7", the short day of a leg or a booking.
String _short(DateTime day, String locale) =>
    '${DateFormat.E(locale).format(day)} ${day.day}';

/// What the header of Now says: "2 things need you · a train today".
String vaultSummary(AppLocalizations l, VaultView v) {
  final today = v.firstToday;
  final parts = [
    v.needs.isEmpty ? l.vaultAllClear : l.vaultNeedCount(v.needs.length),
    if (today != null)
      l.vaultTodayKind(
        today.kind == VaultKind.flight
            ? 'flight'
            : today.travel.isEmpty
            ? 'other'
            : today.travel,
      ),
  ];
  return parts.join(' · ');
}

/// The inbox tile's line: the first thing that needs you, else what
/// happens today ("Train 16:35"), else the nearest parcel.
String vaultStatus(
  AppLocalizations l,
  VaultView v,
  DateTime now,
  String locale,
) {
  if (v.needs.firstOrNull case final need?) {
    return _needTitle(l, need, now, locale, short: true);
  }
  if (v.firstToday case final c?) {
    return '${_legKind(l, c)} ${c.time}'.trim();
  }
  final parcel = v.parcels.where((p) => p.day != null).firstOrNull;
  if (parcel != null) {
    return l.vaultArrives(vaultWhen(l, parcel.day!, now, locale, lower: true));
  }
  return l.vaultAllClear;
}

/// "Train", "Flight", "Check-in": what a leg is, for the tile.
String _legKind(AppLocalizations l, VaultCard c) => c.kind == VaultKind.flight
    ? l.vaultLegKind('flight')
    : l.vaultLegKind(c.travel.isEmpty ? 'other' : c.travel);

/// What a need says first: "Payment failed · Notepad Cloud", "Ship by
/// Thursday". [short] leaves the name out, for the inbox tile.
String _needTitle(
  AppLocalizations l,
  VaultNeed n,
  DateTime now,
  String locale, {
  bool short = false,
}) {
  String when(DateTime d) => vaultWhen(l, d, now, locale, lower: true);
  final c = n.card;
  final day = n.day;
  return switch (n.kind) {
    VaultNeedKind.failed when short => l.vaultPaymentFailed,
    VaultNeedKind.failed => l.vaultNeedFailed(_who(c)),
    VaultNeedKind.due when day != null && _daysTo(day, now) < 0 =>
      l.vaultWasDue(when(day)),
    VaultNeedKind.due ||
    VaultNeedKind.deadline when day != null => l.vaultDue(when(day)),
    VaultNeedKind.toShip when day != null => l.vaultShipBy(when(day)),
    VaultNeedKind.toShip => l.vaultToShip,
    VaultNeedKind.pickup when day != null => l.vaultPickUpBy(when(day)),
    VaultNeedKind.pickup => l.vaultReadyPickup,
    VaultNeedKind.renews => l.vaultRenewsWhen(when(day!)),
    VaultNeedKind.ending => l.vaultEndsWhen(when(day!)),
    _ => c.title,
  };
}

/// Who a card is from: the shop, else the sender.
String _who(VaultCard c) => c.merchant.isNotEmpty ? c.merchant : c.row.fromName;

/// Formats cents in their currency, as the locale writes money.
String vaultMoney(int cents, String currency, String locale) {
  final f = NumberFormat.simpleCurrency(
    locale: locale,
    name: currency.isEmpty ? null : currency,
  );
  return f.format(cents / 100);
}

String _money(VaultCard c, String locale) =>
    c.amount == null ? '' : vaultMoney(c.amount!, c.currency, locale);

/// Opens a place in the maps app the system has.
Uri directionsTo(String address) {
  final q = Uri.encodeQueryComponent(address);
  return switch (defaultTargetPlatform) {
    TargetPlatform.android => Uri.parse('geo:0,0?q=$q'),
    TargetPlatform.iOS ||
    TargetPlatform.macOS => Uri.parse('https://maps.apple.com/?q=$q'),
    _ => Uri.parse('https://www.openstreetmap.org/search?query=$q'),
  };
}

/// A category's name.
String vaultCategoryName(AppLocalizations l, VaultCategory c) => switch (c) {
  VaultCategory.parcels => l.vaultCatParcels,
  VaultCategory.spending => l.vaultCatSpending,
  VaultCategory.trips => l.vaultCatTrips,
  VaultCategory.sales => l.vaultCatSales,
  VaultCategory.subscriptions => l.vaultCatSubscriptions,
  VaultCategory.returns => l.vaultCatReturns,
  VaultCategory.deadlines => l.vaultCatDeadlines,
  VaultCategory.bookings => l.vaultCatBookings,
  VaultCategory.vouchers => l.vaultCatVouchers,
  VaultCategory.documents => l.vaultCatDocuments,
};

/// A category's icon.
PiumaIcon _categoryIcon(VaultCategory c) => switch (c) {
  VaultCategory.parcels => PiumaIcon.parcel,
  VaultCategory.spending => PiumaIcon.receipt,
  VaultCategory.trips => PiumaIcon.train,
  VaultCategory.sales => PiumaIcon.tag,
  VaultCategory.subscriptions => PiumaIcon.repeat,
  VaultCategory.returns => PiumaIcon.giveBack,
  VaultCategory.deadlines => PiumaIcon.calendar,
  VaultCategory.bookings => PiumaIcon.ticket,
  VaultCategory.vouchers => PiumaIcon.gift,
  VaultCategory.documents => PiumaIcon.document,
};

/// The tints of a square, and the ink on them.
({Color bg, Color ink}) _categoryTint(BuildContext context, VaultCategory c) {
  final colors = PiumaTheme.of(context);
  final t = _tints(context);
  final ink = _ink(context);
  return switch (c) {
    VaultCategory.parcels => (bg: t.amber, ink: ink.amber),
    VaultCategory.trips => (bg: colors.soft, ink: colors.accentText),
    VaultCategory.sales ||
    VaultCategory.vouchers => (bg: t.teal, ink: ink.teal),
    VaultCategory.subscriptions ||
    VaultCategory.bookings => (bg: t.coral, ink: ink.coral),
    VaultCategory.deadlines => (bg: colors.warnSoft, ink: colors.warn),
    _ => (bg: colors.chip, ink: colors.muted),
  };
}

/// What a category's tile says under its name: what waits in it.
String vaultCategoryLine(
  AppLocalizations l,
  VaultView v,
  VaultCategory c,
  String locale,
) {
  final now = v.now;
  String when(DateTime d) => vaultWhen(l, d, now, locale);
  String day(DateTime d) => DateFormat.MMMd(locale).format(d);
  switch (c) {
    case VaultCategory.parcels:
      return [
        if (v.pickups.isNotEmpty) l.vaultToPickUp(v.pickups.length),
        if (v.parcels.isNotEmpty) l.vaultOnWayCount(v.parcels.length),
        if (v.pickups.isEmpty && v.parcels.isEmpty)
          l.vaultDeliveredCount(v.delivered.length),
      ].join(' · ');
    case VaultCategory.spending:
      final t = v.total(DateTime(v.today.year, v.today.month));
      return l.vaultMonthMoney(
        DateFormat.MMMM(locale).format(v.today),
        vaultMoney(t.cents, t.currency, locale),
      );
    case VaultCategory.trips:
      if (v.current != null) return l.vaultOnTripNow;
      final next = v.trips.firstOrNull;
      if (next != null) return l.vaultNextWhen(when(next.start));
      return l.vaultPastCount(v.pastTrips.length + v.undated.length);
    case VaultCategory.sales:
      final ship = v.toShip.length;
      return ship > 0
          ? l.vaultToShipCount(ship)
          : l.vaultSoldCount(v.sales.length);
    case VaultCategory.subscriptions:
      final m = v.monthlyPlans;
      return m == null
          ? l.vaultPlansCount(v.plans.length)
          : l.vaultPlansLine(
              v.plans.length,
              vaultMoney(m.cents, m.currency, locale),
            );
    case VaultCategory.returns:
      final first = v.returnable.firstOrNull;
      return first != null
          ? l.vaultReturnUntil(v.returnable.length, day(first.returnUntil!))
          : l.vaultWarrantyCount(v.underWarranty.length);
    case VaultCategory.deadlines:
      final next = [
        ...v.toPay,
        ...v.deadlines,
      ].map((c) => c.day!).reduce((a, b) => a.isBefore(b) ? a : b);
      return l.vaultNextWhen(day(next));
    case VaultCategory.bookings:
      final b = v.bookings.first;
      final d = b.day;
      return d == null ? b.title : l.vaultTitleWhen(b.title, _short(d, locale));
    case VaultCategory.vouchers:
      final worth = v.vouchers.where((c) => c.amount != null).toList();
      if (worth.isEmpty) return l.vaultCodesCount(v.vouchers.length);
      final currency = worth.first.currency;
      final sum = worth
          .where((c) => c.currency == currency)
          .fold(0, (s, c) => s + c.amount!);
      return l.vaultCountMoney(
        v.vouchers.length,
        vaultMoney(sum, currency, locale),
      );
    case VaultCategory.documents:
      return _documentTitle(l, v.documents.first, locale);
  }
}

/// "Payslip · October", else the email's own title.
String _documentTitle(AppLocalizations l, VaultCard c, String locale) {
  final kind = l.vaultDocKind(c.status.isEmpty ? 'other' : c.status);
  if (c.status == 'payslip' || c.status == 'statement') {
    return '$kind · ${DateFormat.MMMM(locale).format(c.row.receivedAt)}';
  }
  return c.title.isEmpty ? kind : c.title;
}

/// Whether [day] is today or within [days] days.
bool _within(DateTime? day, DateTime today, int days) {
  if (day == null) return false;
  final d = _daysTo(day, today);
  return d >= 0 && d <= days;
}

/// "H:mm" of [d].
String _time(DateTime d) =>
    '${d.hour.toString().padLeft(2, '0')}:${d.minute.toString().padLeft(2, '0')}';
