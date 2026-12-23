part of '../vault.dart';

/// Something that needs you: a failed payment, a sale to ship, a parcel
/// to pick up, a deadline, a plan renewing or ending.
class _NeedCard extends StatelessWidget {
  const _NeedCard({required this.need, required this.now, required this.onTap});

  final VaultNeed need;
  final DateTime now;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final locale = Localizations.localeOf(context).toLanguageTag();
    final tints = _tints(context);
    final ink = _ink(context);
    final card = need.card;
    final title = _needTitle(l, need, now, locale);
    final money = _money(card, locale);
    final perPeriod = money.isEmpty || card.period.isEmpty
        ? money
        : l.vaultPerPeriod(money, card.period);
    final name = card.title.isEmpty ? _who(card) : card.title;
    final (icon, bg, fg) = switch (need.kind) {
      VaultNeedKind.failed => (PiumaIcon.vault, c.warnSoft, c.warn),
      VaultNeedKind.toShip => (PiumaIcon.tag, tints.teal, ink.teal),
      VaultNeedKind.pickup => (PiumaIcon.parcel, tints.amber, ink.amber),
      VaultNeedKind.renews ||
      VaultNeedKind.ending => (PiumaIcon.repeat, tints.coral, ink.coral),
      _ => (PiumaIcon.calendar, c.warnSoft, c.warn),
    };
    final line = switch (need.kind) {
      VaultNeedKind.failed => [
        l.vaultSince(DateFormat.MMMd(locale).format(card.row.receivedAt)),
        perPeriod,
      ],
      VaultNeedKind.toShip => [name, l.vaultSoldOn(_who(card))],
      VaultNeedKind.pickup => [
        name,
        card.address.isNotEmpty ? card.address : card.carrier,
      ],
      VaultNeedKind.renews || VaultNeedKind.ending => [_who(card), perPeriod],
      _ => [name, if (card.title.isNotEmpty) _who(card), money],
    }.where((s) => s.isNotEmpty).join(' · ');
    final failed = need.kind == VaultNeedKind.failed;
    return _Frame(
      onTap: onTap,
      label: [title, line].join(', '),
      warn: failed,
      padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 14),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Row(
            children: [
              _Square(icon: icon, bg: bg, ink: fg),
              const SizedBox(width: 10),
              Expanded(
                child: _Titled(title: title, line: line),
              ),
              if (need.kind == VaultNeedKind.toShip) ...[
                const SizedBox(width: 10),
                Container(
                  height: 24,
                  padding: const EdgeInsets.symmetric(horizontal: 9),
                  decoration: BoxDecoration(
                    color: c.chip,
                    borderRadius: BorderRadius.circular(PiumaRadius.pill),
                  ),
                  child: Center(
                    widthFactor: 1,
                    child: Text(
                      l.vaultYouSend,
                      style: TextStyle(
                        fontFamily: PiumaFonts.sans,
                        fontSize: 12,
                        fontWeight: FontWeight.w500,
                        color: c.muted,
                      ),
                    ),
                  ),
                ),
              ],
              if (need.kind == VaultNeedKind.pickup &&
                  card.address.isNotEmpty) ...[
                const SizedBox(width: 10),
                _RoundButton(
                  icon: PiumaIcon.pin,
                  label: l.vaultDirections,
                  onTap: () => openExternalLink(directionsTo(card.address)),
                ),
              ],
            ],
          ),
          if (failed) ...[
            const SizedBox(height: 10),
            _CardButton(
              label: l.vaultUpdatePayment,
              icon: PiumaIcon.external,
              onTap: onTap,
            ),
          ],
        ],
      ),
    );
  }
}

class _BillCard extends StatelessWidget {
  const _BillCard({
    required this.card,
    required this.paid,
    required this.now,
    required this.onTap,
    required this.onPaid,
    required this.onFile,
  });

  final VaultCard card;
  final bool paid;
  final DateTime now;
  final VoidCallback onTap;
  final VoidCallback onPaid;
  final VoidCallback onFile;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final locale = Localizations.localeOf(context).toLanguageTag();
    final tints = _tints(context);
    final ink = _ink(context);
    final instant = reduceMotion(context);
    final amount = card.amount;
    final day = card.day;
    final money = amount == null
        ? ''
        : vaultMoney(amount, card.currency, locale);
    final overdue = !paid && day != null && _daysTo(day, now) < 0;
    return _Frame(
      onTap: onTap,
      label: [
        card.title,
        card.merchant,
        money,
      ].where((s) => s.isNotEmpty).join(', '),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Row(
            children: [
              _Square(icon: PiumaIcon.bolt, bg: tints.teal, ink: ink.teal),
              const SizedBox(width: 10),
              Expanded(
                child: _Titled(title: card.title, line: card.merchant),
              ),
            ],
          ),
          const SizedBox(height: PiumaSpace.s12),
          Row(
            crossAxisAlignment: CrossAxisAlignment.end,
            children: [
              Expanded(
                child: Text(
                  money,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: PiumaType.display.copyWith(height: 1, color: c.fg),
                ),
              ),
              if (paid || day != null) ...[
                const SizedBox(width: 10),
                Column(
                  crossAxisAlignment: CrossAxisAlignment.end,
                  children: [
                    if (!paid)
                      Text(
                        l.vaultDueLabel,
                        style: TextStyle(
                          fontFamily: PiumaFonts.sans,
                          fontSize: 12,
                          height: 1.3,
                          color: c.muted,
                        ),
                      ),
                    Text(
                      paid
                          ? l.vaultPaid
                          : DateFormat.MMMMd(locale).format(day!),
                      style: TextStyle(
                        fontFamily: PiumaFonts.sans,
                        fontSize: PiumaFontSize.medium,
                        height: 1.3,
                        fontWeight: FontWeight.w600,
                        color: paid
                            ? c.ok
                            : overdue
                            ? c.danger
                            : c.fg,
                      ),
                    ),
                  ],
                ),
              ],
            ],
          ),
          const SizedBox(height: PiumaSpace.s12),
          Row(
            children: [
              if (card.file != null) ...[
                Expanded(
                  child: _CardButton(
                    label: l.vaultDownloadPdf,
                    icon: PiumaIcon.download,
                    onTap: onFile,
                  ),
                ),
                const SizedBox(width: PiumaSpace.s8),
              ],
              Expanded(
                child: Semantics(
                  toggled: paid,
                  child: PiumaPressable(
                    onTap: onPaid,
                    semanticLabel: l.vaultMarkPaid,
                    child: AnimatedContainer(
                      duration: instant ? Duration.zero : PiumaMotion.press,
                      curve: PiumaMotion.curve,
                      height: 40,
                      padding: const EdgeInsets.symmetric(
                        horizontal: PiumaSpace.s8,
                      ),
                      decoration: BoxDecoration(
                        color: paid ? tints.teal : c.accent,
                        borderRadius: BorderRadius.circular(PiumaRadius.row),
                      ),
                      child: Center(
                        child: ExcludeSemantics(
                          child: Row(
                            mainAxisSize: MainAxisSize.min,
                            children: [
                              if (paid) ...[
                                PiumaIconView(
                                  PiumaIcon.check,
                                  size: 15,
                                  color: ink.teal,
                                ),
                                const SizedBox(width: 6),
                              ],
                              Flexible(
                                child: Text(
                                  paid ? l.vaultPaid : l.vaultMarkPaid,
                                  maxLines: 1,
                                  overflow: TextOverflow.ellipsis,
                                  style: TextStyle(
                                    fontFamily: PiumaFonts.sans,
                                    fontSize: PiumaFontSize.medium,
                                    fontWeight: FontWeight.w500,
                                    color: paid ? ink.teal : c.onAccent,
                                  ),
                                ),
                              ),
                            ],
                          ),
                        ),
                      ),
                    ),
                  ),
                ),
              ),
            ],
          ),
        ],
      ),
    );
  }
}
