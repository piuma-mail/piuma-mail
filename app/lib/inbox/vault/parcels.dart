part of '../vault.dart';

class _ParcelCard extends StatelessWidget {
  const _ParcelCard({
    required this.card,
    required this.now,
    required this.onTap,
  });

  final VaultCard card;
  final DateTime now;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final locale = Localizations.localeOf(context).toLanguageTag();
    final tints = _tints(context);
    final ink = _ink(context);
    final day = card.day;
    final from = switch ((card.carrier.isEmpty, card.merchant.isEmpty)) {
      (false, false) => l.vaultCarrierFrom(
        card.carrier,
        bidiArg(context, card.merchant),
      ),
      (true, false) => l.vaultFrom(bidiArg(context, card.merchant)),
      (false, true) => card.carrier,
      (true, true) => '',
    };
    final stages = [
      l.parcelOrdered,
      l.parcelShipped,
      l.parcelTransit,
      l.parcelDelivered,
    ];
    final at = card.stage.index;
    return _Frame(
      onTap: onTap,
      label: [
        card.title,
        from,
        stages[at],
      ].where((s) => s.isNotEmpty).join(', '),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Row(
            children: [
              _Square(icon: PiumaIcon.parcel, bg: tints.amber, ink: ink.amber),
              const SizedBox(width: 10),
              Expanded(
                child: _Titled(title: card.title, line: from),
              ),
              if (day != null) ...[
                const SizedBox(width: 10),
                Text(
                  vaultWhen(l, day, now, locale),
                  style: TextStyle(
                    fontFamily: PiumaFonts.sans,
                    fontSize: 13,
                    fontWeight: FontWeight.w600,
                    color: ink.amber,
                  ),
                ),
              ],
            ],
          ),
          const SizedBox(height: PiumaSpace.s12),
          Row(
            children: [
              for (var i = 0; i < 4; i++) ...[
                if (i > 0) const SizedBox(width: 4),
                Expanded(
                  child: Container(
                    height: 4,
                    decoration: BoxDecoration(
                      color: i <= at ? c.accent : c.line,
                      borderRadius: BorderRadius.circular(2),
                    ),
                  ),
                ),
              ],
            ],
          ),
          const SizedBox(height: 6),
          Row(
            mainAxisAlignment: MainAxisAlignment.spaceBetween,
            children: [
              for (var i = 0; i < 4; i++)
                Text(
                  stages[i],
                  style: TextStyle(
                    fontFamily: PiumaFonts.sans,
                    fontSize: 11,
                    fontWeight: i == at ? FontWeight.w600 : FontWeight.w400,
                    color: i == at ? c.accentText : c.muted,
                  ),
                ),
            ],
          ),
          if (card.lastScan.isNotEmpty || card.tracking.isNotEmpty) ...[
            const SizedBox(height: PiumaSpace.s12),
            Row(
              children: [
                Expanded(
                  child: Text(
                    card.lastScan.isEmpty
                        ? ''
                        : l.vaultLastScan(bidiArg(context, card.lastScan)),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      fontFamily: PiumaFonts.sans,
                      fontSize: 13,
                      color: c.muted,
                    ),
                  ),
                ),
                const SizedBox(width: PiumaSpace.s8),
                SelectableText(
                  card.tracking,
                  style: TextStyle(
                    fontFamily: PiumaFonts.mono,
                    fontSize: 13,
                    color: c.fg,
                  ),
                ),
              ],
            ),
          ],
          if (card.trackUrl.isNotEmpty && card.tracking.isNotEmpty) ...[
            const SizedBox(height: PiumaSpace.s12),
            _TrackButton(card: card),
          ],
        ],
      ),
    );
  }
}

/// Track parcel (`TrackToApprove`, option B, chosen by Matteo): opens
/// the carrier's page for the parcel. A page that can't take the number
/// gets it copied first, to paste there.
class _TrackButton extends StatelessWidget {
  const _TrackButton({required this.card});

  final VaultCard card;

  Future<void> _open(BuildContext context) async {
    final uri = Uri.tryParse(card.trackUrl);
    if (uri == null) return;
    final code = card.tracking.replaceAll(' ', '');
    if (!card.trackUrl.contains(code)) {
      final l = AppLocalizations.of(context);
      final messenger = ScaffoldMessenger.maybeOf(context);
      await Clipboard.setData(ClipboardData(text: code));
      messenger
        ?..clearSnackBars()
        ..showSnackBar(
          SnackBar(
            content: Text(l.vaultTrackingCopied),
            behavior: SnackBarBehavior.floating,
            width: 360,
            persist: false,
          ),
        );
    }
    if (context.mounted) await openLink(context, card.trackUrl);
  }

  @override
  Widget build(BuildContext context) => SizedBox(
    width: double.infinity,
    child: _CardButton(
      label: AppLocalizations.of(context).vaultTrackParcel,
      icon: PiumaIcon.external,
      onTap: () => _open(context),
    ),
  );
}

/// A line for a parcel that arrived: a green dot, "Delivered Mon".
class _DeliveredRow extends StatelessWidget {
  const _DeliveredRow({
    required this.card,
    required this.now,
    required this.onTap,
  });

  final VaultCard card;
  final DateTime now;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final locale = Localizations.localeOf(context).toLanguageTag();
    final at = card.row.receivedAt;
    final days = _daysTo(at, now).abs();
    final day = days == 0
        ? l.dayToday
        : days < 7
        ? DateFormat.E(locale).format(at)
        : DateFormat.MMMd(locale).format(at);
    final status = l.vaultDeliveredOn(day);
    return _Frame(
      onTap: onTap,
      label: '${card.title}, $status',
      radius: PiumaRadius.card,
      padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 12),
      child: Row(
        children: [
          Container(
            width: 8,
            height: 8,
            decoration: BoxDecoration(color: c.ok, shape: BoxShape.circle),
          ),
          const SizedBox(width: 10),
          Expanded(
            child: Text(
              card.title,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: PiumaType.body.copyWith(color: c.fg),
            ),
          ),
          const SizedBox(width: 10),
          Text(
            status,
            style: TextStyle(
              fontFamily: PiumaFonts.sans,
              fontSize: 13,
              color: c.muted,
            ),
          ),
        ],
      ),
    );
  }
}
