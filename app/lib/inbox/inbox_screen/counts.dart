part of '../inbox_screen.dart';

// The extension is part of the state it calls `setState` on.
// ignore_for_file: invalid_use_of_protected_member

/// The counts the sidebar, tabs and zones show.
extension _InboxCounts on _InboxScreenState {
  Future<void> _countLabelAccounts() async {
    final keyword = _labelKeyword;
    if (_folder != MailFolder.label || keyword == null) return;
    final rows = await widget.source.labelled(keyword);
    if (!mounted || keyword != _labelKeyword) return;
    setState(() => _labelAccounts = {for (final r in rows) r.accountId}.length);
  }

  /// Whether the tabs show: in the inbox, once machines have sent some.
  bool get _hasTabs =>
      _folder == MailFolder.inbox &&
      _mailbox == null &&
      _tabs.notifications > 0;

  /// The half of the inbox the list keeps; null outside the inbox.
  InboxTab? get _listTab => _folder != MailFolder.inbox || _mailbox != null
      ? null
      : _tabs.notifications > 0
      ? _tab
      : InboxTab.people;

  /// Whether the list keeps only unread mail: Unread is on where the
  /// tabs show.
  bool get _listUnread => _hasTabs && _onlyUnread;

  Future<void> _refreshTabs() async {
    final account = _account;
    final group = _group;
    final tabs = await widget.source.tabCounts(account: account, group: group);
    if (mounted && account == _account && group == _group) {
      setState(() => _tabs = tabs);
    }
  }

  Future<void> _countUnread() async {
    _refreshTabs();
    final away = widget.source.awayLines();
    if (mounted) setState(() => _awayLines = away);
    final n = await widget.source.inboxUnread();
    final drafts = await widget.source.draftCount();
    final snoozed = await widget.source.snoozedCount();
    final starred = await _starredCount();
    final waiting = await widget.source.waitingCount(widget.now());
    // Settings › Features: a zone that is off is not asked for at all.
    final on = await widget.source.featureSettings();
    final letters = on.newsletters
        ? await widget.source.newsletters(0, newsletterLimit)
        : <Newsletter>[];
    rememberNewsletters(widget.source, letters);
    var unreadLetters = 0, minutes = 0;
    for (final n in letters) {
      if (n.row.seen) continue;
      unreadLetters++;
      minutes += n.minutes;
    }
    if (!mounted) return;
    final spam = AppLocalizations.of(context).spamFolder;
    final trashName = AppLocalizations.of(context).trashFolder;
    final own = {
      for (final a in widget.source.accounts)
        a.id: [
          ...await widget.source.folders(a.id),
          // Trash and the spam folder come last, where Delete is for
          // good and Not spam is.
          if (widget.source.trashMailbox(a.id) case final trash?)
            AccountFolder(mailbox: trash, name: trashName),
          if (widget.source.junkMailbox(a.id) case final junk?)
            AccountFolder(mailbox: junk, name: spam),
        ],
    };
    final vault = on.vault ? await widget.source.vaultCards() : <VaultCard>[];
    final files = on.attachments
        ? await widget.source.attachedFiles()
        : <AttachedFile>[];
    final groups = await widget.source.groups();
    final groupUnread = await widget.source.groupUnread();
    final labels = await widget.source.labels();
    final saved = await widget.source.savedSearches();
    if (mounted) {
      setState(() {
        _labels = labels;
        _saved = saved;
        // A label that went shows the inbox again.
        if (_folder == MailFolder.label &&
            !labels.any((l) => l.keyword == _labelKeyword)) {
          _folder = MailFolder.inbox;
          _selected = null;
          _picked.clear();
        }
        _groups = groups;
        _groupUnread = groupUnread;
        // A group that went, or lost its own Inbox, shows everyone's again.
        final g = _groupOf(_group);
        if (_group != null &&
            (g == null ||
                !_separate.contains(g) ||
                (_group!.address != null &&
                    !g.addresses.any((a) => a.email == _group!.address)))) {
          _group = null;
        }
        _files = files;
        _unread = n;
        _shellUnread(n);
        _drafts = drafts;
        _snoozed = snoozed;
        _starred = starred;
        _badge(n);
        _waiting = waiting;
        _letters = (letters.length, unreadLetters, minutes);
        _vaultCards = vault;
        _ownFolders = own;
        // A zone turned off while open shows the inbox again.
        if ((_folder == MailFolder.newsletters && !on.newsletters) ||
            (_folder == MailFolder.vault && !on.vault) ||
            (_folder == MailFolder.attachments && !on.attachments)) {
          _folder = MailFolder.inbox;
          _selected = null;
          _picked.clear();
        }
      });
      _countLabelAccounts();
    }
  }

  /// How many emails are starred, for the sidebar.
  Future<int> _starredCount() async =>
      (await widget.source.page(0, 100000, folder: MailFolder.starred)).length;
}
