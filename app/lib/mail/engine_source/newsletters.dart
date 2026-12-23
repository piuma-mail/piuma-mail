part of '../engine_source.dart';

/// Newsletters, and unsubscribing from them.
mixin _EngineNewsletters on _EngineState {
  @override
  Future<List<Newsletter>> newsletters(
    int offset,
    int limit, {
    int? account,
  }) async => [
    for (final n in await engine.newslettersPage(
      account: account,
      offset: offset,
      limit: limit,
    ))
      Newsletter(_row(n.row, MailFolder.newsletters), minutes: n.minutes),
  ];

  @override
  Future<String?> newsletterCover(MailRow row) => engine.newsletterCover(
    accountId: row.accountId,
    mailbox: row.mailbox,
    uid: row.uid,
  );

  @override
  Future<int> newsletterCount() =>
      engine.folderCount(folder: engine.MailFolder.newsletters, unread: false);

  @override
  Future<int> newsletterUnread() =>
      engine.folderUnread(folder: engine.MailFolder.newsletters);

  @override
  Future<UnsubscribeInfo> unsubscribeInfo(MailRow row) async {
    final u = await engine.unsubscribeInfo(
      accountId: row.accountId,
      mailbox: row.mailbox,
      uid: row.uid,
    );
    return UnsubscribeInfo(
      UnsubscribeKind.values.byName(u.kind.name),
      u.address,
      u.subject,
      u.body,
    );
  }

  @override
  Future<void> unsubscribe(MailRow row) => engine.unsubscribe(
    accountId: row.accountId,
    mailbox: row.mailbox,
    uid: row.uid,
  );

  @override
  Future<void> setSenderZone(String email, MailFolder folder) async {
    await engine.setSenderZone(
      email: email,
      folder: engine.MailFolder.values.byName(folder.name),
    );
    _changes.add(null);
  }

  @override
  Future<bool> archiveReadNewsletters() => engine.archiveReadNewsletters();

  @override
  Future<void> setArchiveReadNewsletters(bool on) =>
      engine.setArchiveReadNewsletters(on_: on);

  @override
  Future<({bool on, int archived})> unopenedNewsletters() async {
    final u = await engine.unopenedNewsletters();
    return (on: u.on_, archived: u.archived);
  }

  @override
  Future<void> setUnopenedNewsletters(bool on) =>
      engine.setUnopenedNewsletters(on_: on);
}
