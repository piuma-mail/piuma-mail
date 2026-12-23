part of '../engine_source.dart';

/// Notifications: when they show, and mail in the background.
mixin _EngineNotifications on _EngineState {
  @override
  Future<NotifySettings> notifySettings() async {
    final s = engine.notifySettings();
    return NotifySettings(
      mode: NotifyMode.values.byName(s.mode.name),
      quiet: s.quiet,
      quietFrom: s.quietFrom,
      quietTo: s.quietTo,
      weekends: s.weekends,
      hold: s.hold,
      parcels: s.parcels,
      due: s.due,
    );
  }

  @override
  Future<void> setNotifySettings(NotifySettings s) async =>
      engine.setNotifySettings(
        settings: engine.NotifySettings(
          mode: engine.NotifyMode.values.byName(s.mode.name),
          quiet: s.quiet,
          quietFrom: s.quietFrom,
          quietTo: s.quietTo,
          weekends: s.weekends,
          hold: s.hold,
          parcels: s.parcels,
          due: s.due,
        ),
      );

  @override
  Future<List<MailNotice>> vaultReminders() async {
    final due = [
      for (final n in await engine.vaultReminders(
        utcOffsetMinutes: DateTime.now().timeZoneOffset.inMinutes,
      ))
        _notice(n),
    ];
    // Sent mail back from a reminder goes to the top of the inbox now.
    if (due.any((n) => n.noReply != null)) _changes.add(null);
    return due;
  }

  @override
  List<MailNotice> quiet(List<MailNotice> notices, int weekMinute) {
    final shown = engine.quietNotices(
      notices: [
        for (final n in notices)
          engine.MailNotice(
            accountId: n.accountId,
            mailbox: n.mailbox,
            uid: n.uid,
            sender: n.sender,
            senderEmail: n.senderEmail,
            subject: n.subject,
            preview: n.preview,
            count: n.count,
            people: n.people,
            silent: false,
          ),
      ],
      weekMinute: weekMinute,
    );
    return [for (final n in shown) _notice(n)];
  }

  @override
  bool quietAt(int weekMinute) => engine.notifyQuietAt(weekMinute: weekMinute);

  @override
  bool quietCovers(int accountId) => engine.notifyCovers(accountId: accountId);

  @override
  void setQuietCovers(int accountId, bool covered) =>
      engine.setNotifyCovers(accountId: accountId, covered: covered);

  @override
  bool get backgroundChoice => AndroidBackground.on;

  @override
  Future<BackgroundDelivery?> backgroundDelivery() async =>
      switch (await AndroidBackground.mode()) {
        'instant' => BackgroundDelivery.instant,
        'periodic' => BackgroundDelivery.periodic,
        _ => null,
      };

  @override
  Future<void> setBackgroundDelivery(BackgroundDelivery delivery) async {
    if (delivery == BackgroundDelivery.instant) {
      await AndroidBackground.askBattery();
    }
    await AndroidBackground.setMode(delivery.name);
  }

  @override
  bool get nativeNotices => engine.nativeNotices();
}
