part of '../engine_source.dart';

/// The Vault's cards.
mixin _EngineVault on _EngineState {
  @override
  Future<List<VaultCard>> vaultCards({int? account}) async => [
    for (final c in await engine.vaultCards(account: account))
      VaultCard(
        row: _row(c.row, MailFolder.inbox),
        kind: switch (c.kind) {
          engine.VaultKind.shipment => VaultKind.shipment,
          engine.VaultKind.bill => VaultKind.bill,
          engine.VaultKind.flight => VaultKind.flight,
          engine.VaultKind.booking => VaultKind.booking,
          engine.VaultKind.sale => VaultKind.sale,
          engine.VaultKind.deadline => VaultKind.deadline,
          engine.VaultKind.voucher => VaultKind.voucher,
          engine.VaultKind.document => VaultKind.document,
        },
        key: c.key,
        title: c.title,
        merchant: c.merchant,
        vatNumber: c.vatNumber,
        day: DateTime.tryParse(c.day),
        time: c.time,
        carrier: c.carrier,
        tracking: c.tracking,
        trackUrl: c.trackUrl,
        stage: switch (c.stage) {
          engine.ParcelStage.ordered => ParcelStage.ordered,
          engine.ParcelStage.shipped => ParcelStage.shipped,
          engine.ParcelStage.transit => ParcelStage.transit,
          engine.ParcelStage.delivered => ParcelStage.delivered,
        },
        lastScan: c.lastScan,
        amount: c.amount,
        currency: c.currency,
        paid: c.paid,
        number: c.number,
        origin: c.origin,
        originCity: c.originCity,
        destination: c.destination,
        destinationCity: c.destinationCity,
        arrives: c.arrives,
        seat: c.seat,
        coach: c.coach,
        code: c.code,
        party: c.party,
        status: c.status,
        address: c.address,
        travel: c.travel,
        until: DateTime.tryParse(c.until),
        period: c.period,
        returnDays: c.returnDays,
        first: DateTime.tryParse(c.first),
        file: switch (c.file) {
          final part? => MailAttachment(part: part, name: c.fileName),
          null => null,
        },
      ),
  ];

  @override
  Future<void> setVaultPaid(String key, bool paid) async {
    await engine.setVaultPaid(key: key, paid: paid);
    _changes.add(null);
  }
}
