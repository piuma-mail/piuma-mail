part of '../engine_source.dart';

/// Sending: at once, with Undo or later, and the outbox.
mixin _EngineSending on _EngineState {
  @override
  Future<List<UnsentMessage>> unsentMail(int accountId) async => [
    for (final u in await acc.accountUnsent(accountId: accountId))
      UnsentMessage(
        id: u.id.toInt(),
        accountId: accountId,
        subject: u.subject,
        to: u.to,
        draft: u.draft,
        refused: u.refused,
        sending: u.sending,
      ),
  ];

  @override
  Future<void> sendUnsent(UnsentMessage message) async {
    if (message.draft) {
      await acc.saveWaitingDraftsNow(accountId: message.accountId);
    } else {
      await retryOutgoing(message.id);
    }
  }

  @override
  Future<void> deleteUnsent(UnsentMessage message) async {
    if (message.draft) {
      await acc.deleteWaitingDraft(id: message.id);
      _changes.add(null);
    } else {
      await cancelOutgoing(message.id);
    }
  }

  @override
  Future<int> redirect(MailRow row, List<String> to, Duration window) async {
    try {
      final id = await rep.redirectMessage(
        accountId: row.accountId,
        mailbox: row.mailbox,
        uid: row.uid,
        fromEmail: replyFrom(row),
        to: to,
        undoSeconds: window.inSeconds,
      );
      // As Send with Undo: should the app be swiped away in the window,
      // Android sends it.
      AndroidBackground.outboxAt(id, DateTime.now().add(window)).ignore();
      _changes.add(null);
      return id;
    } on engine.EngineError catch (e) {
      throw _sendException(e);
    }
  }

  @override
  Future<int?> send(Draft draft) async {
    try {
      final sent = await engine.sendMessage(message: _outgoing(draft));
      if (!sent.queued) return null;
      _changes.add(null);
      _retryOutbox();
      final waiting = await engine.outbox(accountId: draft.accountId);
      return waiting.isEmpty ? null : waiting.last.id;
    } on engine.EngineError catch (e) {
      throw _sendException(e);
    }
  }

  static SendException _sendException(engine.EngineError e) =>
      SendException(switch (e.kind) {
        engine.ErrorKind.badAddress => SendError.badAddress,
        engine.ErrorKind.noRecipients => SendError.noRecipients,
        engine.ErrorKind.wrongPassword => SendError.wrongPassword,
        engine.ErrorKind.unreachable => SendError.unreachable,
        engine.ErrorKind.rejected => SendError.rejected,
        _ => SendError.other,
      }, e.detail);

  @override
  Future<int> sendWithUndo(Draft draft, Duration window) async {
    try {
      final id = await engine.sendWithUndo(
        message: _outgoing(draft),
        undoSeconds: window.inSeconds,
      );
      // Should the app be swiped away in the window, Android sends it.
      AndroidBackground.outboxAt(id, DateTime.now().add(window)).ignore();
      _changes.add(null);
      return id;
    } on engine.EngineError catch (e) {
      throw _sendException(e);
    }
  }

  @override
  Future<Delivery> deliver(int id) async {
    try {
      final d = await engine.deliverOutgoing(id: id);
      final outcome = switch (d.kind) {
        engine.DeliveryKind.sent => SendOutcome.sent,
        engine.DeliveryKind.waiting => SendOutcome.waiting,
        engine.DeliveryKind.wrongPassword => SendOutcome.wrongPassword,
        engine.DeliveryKind.refused => SendOutcome.refused,
        engine.DeliveryKind.insecure => SendOutcome.insecure,
        engine.DeliveryKind.maybeSent => SendOutcome.maybeSent,
        engine.DeliveryKind.gone => SendOutcome.gone,
      };
      if (outcome == SendOutcome.waiting ||
          outcome == SendOutcome.wrongPassword) {
        _retryOutbox();
      }
      return Delivery(outcome, d.detail);
    } on engine.EngineError catch (e) {
      // Kept in the outbox all the same: it goes with the next try.
      _retryOutbox();
      return Delivery(SendOutcome.waiting, e.detail);
    } finally {
      _changes.add(null);
    }
  }

  @override
  Future<int> schedule(Draft draft, DateTime at) async {
    try {
      final id = await engine.scheduleMessage(
        message: _outgoing(draft),
        sendAt: at.millisecondsSinceEpoch ~/ 1000,
      );
      AndroidBackground.outboxAt(id, at).ignore();
      _changes.add(null);
      return id;
    } on engine.EngineError catch (e) {
      throw SendException(switch (e.kind) {
        engine.ErrorKind.badAddress => SendError.badAddress,
        engine.ErrorKind.noRecipients => SendError.noRecipients,
        _ => SendError.other,
      }, e.detail);
    }
  }

  /// Tries the outbox every minute while something waits, for when no
  /// new mail wakes the account's watcher.
  void _retryOutbox() {
    _outboxTimer ??= Timer.periodic(const Duration(minutes: 1), (_) async {
      if ((await engine.outbox()).every(
        (o) => o.state != engine.OutboxState.waiting,
      )) {
        _outboxTimer?.cancel();
        _outboxTimer = null;
        return;
      }
      engine.sendOutboxNow();
    });
  }

  Timer? _outboxTimer;

  @override
  Future<List<OutboxItem>> outbox(int? accountId) async => [
    for (final o in await engine.outbox(accountId: accountId))
      OutboxItem(
        id: o.id,
        accountId: o.accountId,
        to: o.to,
        subject: o.subject,
        body: o.body,
        queuedAt: DateTime.fromMillisecondsSinceEpoch(o.queuedAt * 1000),
        error: o.error,
        sendAt: o.sendAt == null
            ? null
            : DateTime.fromMillisecondsSinceEpoch(o.sendAt! * 1000),
        state: switch (o.state) {
          engine.OutboxState.waiting => OutboxState.waiting,
          engine.OutboxState.sending => OutboxState.sending,
          engine.OutboxState.refused => OutboxState.refused,
          engine.OutboxState.maybeSent => OutboxState.maybeSent,
        },
        undo: o.undo,
        redirect: o.redirect,
      ),
  ];

  @override
  Future<void> cancelOutgoing(int id) async {
    try {
      await engine.deleteOutgoing(id: id);
      // Out of the outbox: Android's job for it has nothing to send.
      AndroidBackground.cancelOutbox(id).ignore();
    } finally {
      _changes.add(null);
    }
  }

  @override
  Future<void> retryOutgoing(int id) async {
    try {
      await engine.retryOutgoing(id: id);
    } finally {
      _changes.add(null);
    }
  }

  @override
  Future<Draft> reopenOutgoing(int id) async {
    try {
      final m = await engine.reopenOutgoing(id: id);
      // Out of the outbox: Android's job for it has nothing to send.
      AndroidBackground.cancelOutbox(id).ignore();
      final copy = m.draft;
      return Draft(
        accountId: m.accountId,
        fromEmail: m.fromEmail,
        to: m.to,
        cc: m.cc,
        bcc: m.bcc,
        subject: m.subject,
        body: m.body,
        inReplyTo: m.inReplyTo,
        references: m.references,
        files: [for (final f in m.files) DraftFile(f.name, f.data)],
        signatureId: m.signatureId,
        signaturePicked: m.signaturePicked,
        copy: copy == null
            ? null
            : DraftCopy(copy.accountId, copy.mailbox, copy.uid),
        marks: _dartMarks(m.body, m.marks),
        images: _draftImages(m.images),
        plainText: m.plainText,
        readReceipt: m.readReceipt,
        highPriority: m.highPriority,
      );
    } finally {
      _changes.add(null);
    }
  }
}
