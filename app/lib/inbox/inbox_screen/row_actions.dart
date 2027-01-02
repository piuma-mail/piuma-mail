part of '../inbox_screen.dart';

// The extension is part of the state it calls `setState` on.
// ignore_for_file: invalid_use_of_protected_member

/// What is done to messages: archive, move, snooze, star, copy and more.
extension _InboxRowActions on _InboxScreenState {
  /// Archive, Delete, Report spam or Not spam: the rows leave at once, their
  /// servers are told after the Undo window, all in one go. [reopen] puts
  /// a single message back in the reader on Undo; a swiped one goes back
  /// to its row instead.
  Future<void> _act(
    List<MailRow> picked,
    MessageAction action, {
    bool reopen = true,
  }) async {
    if (picked.isEmpty) return;
    // A draft has nothing to archive: it goes to Trash.
    if (action == MessageAction.archive &&
        picked.every((r) => r.folder == MailFolder.drafts)) {
      action = MessageAction.delete;
    }
    // In Trash and spam, Delete is for good: asked first, no Undo. A
    // selection with mail from elsewhere too splits: that mail goes to
    // Trash with Undo, the rest only once confirmed.
    if (action == MessageAction.delete) {
      bool forGood(MailRow r) =>
          widget.source.deletesForGood(r.accountId, r.mailbox);
      final forever = [
        for (final r in picked)
          if (forGood(r)) r,
      ];
      if (forever.isNotEmpty) {
        final rest = [
          for (final r in picked)
            if (!forGood(r)) r,
        ];
        // Cancelled: nothing of the selection is deleted.
        if (!await _deleteForever(forever) || rest.isEmpty || !mounted) {
          return;
        }
        picked = rest;
      }
    }
    final l = AppLocalizations.of(context);
    final n = picked.length;
    PiumaHaptics.done();
    await _withUndo(
      picked,
      switch (action) {
        MessageAction.archive => l.archivedMany(n),
        MessageAction.delete => l.trashedMany(n),
        MessageAction.junk => l.reportedSpamMany(n),
        MessageAction.notJunk => l.notSpamMany(n),
      },
      (rows) => widget.source.apply(rows, action),
      reopen: reopen,
    );
  }

  /// "Move to…": the folders of the messages' account come up, under
  /// [anchor] when given; the move has Undo like Archive. Messages of
  /// several accounts can't go to one folder, so nothing happens then.
  Future<void> _move(
    List<MailRow> picked, {
    Rect? anchor,
    bool phone = false,
    bool reopen = true,
  }) async {
    if (picked.isEmpty) return;
    final account = _accountOf(picked.first.accountId);
    if (account == null || picked.any((r) => r.accountId != account.id)) {
      return;
    }
    final from = picked.first.mailbox;
    final target = await showMoveTo(
      context,
      source: widget.source,
      account: account,
      from: picked.every((r) => r.mailbox == from) ? from : '',
      anchor: anchor,
      phone: phone,
    );
    if (target == null || !mounted) return;
    final l = AppLocalizations.of(context);
    await _withUndo(
      picked,
      l.movedMany(picked.length, bidiArg(context, target.name)),
      (rows) => widget.source.moveTo(rows, target.mailbox),
      reopen: reopen,
    );
  }

  /// "Snooze until…" under [anchor] (a sheet on the phone), or straight
  /// to [until]: the rows leave at once, with Undo like Archive.
  Future<void> _snooze(
    List<MailRow> picked, {
    Rect? anchor,
    bool phone = false,
    DateTime? until,
    bool reopen = true,
  }) async {
    if (picked.isEmpty) return;
    final now = widget.now();
    final pick = until != null
        ? (at: until, unlessReply: false)
        : await showSnooze(context, now: now, anchor: anchor, phone: phone);
    if (pick == null || !mounted) return;
    final at = pick.at;
    final l = AppLocalizations.of(context);
    final locale = Localizations.localeOf(context).toLanguageTag();
    await _withUndo(
      picked,
      l.snoozedMany(picked.length, snoozeWhen(at, now, l, locale)),
      (rows) => widget.source.snooze(rows, at, unlessReply: pick.unlessReply),
      reopen: reopen,
    );
  }

  /// Snoozed mail back in the inbox now, with Undo.
  Future<void> _wake(List<MailRow> picked) async {
    if (picked.isEmpty) return;
    final l = AppLocalizations.of(context);
    await _withUndo(
      picked,
      l.wokenMany(picked.length),
      (rows) => widget.source.wake(rows),
    );
  }

  /// Stop waiting: the rows leave Waiting and stay in Sent.
  Future<void> _stopWaiting(List<MailRow> picked, {bool reopen = true}) async {
    if (picked.isEmpty) return;
    final l = AppLocalizations.of(context);
    await _withUndo(picked, l.stoppedWaiting, (rows) async {
      final source = widget.source;
      await source.stopWaiting(rows);
      // Hidden only while Undo was open: they stay in Sent.
      for (final r in rows) {
        source.setHidden(r, false);
      }
    }, reopen: reopen);
  }

  /// "Remind me if nobody replies" for sent mail that waits: its choices
  /// under [anchor], or in a sheet on the phone.
  Future<void> _remindMe(
    MailRow row, {
    Rect? anchor,
    bool phone = false,
  }) async {
    final picked = await showRemindMe(
      context,
      now: widget.now(),
      current: row.remindAt,
      anchor: anchor,
      phone: phone,
    );
    if (picked == null || !mounted) return;
    await widget.source.remindMe(row, picked.at);
    if (!mounted || _selected?.key != row.key) return;
    setState(() => _selected = _selected!.copyWith(remindAt: picked.at));
  }

  /// Sent mail that waits for a reply, in Waiting or back from a
  /// reminder: Write again, Stop waiting and Remind me, as in Waiting.
  bool _waits(MailRow? row) =>
      _folder == MailFolder.waiting || (row?.waitingFor.isNotEmpty ?? false);

  /// The rows leave the list at once; [run] tells their servers after the
  /// Undo window, all in one go. [reopen] puts a single message back in
  /// the reader on Undo.
  Future<void> _withUndo(
    List<MailRow> picked,
    String done,
    Future<void> Function(List<MailRow>) run, {
    bool reopen = true,
  }) async {
    final l = AppLocalizations.of(context);
    final source = widget.source;
    final wasPicked = _picked.isNotEmpty;
    final keys = {for (final r in picked) r.key};
    await _list.currentState?.fold(keys);
    if (!mounted) return;
    for (final r in picked) {
      source.setHidden(r, true);
    }
    setState(() {
      if (keys.contains(_selected?.key)) _selected = null;
      _picked.removeWhere((k, _) => keys.contains(k));
    });
    final id = Object();
    final rows = [...picked];
    Object? toast;
    _pendingActions[id] = (
      Timer(undoSendWindow, () async {
        _pendingActions.remove(id);
        // Undo goes with its window: a late tap can't bring back rows
        // the servers have already moved.
        if (mounted && _toastId == toast) {
          ScaffoldMessenger.of(context).hideCurrentSnackBar();
        }
        try {
          await run(rows);
        } catch (_) {
          if (mounted) _toast(AppLocalizations.of(context).actionFailed);
        }
      }),
      rows,
      run,
    );
    _toast(
      done,
      action: l.undo,
      duration: undoSendWindow,
      onAction: () {
        final pending = _pendingActions.remove(id);
        if (pending == null) return;
        pending.$1.cancel();
        for (final r in rows) {
          source.setHidden(r, false);
        }
        setState(() {
          if (wasPicked) {
            _picked.addAll({for (final r in picked) r.key: r});
          } else if (reopen) {
            _selected = picked.single;
          }
        });
      },
    );
    toast = _toastId;
    // A conversation's other messages in this list go with it, so the
    // row doesn't come back showing the one before.
    for (final row in picked.where((r) => r.isConversation)) {
      final others = (await source.conversation(row))
          .where((m) => m.listed && m.folder == row.folder && m.key != row.key);
      if (_pendingActions[id] == null) return;
      for (final m in others) {
        source.setHidden(m, true);
        rows.add(m);
      }
    }
  }

  /// Read or unread, for every message of the conversations given.
  Future<void> _markSeen(List<MailRow> picked, bool seen) async {
    final source = widget.source;
    final rows = <MailRow>[];
    for (final row in picked) {
      final members = row.isConversation
          ? await source.conversation(row)
          : [row];
      rows.addAll(members.where((m) => m.seen != seen));
    }
    if (rows.isEmpty) return;
    try {
      await source.setSeen(rows, seen);
    } catch (_) {
      if (mounted) _toast(AppLocalizations.of(context).seenFailed);
    }
  }

  /// "Find or create a label" for [rows]; from the keyboard (L) or the
  /// selection panel's Label, hung from [anchor] when there is one.
  Future<void> _label(List<MailRow> rows, {Rect? anchor}) async {
    await showLabelPicker(
      context,
      source: widget.source,
      rows: rows,
      anchor: anchor,
      phone: phoneLayout(MediaQuery.sizeOf(context)),
      // The rows keep what they carry now: the reader's pills, the next L.
      onToggle: (keyword, on) {
        if (!mounted) return;
        final had = {
          for (final r in rows)
            if (r.labels.contains(keyword)) r.key,
        };
        MailRow mark(MailRow r) => r.copyWith(
          labels: [
            for (final k in r.labels)
              if (k != keyword) k,
            if (on ?? had.contains(r.key)) keyword,
          ],
        );
        final keys = {for (final r in rows) r.key};
        setState(() {
          _picked.updateAll((_, r) => mark(r));
          if (_selected case final open? when keys.contains(open.key)) {
            _selected = mark(open);
          }
        });
      },
    );
  }

  /// "Move to Notifications" or "Move to People": inbox mail someone
  /// sent.
  bool _canSide(MailRow? row) =>
      row != null &&
      row.folder == MailFolder.inbox &&
      row.fromEmail.isNotEmpty &&
      _mailbox == null;

  /// Moves [row]'s sender to the other side of the inbox from now on.
  Future<void> _side(MailRow row) async {
    final source = widget.source;
    final people = !source.byPerson(row);
    if (!await trySaving(
      context,
      () => source.setSenderSide(row.fromEmail, people),
    )) {
      return;
    }
    await _refreshTabs();
    if (!mounted) return;
    final l = AppLocalizations.of(context);
    _toast(
      people
          ? l.movedToPeople(bidiArg(context, row.sender))
          : l.movedToNotifications(bidiArg(context, row.sender)),
      action: l.undo,
      onAction: () async {
        if (!mounted) return;
        await trySaving(
          context,
          () => source.setSenderSide(row.fromEmail, null),
        );
        await _refreshTabs();
      },
    );
  }

  /// Report spam: mail someone sent, in an account with a spam folder,
  /// not already in it.
  bool _canReportSpam(MailRow? row) {
    if (row == null ||
        row.folder == MailFolder.sent ||
        row.folder == MailFolder.drafts ||
        _folder == MailFolder.waiting) {
      return false;
    }
    final junk = widget.source.junkMailbox(row.accountId);
    return junk != null && row.mailbox != junk;
  }

  /// Not spam: mail in its account's spam folder.
  bool _inJunk(MailRow? row) =>
      row != null && row.mailbox == widget.source.junkMailbox(row.accountId);

  /// Showing the spam folder, where Archive gives way to Not spam.
  bool get _showingJunk =>
      _mailbox != null && _mailbox == widget.source.junkMailbox(_account ?? -1);

  /// A sender's card, and what was picked on it.
  Future<void> _senderCard(
    MailRow row, {
    Rect? anchor,
    bool phone = false,
  }) async {
    final pick = await showSenderCard(
      context,
      source: widget.source,
      row: row,
      now: widget.now,
      anchor: anchor,
      phone: phone,
    );
    if (!mounted) return;
    switch (pick) {
      case WriteToSender():
        final to = row.fromName.isEmpty
            ? row.fromEmail
            : '${row.fromName} <${row.fromEmail}>';
        _openCompose(Draft(accountId: row.accountId, to: [to]));
      case AllFromSender():
        _openSearch('from:${row.fromEmail}');
      case OpenFromSender(:final row):
        _openFound(row);
      case null:
        break;
    }
  }

  /// Sent mail and drafts have nothing to come back for.
  bool get _snoozable =>
      _folder != MailFolder.sent &&
      _folder != MailFolder.drafts &&
      _folder != MailFolder.waiting;

  bool _canSnooze(MailRow? row) =>
      _snoozable &&
      row != null &&
      row.folder != MailFolder.sent &&
      row.folder != MailFolder.drafts;

  /// The open message is in Archive already: the list is Archive, or
  /// the Vault or search opened an archived email.
  bool get _inArchive =>
      _folder == MailFolder.archive || _selected?.folder == MailFolder.archive;

  /// The open message is one you sent: nothing to reply to.
  bool get _inSent =>
      _folder == MailFolder.sent || _selected?.folder == MailFolder.sent;

  /// Drafts stay in Drafts; everything else can go to a folder.
  bool get _canMove => _folder != MailFolder.drafts;

  /// Move to lists one account's folders, so it needs rows of one account.
  bool _oneAccount(Iterable<MailRow> rows) =>
      _canMove && rows.map((r) => r.accountId).toSet().length == 1;

  // Managing the mailbox: stars, deleting for good, emptying Trash and
  // spam, copying, rows dropped on folders, and the swipes as set.

  /// "Export as .mbox…": every message of the picked conversations, one
  /// server copy each, into one file.
  Future<void> _export(List<MailRow> picked, {bool phone = false}) async {
    if (picked.isEmpty) return;
    final messages = <MailCopy>[];
    final known = <MailCopy>{};
    for (final row in picked) {
      final rows = row.messages > 1
          ? await widget.source.conversation(row)
          : [row];
      for (final m in rows) {
        final copy = m.actionCopies.first;
        if (known.add(copy)) messages.add(copy);
      }
    }
    if (!mounted) return;
    final lead = picked.first.subject.trim();
    await showExportMessages(
      context,
      source: widget.source,
      messages: messages,
      name: picked.length == 1 && lead.isNotEmpty
          ? lead
          : 'Piuma ${DateFormat('yyyy-MM-dd').format(widget.now())}',
      phone: phone,
    );
  }

  /// Stars the rows, or takes their stars off, at once.
  Future<void> _star(List<MailRow> rows, bool starred) async {
    if (rows.isEmpty) return;
    final keys = {for (final r in rows) r.key};
    setState(() {
      if (_selected case final open? when keys.contains(open.key)) {
        _selected = open.copyWith(starred: starred);
      }
      _picked.updateAll(
        (k, r) => keys.contains(k) ? r.copyWith(starred: starred) : r,
      );
    });
    PiumaHaptics.select();
    try {
      await widget.source.setStarred(rows, starred);
    } catch (_) {
      if (mounted) _toast(AppLocalizations.of(context).starFailed);
    }
    _countUnread();
  }

  /// Delete in Trash or spam: asked first, then gone for good. False when
  /// the person said no.
  Future<bool> _deleteForever(List<MailRow> rows) async {
    final phone = phoneLayout(MediaQuery.sizeOf(context));
    if (!await confirmDeleteForever(
          context,
          count: rows.length,
          phone: phone,
        ) ||
        !mounted) {
      return false;
    }
    final keys = {for (final r in rows) r.key};
    await _list.currentState?.fold(keys);
    if (!mounted) return true;
    for (final r in rows) {
      widget.source.setHidden(r, true);
    }
    setState(() {
      if (keys.contains(_selected?.key)) _selected = null;
      _picked.removeWhere((k, _) => keys.contains(k));
    });
    final l = AppLocalizations.of(context);
    try {
      await widget.source.deleteForever(rows);
      if (mounted) _toast(l.deletedForeverMany(rows.length));
    } catch (_) {
      for (final r in rows) {
        widget.source.setHidden(r, false);
      }
      if (mounted) _toast(l.actionFailed);
    }
    return true;
  }

  /// "Empty Trash" or "Empty spam" at the head of that folder's list.
  Widget? _emptyButton() {
    final account = _account;
    final mailbox = _mailbox;
    if (account == null || mailbox == null) return null;
    final source = widget.source;
    final l = AppLocalizations.of(context);
    final String label;
    if (mailbox == source.trashMailbox(account)) {
      label = l.emptyTrash;
    } else if (mailbox == source.junkMailbox(account)) {
      label = l.emptySpam;
    } else {
      return null;
    }
    return PiumaButton(
      label: label,
      kind: PiumaButtonKind.tertiary,
      size: PiumaButtonSize.compact,
      onPressed: _total == 0 ? null : () => _empty(account, mailbox),
    );
  }

  /// Empties Trash or spam, after saying how many emails go.
  Future<void> _empty(int account, String mailbox) async {
    final l = AppLocalizations.of(context);
    final phone = phoneLayout(MediaQuery.sizeOf(context));
    final name = mailbox == widget.source.trashMailbox(account)
        ? l.trashFolder
        : l.spamFolder;
    var count = _total;
    try {
      count = await widget.source.folderTotal(account, mailbox);
    } catch (_) {}
    if (!mounted || count == 0) return;
    if (!await confirmEmpty(
          context,
          folder: name,
          count: count,
          phone: phone,
        ) ||
        !mounted) {
      return;
    }
    try {
      final n = await widget.source.emptyFolder(account, mailbox);
      if (mounted) _toast(l.deletedForeverMany(n));
    } catch (_) {
      if (mounted) _toast(l.emptyFailed);
    }
  }

  /// "Copy to…": the folders of the messages' account; they stay where
  /// they are.
  Future<void> _copy(
    List<MailRow> picked, {
    Rect? anchor,
    bool phone = false,
  }) async {
    if (picked.isEmpty) return;
    final account = _accountOf(picked.first.accountId);
    if (account == null || picked.any((r) => r.accountId != account.id)) {
      return;
    }
    final from = picked.first.mailbox;
    final target = await showMoveTo(
      context,
      source: widget.source,
      account: account,
      from: picked.every((r) => r.mailbox == from) ? from : '',
      anchor: anchor,
      phone: phone,
      copy: true,
    );
    if (target == null || !mounted) return;
    final l = AppLocalizations.of(context);
    try {
      await widget.source.copyTo(picked, target.mailbox);
      if (mounted) _toast(l.copiedMany(picked.length, target.name));
    } catch (_) {
      if (mounted) _toast(l.actionFailed);
    }
  }

  /// What dragging [row] carries: the picked rows when it is one of them.
  List<MailRow> _dragged(MailRow row) =>
      _picked.containsKey(row.key) ? _picked.values.toList() : [row];

  /// Rows dropped on one of an account's folders: moved there, with Undo,
  /// as "Move to…" does.
  Future<void> _dropRows(
    int account,
    String mailbox,
    List<MailRow> rows,
  ) async {
    if (rows.isEmpty) return;
    final l = AppLocalizations.of(context);
    String name = mailbox;
    for (final f in _ownFolders[account] ?? const <AccountFolder>[]) {
      if (f.mailbox == mailbox) name = f.name;
    }
    await _withUndo(
      rows,
      l.movedMany(rows.length, bidiArg(context, name)),
      (rows) => widget.source.moveTo(rows, mailbox),
    );
  }
}
