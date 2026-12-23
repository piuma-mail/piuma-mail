part of '../vault.dart';

/// The icon of a leg or a booking.
PiumaIcon _legIcon(VaultCard c) => c.kind == VaultKind.flight
    ? PiumaIcon.plane
    : switch (c.travel) {
        'train' => PiumaIcon.train,
        'ferry' => PiumaIcon.ferry,
        'bus' => PiumaIcon.bus,
        'stay' => PiumaIcon.bed,
        'parking' => PiumaIcon.parking,
        'car' => PiumaIcon.car,
        'event' || 'table' => PiumaIcon.ticket,
        _ => PiumaIcon.pin,
      };

/// A train, a ferry or a bus today or next (`VaultRethinkToApprove` 1):
/// leaving and arriving, then coach, seat, code and the ticket.
class _RideCard extends StatelessWidget {
  const _RideCard({
    required this.card,
    required this.now,
    required this.onTap,
    required this.onFile,
  });

  final VaultCard card;
  final DateTime now;
  final VoidCallback onTap;
  final VoidCallback onFile;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final locale = Localizations.localeOf(context).toLanguageTag();
    final header = [
      '${_legKind(l, card)} ${card.number}'.trim(),
      _who(card),
    ].where((s) => s.isNotEmpty).join(' · ');
    final start = vaultStart(card);
    final end = vaultEnd(card);
    final String when;
    if (start == null) {
      when = '';
    } else if (start.isAfter(now) && _daysTo(start, now) == 0) {
      final minutes = start.difference(now).inMinutes;
      when = minutes < 60
          ? l.vaultInMinutes(minutes)
          : l.vaultInHours((minutes / 60).round());
    } else if (!start.isAfter(now) && end != null && card.arrives.isNotEmpty) {
      when = l.vaultUntilTime(_time(end));
    } else {
      when = vaultWhen(l, start, now, locale);
    }
    final arrow = card.title.indexOf('→');
    final from = arrow < 0 ? card.title : card.title.substring(0, arrow).trim();
    final to = arrow < 0 ? '' : card.title.substring(arrow + 1).trim();
    Widget end_(String time, String place, {bool right = false}) => Column(
      crossAxisAlignment: right
          ? CrossAxisAlignment.end
          : CrossAxisAlignment.start,
      children: [
        Text(
          time.isEmpty ? '–' : time,
          style: TextStyle(
            fontFamily: PiumaFonts.sans,
            fontSize: 24,
            height: 1.15,
            fontWeight: FontWeight.w600,
            letterSpacing: -0.48,
            fontFeatures: const [FontFeature.tabularFigures()],
            color: c.fg,
          ),
        ),
        if (place.isNotEmpty)
          ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 140),
            child: Text(
              place,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              textAlign: right ? TextAlign.end : TextAlign.start,
              style: TextStyle(
                fontFamily: PiumaFonts.sans,
                fontSize: 13,
                height: 1.15,
                color: c.muted,
              ),
            ),
          ),
      ],
    );
    Widget fact(String label, String value, {bool mono = false}) => Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(
          label,
          style: TextStyle(
            fontFamily: PiumaFonts.sans,
            fontSize: 11,
            height: 1.3,
            color: c.muted,
          ),
        ),
        Text(
          value,
          style: TextStyle(
            fontFamily: mono ? PiumaFonts.mono : PiumaFonts.sans,
            fontSize: PiumaFontSize.medium,
            height: 1.3,
            fontWeight: mono ? FontWeight.w500 : FontWeight.w600,
            color: c.fg,
          ),
        ),
      ],
    );
    final facts = [
      if (card.coach.isNotEmpty) fact(l.vaultCoach, card.coach),
      if (card.seat.isNotEmpty) fact(l.vaultSeat, card.seat),
      if (card.code.isNotEmpty) fact(l.vaultCode, card.code, mono: true),
    ];
    return _Frame(
      onTap: onTap,
      label: [header, card.title, card.time, when].join(', '),
      padding: EdgeInsets.zero,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 14),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                Row(
                  children: [
                    Expanded(
                      child: Text(
                        header,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(
                          fontFamily: PiumaFonts.sans,
                          fontSize: 13,
                          color: c.muted,
                        ),
                      ),
                    ),
                    if (when.isNotEmpty)
                      Text(
                        when,
                        style: TextStyle(
                          fontFamily: PiumaFonts.sans,
                          fontSize: 13,
                          fontWeight: FontWeight.w600,
                          color: c.accentText,
                        ),
                      ),
                  ],
                ),
                const SizedBox(height: 10),
                Row(
                  children: [
                    end_(card.time, from),
                    const SizedBox(width: 10),
                    Expanded(
                      child: Row(
                        children: [
                          const Expanded(child: _Dashes()),
                          const SizedBox(width: 4),
                          PiumaIconView(
                            _legIcon(card),
                            size: 18,
                            color: c.accent,
                          ),
                          const SizedBox(width: 4),
                          const Expanded(child: _Dashes()),
                        ],
                      ),
                    ),
                    const SizedBox(width: 10),
                    end_(card.arrives, to, right: true),
                  ],
                ),
              ],
            ),
          ),
          if (facts.isNotEmpty || card.file != null) ...[
            const _Dashes(),
            Container(
              color: c.bg,
              padding: const EdgeInsets.symmetric(
                horizontal: PiumaSpace.s16,
                vertical: 10,
              ),
              child: Row(
                children: [
                  for (final f in facts) ...[
                    f,
                    const SizedBox(width: PiumaSpace.s16),
                  ],
                  const Spacer(),
                  if (card.file != null)
                    _FilledButton(label: l.vaultTicket, onTap: onFile),
                ],
              ),
            ),
          ],
        ],
      ),
    );
  }
}

/// A leg's title: "Flight VL 482 · MXP → LIS", else the booking's own.
String _legTitle(AppLocalizations l, VaultCard c) {
  if (c.kind == VaultKind.flight) {
    return l.vaultFlightLeg(c.number, c.origin, c.destination);
  }
  return c.title.isNotEmpty ? c.title : _who(c);
}

/// A leg's line: "Tue 20 · 16:35 → 17:20 · coach 4, seat 16", "Fri 7,
/// from 15:00 → Mon 10 · 3 nights", "Mon 19, 9:00 → Tue 20, 23:45 ·
/// code 278179".
String _legLine(AppLocalizations l, VaultCard c, String locale) {
  final day = c.day;
  if (day == null) return _who(c);
  final until = c.until;
  final ride =
      c.kind == VaultKind.flight ||
      const ['train', 'ferry', 'bus'].contains(c.travel);
  if (ride) {
    final seat = c.coach.isNotEmpty && c.seat.isNotEmpty
        ? l.vaultCoachSeat(c.coach, c.seat)
        : c.seat.isNotEmpty
        ? l.vaultSeatIs(c.seat)
        : '';
    return [
      _short(day, locale),
      c.arrives.isEmpty ? c.time : '${c.time} → ${c.arrives}',
      seat,
    ].where((s) => s.trim().isNotEmpty).join(' · ');
  }
  final stay = c.travel == 'stay';
  final from = [
    _short(day, locale),
    if (c.time.isNotEmpty) stay ? l.vaultFromTime(c.time) : c.time,
  ].join(', ');
  final to = until == null
      ? ''
      : [
          _short(until, locale),
          if (c.arrives.isNotEmpty && !stay) c.arrives,
        ].join(', ');
  final nights = stay && until != null
      ? DateTime.utc(
          until.year,
          until.month,
          until.day,
        ).difference(DateTime.utc(day.year, day.month, day.day)).inDays
      : 0;
  return [
    to.isEmpty ? from : '$from → $to',
    if (nights > 0) l.vaultNights(nights),
    if (c.code.isNotEmpty && !stay) l.vaultCodeIs(c.code),
  ].join(' · ');
}

/// A trip (`VaultRethinkToApprove` 3): where it goes and when, then its
/// legs in order. Done legs fade; the next one, soon, is in accent.
class _TripCard extends StatelessWidget {
  const _TripCard({required this.trip, required this.now, required this.onLeg});

  final VaultTrip trip;
  final DateTime now;
  final ValueChanged<VaultCard> onLeg;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final locale = Localizations.localeOf(context).toLanguageTag();
    final start = trip.start;
    final end = trip.end;
    final current = !start.isAfter(now) && end.isAfter(now);
    final past = !end.isAfter(now);
    final String when;
    if (current) {
      when = l.vaultTripNowBack(vaultWhen(l, end, now, locale, lower: true));
    } else if (start.year == end.year &&
        start.month == end.month &&
        start.day == end.day) {
      when = DateFormat.MMMd(locale).format(start);
    } else if (start.year == end.year && start.month == end.month) {
      when = '${DateFormat.MMMd(locale).format(start)}–${end.day}';
    } else {
      when =
          '${DateFormat.MMMd(locale).format(start)}–'
          '${DateFormat.MMMd(locale).format(end)}';
    }
    // The next leg is in accent while the trip is on or within a week.
    final soon = current || (!past && _daysTo(start, now) <= 7);
    final next = trip.legs
        .where((g) => vaultStart(g)!.isAfter(now))
        .firstOrNull;
    return _Frame(
      onTap: () => onLeg(trip.legs.first),
      label: '${trip.place}, $when',
      padding: const EdgeInsets.fromLTRB(16, 14, 16, 6),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Padding(
            padding: const EdgeInsets.only(bottom: 8),
            child: Row(
              crossAxisAlignment: CrossAxisAlignment.baseline,
              textBaseline: TextBaseline.alphabetic,
              children: [
                Expanded(
                  child: Text(
                    trip.place,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      fontFamily: PiumaFonts.sans,
                      fontSize: 17,
                      fontWeight: FontWeight.w600,
                      letterSpacing: -0.17,
                      color: c.fg,
                    ),
                  ),
                ),
                const SizedBox(width: 8),
                Text(
                  when,
                  style: TextStyle(
                    fontFamily: PiumaFonts.sans,
                    fontSize: 13,
                    fontWeight: FontWeight.w600,
                    color: current ? c.accentText : c.muted,
                  ),
                ),
              ],
            ),
          ),
          for (final g in trip.legs)
            _leg(context, g, accent: soon && g == next, locale: locale),
        ],
      ),
    );
  }

  Widget _leg(
    BuildContext context,
    VaultCard g, {
    required bool accent,
    required String locale,
  }) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final start = vaultStart(g)!;
    final end = vaultEnd(g)!;
    final done = !end.isAfter(now);
    final on = !done && !start.isAfter(now);
    final String tag;
    if (done) {
      tag = l.vaultLegDone;
    } else if (on) {
      tag = _daysTo(end, now) == 0
          ? l.vaultUntilTime(_time(end))
          : l.vaultUntilDay(_short(end, locale));
    } else if (accent) {
      tag = '${vaultWhen(l, start, now, locale)} ${g.time}'.trim();
    } else {
      tag = _short(start, locale);
    }
    final title = _legTitle(l, g);
    final line = _legLine(l, g, locale);
    return Semantics(
      container: true,
      label: [title, line, tag].join(', '),
      child: GestureDetector(
        onTap: () => onLeg(g),
        behavior: HitTestBehavior.opaque,
        child: Opacity(
          opacity: done ? 0.55 : 1,
          child: Container(
            padding: const EdgeInsets.symmetric(vertical: 9),
            decoration: BoxDecoration(
              border: Border(top: BorderSide(color: c.line)),
            ),
            child: ExcludeSemantics(
              child: Row(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  _Square(
                    icon: _legIcon(g),
                    bg: accent ? c.soft : c.chip,
                    ink: accent ? c.accentText : c.muted,
                    size: 32,
                  ),
                  const SizedBox(width: 12),
                  Expanded(
                    child: _Titled(
                      title: title,
                      line: line,
                      small: true,
                      lines: 2,
                    ),
                  ),
                  const SizedBox(width: 8),
                  Text(
                    tag,
                    style: TextStyle(
                      fontFamily: PiumaFonts.sans,
                      fontSize: 12,
                      fontWeight: FontWeight.w500,
                      color: accent ? c.accentText : c.muted,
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

class _FlightCard extends StatelessWidget {
  const _FlightCard({
    required this.card,
    required this.now,
    required this.onTap,
    required this.onFile,
  });

  final VaultCard card;
  final DateTime now;
  final VoidCallback onTap;
  final VoidCallback onFile;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final locale = Localizations.localeOf(context).toLanguageTag();
    final day = card.day;
    final header = day == null
        ? card.number
        : l.vaultFlight(card.number, DateFormat.MMMEd(locale).format(day));
    Widget end(String code, String city, String time, {bool right = false}) =>
        Column(
          crossAxisAlignment: right
              ? CrossAxisAlignment.end
              : CrossAxisAlignment.start,
          children: [
            Text(
              code,
              style: TextStyle(
                fontFamily: PiumaFonts.sans,
                fontSize: 30,
                height: 1.1,
                fontWeight: FontWeight.w600,
                letterSpacing: -0.6,
                color: c.fg,
              ),
            ),
            if (city.isNotEmpty || time.isNotEmpty)
              Text(
                city.isEmpty || time.isEmpty
                    ? '$city$time'
                    : l.vaultCityTime(city, time),
                style: TextStyle(
                  fontFamily: PiumaFonts.sans,
                  fontSize: 13,
                  height: 1.1,
                  color: c.muted,
                ),
              ),
          ],
        );
    Widget fact(String label, String value, {bool mono = false}) => Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(
          label,
          style: TextStyle(
            fontFamily: PiumaFonts.sans,
            fontSize: 11,
            height: 1.3,
            color: c.muted,
          ),
        ),
        Text(
          value,
          style: TextStyle(
            fontFamily: mono ? PiumaFonts.mono : PiumaFonts.sans,
            fontSize: PiumaFontSize.medium,
            height: 1.3,
            fontWeight: mono ? FontWeight.w500 : FontWeight.w600,
            color: c.fg,
          ),
        ),
      ],
    );
    final hasFacts =
        card.seat.isNotEmpty || card.code.isNotEmpty || card.file != null;
    return _Frame(
      onTap: onTap,
      label: [header, '${card.origin} ${card.destination}'].join(', '),
      padding: EdgeInsets.zero,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Padding(
            padding: const EdgeInsets.all(PiumaSpace.s16),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                Row(
                  children: [
                    Expanded(
                      child: Text(
                        header,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(
                          fontFamily: PiumaFonts.sans,
                          fontSize: 13,
                          color: c.muted,
                        ),
                      ),
                    ),
                    if (day != null)
                      Text(
                        l.vaultInDays(_daysTo(day, now)),
                        style: TextStyle(
                          fontFamily: PiumaFonts.sans,
                          fontSize: 13,
                          fontWeight: FontWeight.w600,
                          color: c.accentText,
                        ),
                      ),
                  ],
                ),
                const SizedBox(height: PiumaSpace.s12),
                Row(
                  children: [
                    end(card.origin, card.originCity, card.time),
                    const SizedBox(width: 10),
                    Expanded(
                      child: Row(
                        children: [
                          const Expanded(child: _Dashes()),
                          const SizedBox(width: 4),
                          PiumaIconView(
                            PiumaIcon.plane,
                            size: 18,
                            color: c.accent,
                          ),
                          const SizedBox(width: 4),
                          const Expanded(child: _Dashes()),
                        ],
                      ),
                    ),
                    const SizedBox(width: 10),
                    end(
                      card.destination,
                      card.destinationCity,
                      card.arrives,
                      right: true,
                    ),
                  ],
                ),
              ],
            ),
          ),
          if (hasFacts) ...[
            const _Dashes(),
            Container(
              color: c.bg,
              padding: const EdgeInsets.symmetric(
                horizontal: PiumaSpace.s16,
                vertical: PiumaSpace.s12,
              ),
              child: Row(
                children: [
                  if (card.seat.isNotEmpty) ...[
                    fact(l.vaultSeat, card.seat),
                    const SizedBox(width: PiumaSpace.s16),
                  ],
                  if (card.code.isNotEmpty)
                    fact(l.vaultCode, card.code, mono: true),
                  const Spacer(),
                  if (card.file != null)
                    PiumaPressable(
                      onTap: onFile,
                      semanticLabel: l.vaultBoardingPass,
                      child: Container(
                        height: 36,
                        padding: const EdgeInsets.symmetric(horizontal: 12),
                        decoration: BoxDecoration(
                          color: c.accent,
                          borderRadius: BorderRadius.circular(
                            PiumaRadius.button,
                          ),
                        ),
                        child: Center(
                          widthFactor: 1,
                          child: ExcludeSemantics(
                            child: Text(
                              l.vaultBoardingPass,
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
                    ),
                ],
              ),
            ),
          ],
        ],
      ),
    );
  }
}

/// A dashed line, as on a ticket.
class _Dashes extends StatelessWidget {
  const _Dashes();

  @override
  Widget build(BuildContext context) => SizedBox(
    height: 1,
    child: CustomPaint(painter: _DashPainter(PiumaTheme.of(context).line)),
  );
}

class _DashPainter extends CustomPainter {
  _DashPainter(this.color);

  final Color color;

  @override
  void paint(Canvas canvas, Size size) {
    final paint = Paint()
      ..color = color
      ..strokeWidth = 1;
    for (var x = 0.0; x < size.width; x += 6) {
      canvas.drawLine(
        Offset(x, 0.5),
        Offset((x + 3).clamp(0, size.width), 0.5),
        paint,
      );
    }
  }

  @override
  bool shouldRepaint(_DashPainter old) => old.color != color;
}

/// A table, a room or a ticket: the day in a square, the time and party.
class _BookingCard extends StatelessWidget {
  const _BookingCard({
    required this.card,
    required this.onTap,
    required this.onDirections,
  });

  final VaultCard card;
  final VoidCallback onTap;
  final VoidCallback onDirections;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final locale = Localizations.localeOf(context).toLanguageTag();
    final tints = _tints(context);
    final ink = _ink(context);
    final day = card.day;
    final meta = [
      if (card.time.isNotEmpty) card.time,
      if (card.party > 0) l.vaultPeople(card.party),
      switch (card.status) {
        'cancelled' => l.vaultCancelled,
        'pending' => l.vaultPending,
        _ => l.vaultConfirmed,
      },
    ].join(' · ');
    return _Frame(
      onTap: onTap,
      label: [card.title, meta].join(', '),
      padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 14),
      child: Row(
        children: [
          Container(
            width: 44,
            height: 48,
            decoration: BoxDecoration(
              color: tints.coral,
              borderRadius: BorderRadius.circular(PiumaRadius.button),
            ),
            child: day == null
                ? Center(
                    child: PiumaIconView(
                      PiumaIcon.pin,
                      size: 18,
                      color: ink.coral,
                    ),
                  )
                : Column(
                    mainAxisAlignment: MainAxisAlignment.center,
                    children: [
                      Text(
                        DateFormat.E(locale).format(day).toUpperCase(),
                        style: TextStyle(
                          fontFamily: PiumaFonts.sans,
                          fontSize: PiumaFontSize.label,
                          height: 1,
                          fontWeight: FontWeight.w600,
                          letterSpacing: 0.24,
                          color: ink.coral,
                        ),
                      ),
                      const SizedBox(height: 2),
                      Text(
                        '${day.day}',
                        style: TextStyle(
                          fontFamily: PiumaFonts.sans,
                          fontSize: 18,
                          height: 1,
                          fontWeight: FontWeight.w600,
                          color: ink.coral,
                        ),
                      ),
                    ],
                  ),
          ),
          const SizedBox(width: PiumaSpace.s12),
          Expanded(
            child: _Titled(title: card.title, line: meta),
          ),
          if (card.address.isNotEmpty) ...[
            const SizedBox(width: PiumaSpace.s12),
            PiumaPressable(
              onTap: onDirections,
              semanticLabel: l.vaultDirections,
              child: Container(
                width: 38,
                height: 38,
                decoration: BoxDecoration(
                  color: c.surface,
                  shape: BoxShape.circle,
                  border: Border.all(color: c.line),
                ),
                child: Center(
                  child: PiumaIconView(PiumaIcon.pin, size: 17, color: c.fg),
                ),
              ),
            ),
          ],
        ],
      ),
    );
  }
}
