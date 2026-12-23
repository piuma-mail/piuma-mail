part of '../engine_source.dart';

/// What is done to messages: moved, starred, snoozed, read, deleted.
mixin _EngineActions on _EngineState {
  @override
  Future<void> moveTo(List<MailRow> rows, String mailbox) async {
    if (rows.isEmpty) return;
    try {
      await engine.moveMessagesTo(messages: _refs(rows), target: mailbox);
    } finally {
      _changes.add(null);
    }
  }

  @override
  Future<void> snooze(
    List<MailRow> rows,
    DateTime until, {
    bool unlessReply = false,
  }) async {
    if (rows.isEmpty) return;
    try {
      await engine.snoozeMessages(
        messages: _refs(rows),
        until: until.millisecondsSinceEpoch ~/ 1000,
        unlessReply: unlessReply,
      );
    } finally {
      _changes.add(null);
    }
  }

  @override
  Future<void> wake(List<MailRow> rows) async {
    if (rows.isEmpty) return;
    try {
      await engine.wakeMessages(messages: _refs(rows));
    } finally {
      _changes.add(null);
    }
  }

  @override
  Future<void> stopWaiting(List<MailRow> rows) async {
    for (final r in _refs(rows)) {
      await engine.stopWaiting(message: r);
    }
    _changes.add(null);
  }

  @override
  Future<void> remindMe(MailRow row, DateTime? at) async {
    for (final ref in _refs([row])) {
      await engine.remindMe(
        message: ref,
        at: at == null ? null : at.millisecondsSinceEpoch ~/ 1000,
      );
    }
    _changes.add(null);
  }

  @override
  Future<void> deleteForever(List<MailRow> rows) async {
    if (rows.isEmpty) return;
    try {
      await mbx.deleteForever(messages: _refs(rows));
    } finally {
      _changes.add(null);
    }
  }

  @override
  Future<void> setStarred(List<MailRow> rows, bool starred) async {
    if (rows.isEmpty) return;
    final sent = mbx.setMessagesFlagged(
      messages: _refs(rows),
      flagged: starred,
    );
    // Here at once; the servers hear of it after.
    _changes.add(null);
    await sent;
    _changes.add(null);
  }

  @override
  Future<void> copyTo(List<MailRow> rows, String mailbox) async {
    if (rows.isEmpty) return;
    await mbx.copyMessagesTo(messages: _refs(rows), target: mailbox);
    _changes.add(null);
  }

  @override
  void setHidden(MailRow row, bool hidden) {
    // Off the thread that draws: a sync writing a batch holds the
    // database for a moment. The lists read again once it is written.
    // One after the other, in the order asked: each call runs on a thread
    // of its own, so a hide and its Undo sent together could otherwise
    // land the other way round and leave the message hidden.
    _hiding = _hiding
        .then(
          (_) => Future.wait([
            for (final c in row.actionCopies)
              engine.setMessageHidden(
                accountId: c.accountId,
                mailbox: c.mailbox,
                uid: c.uid,
                hidden: hidden,
              ),
          ]),
        )
        .then<void>((_) {}, onError: (Object _) {})
        .whenComplete(() => _changes.add(null));
  }

  /// The last hide or show asked for ([setHidden]); the next one waits
  /// for it.
  Future<void> _hiding = Future.value();

  @override
  Future<void> apply(List<MailRow> rows, MessageAction action) async {
    if (rows.isEmpty) return;
    try {
      await engine.applyMessageAction(
        messages: _refs(rows),
        action: switch (action) {
          MessageAction.archive => engine.MessageAction.archive,
          MessageAction.delete => engine.MessageAction.delete,
          MessageAction.junk => engine.MessageAction.junk,
          MessageAction.notJunk => engine.MessageAction.notJunk,
        },
      );
    } finally {
      _changes.add(null);
    }
  }

  @override
  Future<void> setSeen(List<MailRow> rows, bool seen) async {
    if (rows.isEmpty) return;
    final refs = _refs(rows);
    await engine.setMessagesSeen(messages: refs, seen: seen);
    _changes.add(null);
    try {
      await engine.pushMessagesSeen(messages: refs, seen: seen);
    } catch (_) {
      _changes.add(null);
      rethrow;
    }
  }
}
