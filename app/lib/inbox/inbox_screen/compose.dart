part of '../inbox_screen.dart';

// The extension is part of the state it calls `setState` on.
// ignore_for_file: invalid_use_of_protected_member

/// Opening, closing and sending what is written, and the replies.
extension _InboxCompose on _InboxScreenState {
  void _openCompose([Draft? draft, String? error]) {
    final accounts = widget.source.accounts;
    if (accounts.isEmpty) return;
    setState(() {
      _composing = draft ?? Draft(accountId: accounts.first.id);
      _composeError = error;
      _composeRound++;
    });
  }

  /// Closes compose. What was written stays in Drafts, with a way to
  /// throw it away; when it could not be saved, a way back to it.
  Future<void> _closeCompose(Draft draft, Future<DraftCopy?>? saved) async {
    final l = AppLocalizations.of(context);
    final source = widget.source;
    setState(() => _composing = null);
    if (saved == null) {
      // Nothing changed: a draft opened and left as it was stays, and an
      // untouched reply goes quietly.
      return;
    }
    final copy = await saved;
    if (!mounted) return;
    if (draft.isEmpty) {
      // Everything was deleted: so is its copy.
      if (copy != null) source.discardDraft(copy).ignore();
      return;
    }
    if (copy == null) {
      _toast(
        l.draftNotSavedToast,
        action: l.reopen,
        onAction: () => _openCompose(draft),
      );
      return;
    }
    _toast(
      l.draftSaved,
      action: l.discard,
      onAction: () => source.discardDraft(copy).ignore(),
    );
  }

  /// Discards compose. Deletes any saved draft copy and offers Undo.
  Future<void> _discardCompose(Draft draft) async {
    final l = AppLocalizations.of(context);
    final source = widget.source;
    setState(() => _composing = null);
    final copy = draft.copy;
    if (copy == null) return;
    try {
      await source.discardDraft(copy);
    } catch (_) {
      if (mounted) _toast(AppLocalizations.of(context).actionFailed);
      return;
    }
    if (!mounted) return;
    _toast(
      l.draftDiscarded,
      action: l.undo,
      duration: undoSendWindow,
      onAction: () async {
        try {
          final restored = await source.saveDraft(draft.withCopy(null));
          if (mounted) _openCompose(draft.withCopy(restored));
        } catch (_) {
          if (mounted) _toast(AppLocalizations.of(context).actionFailed);
        }
      },
    );
  }

  /// A saved draft opens in compose, to go on writing it.
  Future<void> _openDraft(MailRow row) async {
    try {
      final draft = await widget.source.openDraft(row);
      if (mounted) _openCompose(draft);
    } catch (_) {
      if (mounted) _toast(AppLocalizations.of(context).actionFailed);
    }
  }

  /// Send, with Undo: the message goes to the outbox on disk at once, to
  /// leave when its Undo window ends. Nothing about it lives only here: a
  /// second send keeps the first, and closing the window or the app in
  /// the window still sends it (at the next start, if the app is gone).
  Future<void> _send(Draft draft) async {
    final l = AppLocalizations.of(context);
    final source = widget.source;
    setState(() => _composing = null);
    final int id;
    try {
      id = await source.sendWithUndo(draft, undoSendWindow);
    } on SendException catch (e) {
      if (mounted) _openCompose(draft, _sendProblem(l, e.error, e.detail));
      return;
    }
    final delivery = source.deliver(id);
    if (!mounted) return;
    _toast(
      l.sending,
      action: l.undo,
      duration: undoSendWindow,
      onAction: () => _reopenOutgoing(id),
    );
    final done = await delivery;
    if (!mounted) return;
    final now = AppLocalizations.of(context);
    switch (done.outcome) {
      case SendOutcome.sent:
        _toast(now.sent);
      case SendOutcome.waiting:
        // Offline: it waits in the Outbox and goes by itself.
        _toast(
          now.inOutbox,
          action: now.editAction,
          onAction: () => _reopenOutgoing(id),
        );
      case SendOutcome.maybeSent:
        // Kept in the Outbox, marked: never sent twice by itself.
        _toast(now.outboxMaybeSentCheck);
      case SendOutcome.wrongPassword:
      case SendOutcome.refused:
      case SendOutcome.insecure:
        // As before the outbox: the message comes back with the reason.
        final problem = _sendProblem(now, switch (done.outcome) {
          SendOutcome.wrongPassword => SendError.wrongPassword,
          SendOutcome.refused => SendError.rejected,
          _ => SendError.other,
        }, done.detail);
        try {
          final back = await source.reopenOutgoing(id);
          if (!mounted) return;
          ScaffoldMessenger.of(context).clearSnackBars();
          _openCompose(
            back,
            done.outcome == SendOutcome.insecure ? now.errorInsecure : problem,
          );
        } catch (_) {
          // Left in the Outbox, with its reason.
        }
      case SendOutcome.gone:
        break;
    }
  }

  String _sendProblem(AppLocalizations l, SendError error, String detail) =>
      switch (error) {
        SendError.badAddress => l.sendBadAddress(bidiArg(context, detail)),
        SendError.noRecipients => l.sendNoRecipients,
        SendError.wrongPassword => l.sendErrorPassword,
        SendError.unreachable => l.sendErrorUnreachable,
        SendError.rejected => l.sendErrorRejected,
        SendError.other => l.sendErrorOther,
      };

  /// Write again: a reply to your own email, to the people it waits on.
  void _writeAgain(MailRow row, String body) {
    final to =
        row.waitingFor.length == 1 &&
            row.to.isNotEmpty &&
            !row.to.contains(',') &&
            !row.to.contains('@')
        ? ['${row.to} <${row.waitingFor.single}>']
        : row.waitingFor;
    _openCompose(_replyDraft(row, body, to: to.isEmpty ? null : to));
  }

  // Reply, Reply all, Forward and the rest of the reader's More build
  // their drafts in `reply_builder.dart` and `message_actions.dart`; what
  // is here only picks them and hands the draft to compose or to [_send].

  void _reply(MailRow row, String body, [String text = '']) =>
      _answer(row, body, ReplyMode.sender, text);

  void _replyAll(MailRow row, String body, [String text = '']) =>
      _answer(row, body, ReplyMode.all, text);

  void _replyList(MailRow row, String body, [String text = '']) =>
      _answer(row, body, ReplyMode.list, text);

  /// Compose, answering [row] as [mode] says, once the engine has said
  /// who that is (every Reply-To, everyone else on To and Cc).
  Future<void> _answer(
    MailRow row,
    String body,
    ReplyMode mode, [
    String text = '',
  ]) async {
    final envelope = await widget.source
        .envelope(row)
        .catchError((Object _) => null);
    if (!mounted) return;
    _openCompose(
      _replyDraft(row, body, text: text, envelope: envelope, mode: mode),
    );
  }

  /// The reader's other ways to send a message on, and its source.
  MessageActions get _actions => MessageActions(
    context: context,
    source: widget.source,
    openCompose: _openCompose,
    toast: _toast,
    phone: MediaQuery.sizeOf(context).width < phoneWidth,
    builder: _replyBuilder,
  );

  /// Drafts stay drafts: anything else can be forwarded.
  bool _canForward(MailRow? row) =>
      row != null &&
      row.folder != MailFolder.drafts &&
      _folder != MailFolder.drafts &&
      _folder != MailFolder.waiting;

  /// Forward, as on `ForwardToApprove` (option A): the message being read
  /// with its formatting, under a "Forwarded message" block, and its
  /// files, fetched in sight; any that can't be are named, with Try again.
  Future<void> _forward(MailRow row) => _actions.forward(row);

  /// A few words from the quick reply box, sent as a reply with the
  /// account's reply signature and the usual Undo; to everyone with
  /// [all] (the box's Reply all).
  ///
  /// [envelope] is the one the reader has already; without it, it is
  /// asked for. A Reply all that follows an unverified Mail-Followup-To
  /// (`MailEnvelope.replyAllReview`) opens compose instead, to be seen
  /// before it goes.
  Future<void> _quickReply(
    MailRow row,
    String body,
    String text, {
    bool quote = true,
    bool all = false,
    MailEnvelope? envelope,
  }) async {
    envelope ??= await widget.source
        .envelope(row)
        .catchError((Object _) => null);
    if (!mounted) return;
    final draft = _replyDraft(
      row,
      body,
      text: text,
      signatureId: _replySignature(row),
      quote: quote,
      envelope: envelope,
      mode: all ? ReplyMode.all : ReplyMode.sender,
    );
    if (all && (envelope?.replyAllReview ?? false)) {
      _openCompose(draft);
      return;
    }
    _send(draft);
  }

  /// The signature a reply to [row] takes: its group's, else the
  /// account's reply signature.
  int? _replySignature(MailRow row) {
    int? signature;
    for (final s in _signatures) {
      if (s.accountId == row.accountId && s.forReplies) signature = s.id;
    }
    final account = widget.source.accounts
        .where((a) => a.id == row.accountId)
        .firstOrNull;
    final from = widget.source.replyFrom(row) ?? account?.email;
    final group = from == null ? null : groupOf(_groups, from)?.signatureId;
    if (_signatures.any((s) => s.id == group)) signature = group;
    return signature;
  }

  /// The line under the reply box when a reply goes from an alias.
  ReplyFrom? _replyFromOf(MailRow row) {
    final from = widget.source.replyFrom(row);
    if (from == null) return null;
    final id = _replySignature(row);
    return (
      address: from,
      signature: _signatures.where((s) => s.id == id).firstOrNull?.label,
    );
  }

  Draft _replyDraft(
    MailRow row,
    String body, {
    String text = '',
    int? signatureId,
    List<String>? to,
    bool quote = true,
    MailEnvelope? envelope,
    ReplyMode mode = ReplyMode.sender,
  }) => _replyBuilder.reply(
    row,
    body,
    envelope: envelope,
    mode: mode,
    text: text,
    fromEmail: widget.source.replyFrom(row),
    signatureId: signatureId,
    to: to,
    quote: quote,
    // Only the words selected in the reader, when the setting allows.
    selection: readerSelection.value,
  );

  /// Builds every Reply, Reply all, Forward and Edit as new, with
  /// Settings › Writing.
  ReplyBuilder get _replyBuilder => ReplyBuilder(
    AppLocalizations.of(context),
    Localizations.localeOf(context).toLanguageTag(),
    settings: _composeSettings,
    accounts: widget.source.accounts,
  );

  /// Send later: compose closes, the message waits in the Outbox for its
  /// time, and Undo opens it again.
  Future<void> _schedule(Draft draft, DateTime at) async {
    final l = AppLocalizations.of(context);
    final locale = Localizations.localeOf(context).toLanguageTag();
    setState(() => _composing = null);
    try {
      final id = await widget.source.schedule(draft, at);
      if (!mounted) return;
      _toast(
        l.scheduledToast(snoozeWhen(at, widget.now(), l, locale)),
        action: l.undo,
        onAction: () => _reopenOutgoing(id),
      );
    } catch (_) {
      if (mounted) _openCompose(draft, l.actionFailed);
    }
  }

  /// A row of the Outbox, tapped: a message opens in compose again; a
  /// Redirect, which has nothing to edit, offers Cancel or Try again.
  void _openOutgoing(OutboxItem item) =>
      item.redirect ? _actions.outboxRedirect(item) : _reopenOutgoing(item.id);

  /// A message in the Outbox opens in compose again, and stops waiting.
  /// Undo of a send is this too.
  Future<void> _reopenOutgoing(int id) async {
    try {
      final draft = await widget.source.reopenOutgoing(id);
      if (mounted) _openCompose(draft);
    } catch (_) {
      if (!mounted) return;
      // On its way right now, or already gone: it was sent meanwhile.
      final waiting = await widget.source
          .outbox(null)
          .catchError((_) => const <OutboxItem>[]);
      if (!mounted) return;
      final l = AppLocalizations.of(context);
      _toast(waiting.any((o) => o.id == id) ? l.sending : l.sent);
    }
  }

  Future<void> _loadSignatures() async {
    final all = await widget.source.signatures();
    final groups = await widget.source.groups();
    final writing = await widget.source.composeSettings().catchError(
      (Object _) => const ComposeSettings(),
    );
    final aliases = {
      for (final a in widget.source.accounts)
        a.id: await widget.source.aliases(a.id),
    };
    if (mounted) {
      setState(() {
        _signatures = all;
        _groups = groups;
        _aliases = aliases;
        _composeSettings = writing;
      });
    }
  }
}
