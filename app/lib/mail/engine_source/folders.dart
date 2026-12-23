part of '../engine_source.dart';

/// An account's folders on its server.
mixin _EngineFolders on _EngineState {
  @override
  Future<List<AccountFolder>> folders(int accountId) async => [
    for (final f in await engine.accountFolders(accountId: accountId))
      AccountFolder(
        mailbox: f.mailbox,
        name: f.name,
        depth: f.depth,
        selectable: f.selectable,
        unread: f.unread,
        total: f.total,
        subscribed: f.subscribed,
      ),
  ];

  /// When each account's folders were last asked for: at most every 30 s,
  /// since a move after a move would ask again for nothing new.
  final _foldersAsked = <int, DateTime>{};

  @override
  Future<void> refreshFolders(int accountId) async {
    final now = DateTime.now();
    final last = _foldersAsked[accountId];
    if (last != null && now.difference(last) < const Duration(seconds: 30)) {
      return;
    }
    _foldersAsked[accountId] = now;
    await engine.refreshAccountFolders(accountId: accountId);
    // The sidebar's folders too.
    _changes.add(null);
  }

  @override
  Future<void> setFolderOrder(int accountId, List<String> mailboxes) =>
      engine.setFolderOrder(accountId: accountId, mailboxes: mailboxes);

  @override
  Future<void> createFolder(int accountId, String name) =>
      engine.createFolder(accountId: accountId, name: name);

  @override
  Future<void> refreshFolder(int accountId, String mailbox) async {
    var more = 1;
    while (more > 0) {
      more = await engine.syncMailboxNow(
        accountId: accountId,
        mailbox: mailbox,
      );
      _changes.add(null);
    }
  }

  @override
  String? junkMailbox(int accountId) {
    try {
      return engine.junkMailbox(accountId: accountId);
    } catch (_) {
      return null;
    }
  }

  @override
  String? trashMailbox(int accountId) {
    try {
      return mbx.trashMailbox(accountId: accountId);
    } catch (_) {
      return null;
    }
  }

  @override
  Future<int> folderTotal(int accountId, String mailbox) =>
      mbx.folderTotal(accountId: accountId, mailbox: mailbox);

  @override
  Future<int> emptyFolder(int accountId, String mailbox) async {
    try {
      return await mbx.emptyFolder(accountId: accountId, mailbox: mailbox);
    } finally {
      _changes.add(null);
    }
  }

  @override
  Future<void> renameFolder(int accountId, String mailbox, String name) async {
    await mbx.renameFolder(accountId: accountId, mailbox: mailbox, name: name);
    _changes.add(null);
  }

  @override
  ({int emails, int subfolders, String? protected}) folderContents(
    int accountId,
    String mailbox,
  ) {
    final c = mbx.folderContents(accountId: accountId, mailbox: mailbox);
    return (emails: c.emails, subfolders: c.subfolders, protected: c.protected);
  }

  @override
  Future<void> deleteFolder(int accountId, String mailbox) async {
    await mbx.deleteFolder(accountId: accountId, mailbox: mailbox);
    _changes.add(null);
  }

  @override
  Future<void> setFolderSubscribed(
    int accountId,
    String mailbox,
    bool subscribed,
  ) async {
    await mbx.setFolderSubscribed(
      accountId: accountId,
      mailbox: mailbox,
      subscribed: subscribed,
    );
    _changes.add(null);
  }

  @override
  List<SpecialFolder> specialFolders(int accountId) => [
    for (final f in mbx.specialFolders(accountId: accountId))
      SpecialFolder(
        SpecialRole.values.byName(f.role.name),
        f.mailbox,
        chosen: f.chosen,
      ),
  ];

  @override
  List<({String mailbox, String name})> serverFolders(int accountId) => [
    for (final f in mbx.serverFolders(accountId: accountId))
      (mailbox: f.mailbox, name: f.name),
  ];

  @override
  List<({String mailbox, String name})> specialFolderOptions(
    int accountId,
    SpecialRole role,
  ) => [
    for (final f in mbx.specialFolderOptions(
      accountId: accountId,
      role: mbx.SpecialFolder.values.byName(role.name),
    ))
      (mailbox: f.mailbox, name: f.name),
  ];

  @override
  Future<void> setSpecialFolder(
    int accountId,
    SpecialRole role,
    String? mailbox,
  ) async {
    await mbx.setSpecialFolder(
      accountId: accountId,
      role: mbx.SpecialFolder.values.byName(role.name),
      mailbox: mailbox,
    );
    _changes.add(null);
  }
}
