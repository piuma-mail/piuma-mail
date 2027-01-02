part of '../engine_source.dart';

/// The lists of messages and their counts.
mixin _EngineLists on _EngineState {
  @override
  Future<MailRow?> messageRow(int accountId, String mailbox, int uid) async {
    final r = await engine.messageRow(
      accountId: accountId,
      mailbox: mailbox,
      uid: uid,
    );
    return r == null ? null : _row(r);
  }

  @override
  Future<int> inboxCount() =>
      engine.folderCount(folder: engine.MailFolder.inbox, unread: false);

  @override
  Future<int> inboxUnread() =>
      engine.folderUnread(folder: engine.MailFolder.inbox);

  @override
  Future<TabCounts> tabCounts({int? account, GroupScope? group}) async {
    const inbox = engine.MailFolder.inbox;
    const people = engine.InboxTab.people;
    const notifications = engine.InboxTab.notifications;
    Future<int> count(engine.InboxTab tab) => engine.folderCount(
      folder: inbox,
      account: account,
      group: group?.group,
      address: group?.address,
      tab: tab,
      unread: false,
    );
    Future<int> unread(engine.InboxTab tab) => engine.folderUnread(
      folder: inbox,
      account: account,
      group: group?.group,
      address: group?.address,
      tab: tab,
    );
    return TabCounts(
      people: await count(people),
      peopleUnread: await unread(people),
      notifications: await count(notifications),
      notificationsUnread: await unread(notifications),
    );
  }

  @override
  Future<List<int>> countsBetween(
    List<DateTime> edges, {
    MailFolder folder = MailFolder.inbox,
    int? account,
    String? mailbox,
    InboxTab? tab,
    bool unread = false,
    GroupScope? group,
  }) async {
    final seconds = Int64List.fromList([
      for (final e in edges) e.millisecondsSinceEpoch ~/ 1000,
    ]);
    final counts = account != null && mailbox != null
        ? await engine.mailboxCountsBetween(
            accountId: account,
            mailbox: mailbox,
            edges: seconds,
          )
        : await engine.folderCountsBetween(
            folder: engine.MailFolder.values.byName(folder.name),
            account: account,
            group: _group(folder, group)?.group,
            address: _group(folder, group)?.address,
            tab: _tab(folder, tab),
            unread: folder == MailFolder.inbox && unread,
            edges: seconds,
          );
    return counts.toList();
  }

  @override
  Future<List<MailRow>> page(
    int offset,
    int limit, {
    MailFolder folder = MailFolder.inbox,
    int? account,
    String? mailbox,
    InboxTab? tab,
    bool unread = false,
    GroupScope? group,
  }) async {
    if (folder == MailFolder.label) {
      return [
        for (final r in await lbl.labelledPage(
          keyword: mailbox ?? '',
          offset: offset,
          limit: limit,
        ))
          _row(r),
      ];
    }
    if (folder == MailFolder.starred) {
      return [
        for (final r in await mbx.starredPage(
          account: account,
          offset: offset,
          limit: limit,
        ))
          _row(r),
      ];
    }
    if (account != null && mailbox != null) {
      final rows = await engine.mailboxPage(
        accountId: account,
        mailbox: mailbox,
        offset: offset,
        limit: limit,
      );
      return [for (final r in rows) _row(r)];
    }
    if (folder == MailFolder.waiting) {
      return [
        for (final w in await engine.waitingPage(
          account: account,
          offset: offset,
          limit: limit,
        ))
          _waitingRow(w),
      ];
    }
    if (folder == MailFolder.snoozed) {
      return [
        for (final s in await engine.snoozedPage(
          account: account,
          offset: offset,
          limit: limit,
        ))
          _row(s.row).copyWith(
            snoozedUntil: switch (s.until) {
              final until? => DateTime.fromMillisecondsSinceEpoch(until * 1000),
              null => null,
            },
          ),
      ];
    }
    final rows = await engine.folderPage(
      folder: engine.MailFolder.values.byName(folder.name),
      account: account,
      group: _group(folder, group)?.group,
      address: _group(folder, group)?.address,
      tab: _tab(folder, tab),
      unread: folder == MailFolder.inbox && unread,
      offset: offset,
      limit: limit,
    );
    return [for (final r in rows) _row(r, folder)];
  }

  /// Groups only narrow the inbox.
  static GroupScope? _group(MailFolder folder, GroupScope? group) =>
      folder == MailFolder.inbox ? group : null;

  /// The engine's half of the inbox; tabs only split the inbox.
  static engine.InboxTab? _tab(MailFolder folder, InboxTab? tab) =>
      folder == MailFolder.inbox && tab != null
      ? engine.InboxTab.values.byName(tab.name)
      : null;

  @override
  Future<List<int>> snoozedCounts(List<DateTime> edges, {int? account}) =>
      engine.snoozedCounts(
        account: account,
        edges: Int64List.fromList([
          for (final e in edges) e.millisecondsSinceEpoch ~/ 1000,
        ]),
      );

  @override
  Future<int> starredCount({int? account}) =>
      mbx.starredCount(account: account);

  @override
  Future<({int all, int long})> waitingCount(
    DateTime now, {
    int? account,
  }) async {
    // Whole days by the calendar, as [waitingDays] counts them: sent
    // before the midnight that starts the day after the last such day.
    final long = DateTime(now.year, now.month, now.day - waitingLongDays + 1);
    final count = await engine.waitingCount(
      account: account,
      longBefore: long.millisecondsSinceEpoch ~/ 1000,
    );
    return (all: count.all, long: count.long);
  }

  @override
  Future<List<MailRow>> reminded(DateTime now, {int? account}) async => [
    for (final w in await engine.reminded(account: account)) _waitingRow(w),
  ];

  MailRow _waitingRow(engine.WaitingRow w) => _row(w.row).copyWith(
    waitingFor: w.to,
    remindAt: switch (w.remindAt) {
      final at? => DateTime.fromMillisecondsSinceEpoch(at * 1000),
      null => null,
    },
  );

  @override
  Future<List<MailRow>> conversation(MailRow row) async {
    // A row on its own may have had answers since it was listed.
    if (row.thread.isEmpty) return [row];
    final rows = await engine.conversation(
      accountId: row.accountId,
      thread: row.thread,
    );
    return [
      for (final r in rows)
        if (r.mailbox == row.mailbox && r.uid == row.uid)
          row
        else
          _row(r, MailFolder.inbox, r.folder != null),
    ];
  }
}
