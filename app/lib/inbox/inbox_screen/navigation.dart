part of '../inbox_screen.dart';

// The extension is part of the state it calls `setState` on.
// ignore_for_file: invalid_use_of_protected_member

/// Which account, group, folder or tab the lists show, and Settings.
extension _InboxNavigation on _InboxScreenState {
  /// Every email with [label], from every account (`LabelsToApprove`).
  void _showLabel(MailLabel label) {
    if (_folder == MailFolder.label && _labelKeyword == label.keyword) return;
    setState(() {
      _folder = MailFolder.label;
      _labelKeyword = label.keyword;
      _labelAccounts = 0;
      _mailbox = null;
      _account = null;
      _group = null;
      _filesQuery = '';
      _selected = null;
      _picked.clear();
    });
    _countLabelAccounts();
  }

  /// The inbox shows all the mail: no account picked, or only one
  /// account to pick, so the zone tiles and Waiting count for it.
  bool get _everyAccount =>
      _account == null || widget.source.accounts.length == 1;

  void _showFolder(MailFolder folder) {
    // The unified inbox shows every account again.
    final all = folder == MailFolder.inbox;
    if (folder == _folder &&
        _mailbox == null &&
        _filesQuery.isEmpty &&
        (!all || (_account == null && _group == null))) {
      return;
    }
    setState(() {
      _folder = folder;
      _mailbox = null;
      _filesQuery = '';
      if (all) _account = null;
      _group = null;
      _selected = null;
      _picked.clear();
    });
  }

  /// On the phone a folder keeps the account picked in the same sheet.
  void _showPhoneFolder(MailFolder folder) {
    if (folder == _folder && _mailbox == null) return;
    setState(() {
      _vaultPage = null;
      _folder = folder;
      _mailbox = null;
      _selected = null;
      _picked.clear();
    });
  }

  MailAccount? _accountOf(int? id) {
    for (final a in widget.source.accounts) {
      if (a.id == id) return a;
    }
    return null;
  }

  void _showAccount(int? account) {
    if (account == _account && _mailbox == null && _group == null) return;
    setState(() {
      _account = account;
      _group = null;
      _mailbox = null;
      _selected = null;
      _picked.clear();
    });
    _refreshTabs();
  }

  /// A group's Inbox, or one address of it; every account's when null.
  void _showGroup(GroupScope? group) {
    if (group == _group &&
        _folder == MailFolder.inbox &&
        _mailbox == null &&
        _account == null) {
      return;
    }
    setState(() {
      _group = group;
      _account = null;
      _mailbox = null;
      _folder = MailFolder.inbox;
      _selected = null;
      _picked.clear();
    });
    _refreshTabs();
  }

  /// One of an account's own folders: what is here shows at once, and the
  /// server is asked for the rest.
  void _showMailbox(int account, String mailbox) {
    if (account == _account && mailbox == _mailbox) return;
    setState(() {
      _account = account;
      _group = null;
      _mailbox = mailbox;
      _folder = MailFolder.inbox;
      _selected = null;
      _picked.clear();
    });
    _refreshFolder(account, mailbox);
  }

  /// Asks the server for what an own folder holds; when that fails, says
  /// so, with a way to ask again, while what is here stays.
  void _refreshFolder(int account, String mailbox) {
    widget.source.refreshFolder(account, mailbox).catchError((_) {
      if (!mounted || account != _account || mailbox != _mailbox) return;
      final l = AppLocalizations.of(context);
      _toast(
        l.folderRefreshFailed,
        action: l.tryAgain,
        onAction: () => _refreshFolder(account, mailbox),
      );
    });
  }

  /// Changes the server kept refusing were given up: their messages are
  /// back where the server has them, and the person knows why.
  void _changesDropped(int count) {
    if (!mounted || count <= 0) return;
    _toast(AppLocalizations.of(context).changesDropped(count));
  }

  /// What the person calls the own folder shown.
  String? get _mailboxName {
    final mailbox = _mailbox;
    if (mailbox == null) return null;
    for (final f in _ownFolders[_account] ?? const <AccountFolder>[]) {
      if (f.mailbox == mailbox) return f.name;
    }
    return mailbox.split(RegExp(r'[/.]')).last;
  }

  Future<void> _openSettings({
    SettingsSection section = SettingsSection.accounts,
    int? signature,
    int? account,
  }) async {
    final write = await Navigator.of(context).push(
      PiumaRoute.of<Draft>(
        context,
        (route) => SettingsScreen(
          source: widget.source,
          onBack: () => Navigator.of(route).pop(),
          onAddAccount: widget.onAddAccount,
          section: section,
          signature: signature,
          account: account,
          now: widget.now,
          onWrite: (draft) => Navigator.of(route).pop(draft),
        ),
      ),
    );
    if (write != null && mounted) _openCompose(write);
    _refreshSync();
    // Signatures may have changed under an open compose pane.
    await _loadSignatures();
  }

  /// The phone's accounts sheet, where Settings opens from.
  Future<void> _openAccounts() => showPiumaSheet<void>(
    context,
    label: AppLocalizations.of(context).accounts,
    builder: (sheet) => PhoneAccountsSheet(
      accounts: widget.source.accounts,
      account: _account,
      onAccount: (id) {
        Navigator.of(sheet).pop();
        _showAccount(id);
      },
      folder: _mailbox == null ? _folder : null,
      drafts: _drafts,
      snoozed: _snoozed,
      starred: _starred,
      onFolder: (folder) {
        Navigator.of(sheet).pop();
        _showPhoneFolder(folder);
      },
      ownFolders: (_ownFolders[_account] ?? const []).length,
      onOwnFolders: () {
        Navigator.of(sheet).pop();
        _openPhoneFolders();
      },
      labels: _labels,
      label: _folder == MailFolder.label ? _labelKeyword : null,
      onLabel: (label) {
        Navigator.of(sheet).pop();
        _showLabel(label);
      },
      onAddAccount: () {
        Navigator.of(sheet).pop();
        widget.onAddAccount();
      },
      onSettings: () {
        Navigator.of(sheet).pop();
        _openSettings();
      },
    ),
  );

  /// The phone's group sheet, opened from the title.
  Future<void> _openGroups() => showPiumaSheet<void>(
    context,
    label: AppLocalizations.of(context).groupSheetLabel,
    builder: (sheet) => PhoneGroupSheet(
      groups: _separate,
      accounts: widget.source.accounts,
      account: _account,
      onAccount: (id) {
        Navigator.of(sheet).pop();
        _showAccount(id);
      },
      unread: _groupUnread,
      allUnread: _unread,
      current: _listGroup?.group,
      onGroup: (id) {
        Navigator.of(sheet).pop();
        _showGroup(id == null ? null : GroupScope(id));
      },
      onManage: () {
        Navigator.of(sheet).pop();
        _openSettings(section: SettingsSection.groups);
      },
    ),
  );

  /// The phone's list of the picked account's own folders.
  Future<void> _openPhoneFolders() async {
    final account = _accountOf(_account);
    if (account == null) return;
    final l = AppLocalizations.of(context);
    // The same tree as the desktop's sidebar: folders open and close,
    // hidden ones on demand.
    final picked = await showPiumaSheet<AccountFolder>(
      context,
      label: l.accountFolders(bidiArg(context, account.name)),
      builder: (_) => PhoneFolderTree(
        account: account,
        folders: _ownFolders[account.id] ?? const [],
        current: _account == account.id ? _mailbox : null,
      ),
    );
    if (picked != null && mounted) _showMailbox(account.id, picked.mailbox);
  }

  void _pickUnread(bool unread) {
    if (unread == _onlyUnread) return;
    setState(() {
      _onlyUnread = unread;
      _selected = null;
      _picked.clear();
    });
  }

  void _pickTab(InboxTab tab) {
    if (tab == _tab) return;
    setState(() {
      _tab = tab;
      _selected = null;
      _picked.clear();
    });
  }
}
