part of '../engine_source.dart';

/// Groups of addresses, aliases, and the address a reply goes from.
mixin _EngineGroups on _EngineState {
  @override
  Future<List<MailGroup>> groups() async => [
    for (final g in grp.groups())
      MailGroup(
        id: g.id,
        name: g.name,
        color: _parseColor(g.color),
        signatureId: g.signatureId,
        sendFrom: g.sendFrom,
        separateInbox: g.separateInbox,
        notify: g.notify,
        addresses: [
          for (final a in g.addresses) GroupAddress(a.accountId, a.email),
        ],
      ),
  ];

  @override
  Future<int> saveGroup(MailGroup group) async {
    try {
      return grp.saveGroup(
        group: grp.MailGroup(
          id: group.id,
          name: group.name,
          color: _hex(group.color),
          signatureId: group.signatureId,
          sendFrom: group.sendFrom,
          separateInbox: group.separateInbox,
          notify: group.notify,
          addresses: [
            for (final a in group.addresses)
              grp.MailGroupAddress(accountId: a.accountId, email: a.email),
          ],
        ),
      );
    } finally {
      _changes.add(null);
    }
  }

  @override
  Future<void> deleteGroup(int id) async {
    grp.deleteGroup(id: id);
    _changes.add(null);
  }

  @override
  Future<List<String>> aliases(int accountId) async =>
      grp.aliases(accountId: accountId);

  @override
  Future<List<String>> aliasSuggestions(int accountId) async =>
      grp.aliasSuggestions(accountId: accountId);

  @override
  Future<void> addAlias(int accountId, String email) async {
    grp.addAlias(accountId: accountId, email: email);
    _changes.add(null);
  }

  @override
  Future<void> removeAlias(int accountId, String email) async {
    grp.removeAlias(accountId: accountId, email: email);
    _changes.add(null);
  }

  @override
  bool get replyAsWritten => grp.replyAsWritten();

  @override
  Future<void> setReplyAsWritten(bool on) async =>
      grp.setReplyAsWritten(on_: on);

  @override
  Future<Map<int, GroupUnread>> groupUnread() async => {
    for (final g in await grp.groupUnread())
      g.groupId: GroupUnread(g.unread, g.addresses.toList()),
  };

  @override
  String? writtenTo(MailRow row) {
    try {
      return grp.writtenTo(
        accountId: row.accountId,
        mailbox: row.mailbox,
        uid: row.uid,
      );
    } catch (_) {
      return null;
    }
  }

  @override
  String? replyFrom(MailRow row) {
    try {
      return grp.replyFrom(
        accountId: row.accountId,
        mailbox: row.mailbox,
        uid: row.uid,
      );
    } catch (_) {
      return null;
    }
  }
}
