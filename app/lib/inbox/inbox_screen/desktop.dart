part of '../inbox_screen.dart';

// The extension is part of the state it calls `setState` on.
// ignore_for_file: invalid_use_of_protected_member

/// The desktop and tablet layout.
extension _InboxDesktop on _InboxScreenState {
  Widget _desktop(BuildContext context, double width) {
    final c = PiumaTheme.of(context);
    final rail = _tablet || width < railBelow;
    _stacked = _tabletTall || (!_tablet && width < stackBelow);
    return Scaffold(
      backgroundColor: c.bg,
      body: Row(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (_tabletTall)
            const SizedBox.shrink()
          else if (_tablet)
            TabletRail(
              accounts: widget.source.accounts,
              folder: _folder,
              unread: _unread,
              account: _account,
              mailbox: _mailbox != null,
              onCompose: _openCompose,
              onFolder: _showFolder,
              onAccounts: _openAccounts,
            )
          else
            SizedBox(
              width: rail ? Sidebar.railWidth : 240,
              child: Sidebar(
                rail: rail,
                accounts: widget.source.accounts,
                unread: _unread,
                drafts: _drafts,
                snoozed: _snoozed > 0 ? _snoozed : null,
                waiting: _waiting.all > 0 ? _waiting.long : null,
                onAddAccount: widget.onAddAccount,
                onCompose: _openCompose,
                onSearch: _openSearch,
                onSettings: () => _openSettings(),
                folder: _folder,
                onFolder: _showFolder,
                account: _account,
                onAccount: _showAccount,
                folders: _ownFolders,
                mailbox: _mailbox,
                onMailbox: _showMailbox,
                groups: _groups,
                groupUnread: _groupUnread,
                group: _listGroup,
                onGroup: _showGroup,
                onNewGroup: () =>
                    _openSettings(section: SettingsSection.groups),
                labels: _labels,
                label: _folder == MailFolder.label ? _labelKeyword : null,
                onLabel: _showLabel,
                onNewLabel: () =>
                    showLabelEditor(context, source: widget.source),
                savedSearches: _saved,
                onSavedSearch: (s) => _openSearch(s.query),
                onEditSavedSearch: (s) => showSavedSearchEditor(
                  context,
                  source: widget.source,
                  saved: s,
                ),
                newsletters: _letters.$1 > 0 ? _letters.$2 : null,
                vault: _hasVault
                    ? VaultView(_vaultCards, widget.now()).waiting
                    : null,
                attachments: _files.isNotEmpty
                    ? newFiles(_files, widget.now())
                    : null,
                syncedDevices: _synced,
                starred: _starred > 0 ? _starred : null,
                onDropRows: _dropRows,
              ),
            ),
          Expanded(
            child: Stack(
              children: [
                Positioned.fill(
                  child: _tabletTall && _boardShown
                      // The boards have no list header: the sections
                      // sit over them.
                      ? Column(
                          crossAxisAlignment: CrossAxisAlignment.stretch,
                          children: [
                            ColoredBox(
                              color: c.surface,
                              child: Padding(
                                padding: const EdgeInsets.fromLTRB(
                                  20,
                                  24,
                                  20,
                                  12,
                                ),
                                child: _tallSections(),
                              ),
                            ),
                            Expanded(child: _main(context, rail: rail)),
                          ],
                        )
                      : _main(context, rail: rail),
                ),
                if (_searching) ...[
                  Positioned.fill(
                    child: GestureDetector(
                      onTap: _closeSearch,
                      child: ColoredBox(color: c.scrim),
                    ),
                  ),
                  Positioned.fill(
                    child: Padding(
                      padding: const EdgeInsets.all(18),
                      child: Center(
                        child: PiumaEnter(
                          child: SearchPanel(
                            key: ValueKey(_searchQuery),
                            source: widget.source,
                            now: widget.now,
                            initialQuery: _searchQuery,
                            initialAccount: _account,
                            initialGroup: _groupOf(_listGroup),
                            onClose: _closeSearch,
                            onOpen: _openFound,
                            onReply: (row, body) {
                              _closeSearch();
                              _reply(row, body);
                            },
                            onArchive: (row) =>
                                _act([row], MessageAction.archive),
                            onOpenWindow: widget.onOpenWindow,
                          ),
                        ),
                      ),
                    ),
                  ),
                ],
                if (_palette) ...[
                  Positioned.fill(
                    child: GestureDetector(
                      onTap: _closePalette,
                      child: ColoredBox(color: c.scrim),
                    ),
                  ),
                  Positioned.fill(
                    child: Padding(
                      padding: const EdgeInsets.fromLTRB(16, 110, 16, 16),
                      child: Align(
                        alignment: Alignment.topCenter,
                        child: PiumaEnter(child: _commandPalette(context)),
                      ),
                    ),
                  ),
                ],
              ],
            ),
          ),
        ],
      ),
    );
  }

  Widget _main(BuildContext context, {required bool rail}) {
    final c = PiumaTheme.of(context);
    if (_folder == MailFolder.newsletters &&
        _mailbox == null &&
        _composing == null) {
      return _newsletters(context, rail: rail);
    }
    if (_folder == MailFolder.vault || _folder == MailFolder.attachments) {
      return _board(context);
    }
    final picking = _picked.isNotEmpty;
    final list = Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (_groupOf(_listGroup) case final g? when !picking)
          _GroupHeader(
            group: g,
            scope: _listGroup!,
            unread: _groupUnread[g.id]?.unread ?? 0,
            onClear: () => _showGroup(GroupScope(g.id)),
          )
        else
          _ListHeader(
            source: widget.source,
            unread: _unread,
            folder: _folder,
            account: _accountOf(_account),
            mailbox: _mailboxName,
            label: _folder == MailFolder.label ? _shownLabel : null,
            labelAccounts: _labelAccounts,
            onShowAll: () => _showAccount(null),
            picked: _picked.length,
            total: _total,
            onPickAll: _pickAll,
            onUnpickAll: _unpickAll,
            trailing: _tabletTall && !picking
                ? _tallActions()
                : picking
                ? null
                : _emptyButton(),
          ),
        if ((_tablet || _tabletTall) && !picking)
          Padding(
            padding: const EdgeInsets.fromLTRB(20, 0, 20, 12),
            child: TabletSearchField(onTap: _openPalette),
          ),
        if (_tabletTall && !picking)
          Padding(
            padding: const EdgeInsets.fromLTRB(20, 0, 20, 8),
            child: _tallSections(),
          ),
        if (_hasTabs && !picking)
          Padding(
            padding: const EdgeInsets.fromLTRB(12, 2, 12, 10),
            child: InboxTabs(
              tab: _tab,
              counts: _tabs,
              onTab: _pickTab,
              unread: _onlyUnread,
              onUnread: _pickUnread,
            ),
          ),
        // A server that keeps no keywords: a quiet line per account.
        if (_folder == MailFolder.label && !picking)
          for (final a in widget.source.accounts)
            if (widget.source.labelsLocal(a.id))
              Padding(
                padding: const EdgeInsets.fromLTRB(22, 0, 22, 8),
                child: Text(
                  AppLocalizations.of(context).labelsLocalNote(a.name),
                  style: PiumaType.small.copyWith(
                    fontSize: 12,
                    color: PiumaTheme.of(context).muted,
                  ),
                ),
              ),
        ValueListenableBuilder<SyncStatus>(
          valueListenable: widget.source.status,
          builder: (context, status, _) {
            final failed = _failedAccount(status);
            return Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                if (status.offline)
                  const PiumaEnter(child: OfflineBanner(phone: false)),
                ..._awayTop(const EdgeInsets.fromLTRB(12, 8, 12, 0)),
                if (_crashed)
                  _crashLine(const EdgeInsets.fromLTRB(12, 8, 12, 0)),
                if (failed != null)
                  Padding(
                    padding: const EdgeInsets.fromLTRB(12, 8, 12, 10),
                    child: PiumaEnter(
                      child: SignInCard(
                        account: failed,
                        onSignIn: () => showSignInAgain(
                          context,
                          source: widget.source,
                          account: failed,
                          phone: false,
                        ),
                        onLater: () => setState(() => _later.add(failed.id)),
                      ),
                    ),
                  ),
              ],
            );
          },
        ),
        Expanded(
          child: MessageList(
            key: _list,
            source: widget.source,
            folder: _folder,
            account: _account,
            mailbox: _listMailbox,
            tab: _listTab,
            unread: _listUnread,
            group: _listGroup,
            now: widget.now,
            // Alone in the window, the list marks nothing as open.
            selected: _stacked ? null : _selected?.key,
            onSelect: _open,
            onOutbox: _openOutgoing,
            picked: _picked.keys.toSet(),
            onPick: _pick,
            onTotal: (n) {
              if (n != _total) setState(() => _total = n);
            },
            // A tablet's rows are the phone's, with its swipes.
            phone: _tablet || _tabletTall,
            onNoticeArchive: (rows) => _act(rows, MessageAction.archive),
            onSwipe: (_tablet || _tabletTall) && !picking
                ? _swipeArchive
                : null,
            swipeAs: _tablet || _tabletTall ? _swipeAs : null,
            swipeHint: _tablet && !picking,
            leftSwipeAs: _tablet || _tabletTall ? _leftSwipeAs : null,
            onSnoozeSwipe: (_tablet || _tabletTall) && !picking
                ? _swipeSnooze
                : null,
            rightSwipe: _tablet || _tabletTall ? _rightSwipe : null,
            leftSwipe: _tablet || _tabletTall ? _leftSwipe : null,
            dragRows: _tablet || _tabletTall ? null : _dragged,
          ),
        ),
      ],
    );
    if (_stacked) {
      // One pane at a time: the message or compose covers the list.
      final covered =
          _composing != null || (_readerUp && _selected != null && !picking);
      final picked = _picked.values.toList();
      return DecoratedBox(
        decoration: BoxDecoration(
          color: c.surface,
          border: _tablet || _tabletTall
              ? null
              : BorderDirectional(start: BorderSide(color: c.line)),
        ),
        child: covered && !_tabletTall
            ? Listener(
                // The mouse's Back button goes back too.
                onPointerDown: (e) {
                  if (e.buttons & kBackMouseButton != 0) _closeStacked();
                },
                child: PiumaEnter(
                  key: const ValueKey('covered'),
                  child: _pane(stacked: true),
                ),
              )
            : Stack(
                children: [
                  Positioned.fill(
                    child: KeyedSubtree(
                      key: const ValueKey('list'),
                      child: list,
                    ),
                  ),
                  // `TabletPortrait`: the message in a panel over the list.
                  if (covered)
                    PositionedDirectional(
                      top: 14,
                      end: 14,
                      bottom: 14,
                      width: 520,
                      child: PiumaEnter(
                        key: const ValueKey('panel'),
                        child: TabletPanel(child: _pane(stacked: true)),
                      ),
                    ),
                  if (picking)
                    Positioned(
                      left: 16,
                      right: 16,
                      bottom: 24,
                      child: Center(
                        child: ConstrainedBox(
                          constraints: const BoxConstraints(maxWidth: 420),
                          child: PiumaEnter(
                            child: PhoneSelectBar(
                              allRead: picked.every((r) => r.seen),
                              onArchive:
                                  _folder == MailFolder.archive || _showingJunk
                                  ? null
                                  : () => _act(picked, MessageAction.archive),
                              onNotSpam: _showingJunk
                                  ? () => _act(picked, MessageAction.notJunk)
                                  : null,
                              onSeen: (seen) {
                                _markSeen(picked, seen);
                                _refreshPicked(seen);
                              },
                              onDelete: () =>
                                  _act(picked, MessageAction.delete),
                              onMove: _oneAccount(picked)
                                  ? () => _move(picked)
                                  : null,
                              onSnooze: _snoozable
                                  ? () => _snooze(picked)
                                  : null,
                            ),
                          ),
                        ),
                      ),
                    ),
                ],
              ),
      );
    }
    return DecoratedBox(
      decoration: BoxDecoration(
        color: c.surface,
        border: _tablet || _tabletTall
            ? null
            : BorderDirectional(start: BorderSide(color: c.line)),
      ),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Container(
            width: _tablet ? 380 : (rail ? 360 : 400),
            decoration: BoxDecoration(
              border: BorderDirectional(end: BorderSide(color: c.line)),
            ),
            child: list,
          ),
          Expanded(child: _pane(stacked: false)),
        ],
      ),
    );
  }

  /// `DesktopCaveau` and `DesktopAllegati`: the cards fill the pane; an
  /// opened email covers them, with Back to return, as does compose.
  Widget _board(BuildContext context) {
    final c = PiumaTheme.of(context);
    final covered = _composing != null || (_readerUp && _selected != null);
    return DecoratedBox(
      decoration: BoxDecoration(
        color: c.surface,
        border: _tablet || _tabletTall
            ? null
            : BorderDirectional(start: BorderSide(color: c.line)),
      ),
      // The board itself has no entrance: its cards have theirs.
      child: covered
          ? PiumaEnter(
              child: Listener(
                onPointerDown: (e) {
                  if (e.buttons & kBackMouseButton != 0) {
                    setState(() => _readerUp = false);
                  }
                },
                child: _pane(stacked: true),
              ),
            )
          : _folder == MailFolder.attachments
          ? AttachmentBoard(
              key: ValueKey(_filesQuery),
              initialQuery: _filesQuery,
              source: widget.source,
              now: widget.now,
              account: _account,
              onOpen: _open,
              onToast: _toast,
            )
          : VaultBoard(
              source: widget.source,
              now: widget.now,
              account: _account,
              onOpen: _open,
              onToast: _toast,
            ),
    );
  }

  /// The phone tile: what is waiting, and the nearest day.
  Widget _vaultTile(BuildContext context) {
    final l = AppLocalizations.of(context);
    final locale = Localizations.localeOf(context).toLanguageTag();
    final now = widget.now();
    final view = VaultView(_vaultCards, now);
    return VaultTile(
      status: vaultStatus(l, view, now, locale),
      urgent: view.needs.isNotEmpty,
      onTap: () => _showPhoneFolder(MailFolder.vault),
    );
  }

  /// `DesktopEdicola`: the issues beside the open one, set as an article.
  Widget _newsletters(BuildContext context, {required bool rail}) {
    final c = PiumaTheme.of(context);
    final list = NewsletterList(
      source: widget.source,
      now: widget.now,
      account: _account,
      selected: _stacked ? null : _selected?.key,
      onSelect: _open,
    );
    final pane = NewsletterPane(
      source: widget.source,
      row: _selected,
      now: widget.now,
      onBack: _stacked ? () => setState(() => _readerUp = false) : null,
      // Straight to the source: the open row still says unread.
      onReadLater: (row) async {
        final l = AppLocalizations.of(context);
        try {
          await widget.source.setSeen([row], false);
          if (mounted) _toast(l.readLaterDone);
        } catch (_) {
          if (mounted) _toast(l.seenFailed);
        }
      },
      onToast: _toast,
    );
    final decoration = BoxDecoration(
      color: c.surface,
      border: _tablet || _tabletTall
          ? null
          : BorderDirectional(start: BorderSide(color: c.line)),
    );
    if (_stacked) {
      final covered = _readerUp && _selected != null;
      return DecoratedBox(
        decoration: decoration,
        child: PiumaEnter(key: ValueKey(covered), child: covered ? pane : list),
      );
    }
    return DecoratedBox(
      decoration: decoration,
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Container(
            width: _tablet ? 380 : (rail ? 360 : 400),
            decoration: BoxDecoration(
              border: BorderDirectional(end: BorderSide(color: c.line)),
            ),
            child: list,
          ),
          Expanded(child: pane),
        ],
      ),
    );
  }

  /// What sits beside the list: compose, the selection, or the message.
  Widget _pane({required bool stacked}) => switch (_composing) {
    final draft? => ComposePane(
      key: ValueKey(_composeRound),
      accounts: widget.source.accounts,
      initial: draft,
      error: _composeError,
      signatures: _signatures,
      aliases: _aliases,
      groups: _groups,
      onManageSignatures: (id) =>
          _openSettings(section: SettingsSection.writing, signature: id),
      onSend: _send,
      onSchedule: _schedule,
      now: widget.now,
      onClose: _closeCompose,
      onDiscard: _discardCompose,
      onSave: widget.source.saveDraft,
      templates: widget.source.templates,
      suggest: widget.source.suggestRecipients,
      extras: widget.source,
      onSaveTemplate: widget.source.saveTemplate,
      onTemplateUsed: widget.source.templateUsed,
      onManageTemplates: () =>
          _openSettings(section: SettingsSection.templates),
    ),
    null when _picked.isNotEmpty => SelectionPanel(
      rows: _picked.values.toList(),
      onArchive: _folder == MailFolder.archive || _showingJunk
          ? null
          : () => _act(_picked.values.toList(), MessageAction.archive),
      onNotSpam: _showingJunk
          ? () => _act(_picked.values.toList(), MessageAction.notJunk)
          : null,
      onDelete: () => _act(_picked.values.toList(), MessageAction.delete),
      onMove: _oneAccount(_picked.values)
          ? (at) => _move(_picked.values.toList(), anchor: at)
          : null,
      onLabel: _folder == MailFolder.drafts
          ? null
          : (at) => _label(_picked.values.toList(), anchor: at),
      onSnooze: _snoozable
          ? (at) => _snooze(_picked.values.toList(), anchor: at)
          : null,
      onSeen: (seen) {
        _markSeen(_picked.values.toList(), seen);
        _refreshPicked(seen);
      },
      onStar: _folder == MailFolder.drafts
          ? null
          : (on) => _star(_picked.values.toList(), on),
      onCopy: _oneAccount(_picked.values) && _folder != MailFolder.drafts
          ? (at) => _copy(_picked.values.toList(), anchor: at)
          : null,
      onExport: _folder == MailFolder.drafts
          ? null
          : () => _export(_picked.values.toList()),
    ),
    null => Reader(
      source: widget.source,
      row: _selected,
      now: widget.now,
      onBack: stacked ? () => setState(() => _readerUp = false) : null,
      tablet: (_tablet && !stacked) || _tabletTall,
      backLabel: switch (_folder) {
        MailFolder.waiting => AppLocalizations.of(context).folderWaiting,
        MailFolder.vault => AppLocalizations.of(context).folderVault,
        MailFolder.attachments => AppLocalizations.of(
          context,
        ).folderAttachments,
        _ => null,
      },
      // Archived mail is already in Archive; a reply to your own
      // message would go back to you.
      onArchive: _inArchive
          ? null
          : (row) => _act([row], MessageAction.archive),
      onDelete: (row) => _act([row], MessageAction.delete),
      onMove: _canMove ? (row, at) => _move([row], anchor: at) : null,
      onSnooze: _canSnooze(_selected)
          ? (row, at) => _snooze([row], anchor: at)
          : null,
      onWake: _selected?.folder == MailFolder.snoozed
          ? (row) => _wake([row])
          : null,
      onWriteAgain: _waits(_selected) ? _writeAgain : null,
      onStopWaiting: _waits(_selected) ? (row) => _stopWaiting([row]) : null,
      onRemind: _waits(_selected)
          ? (row, at) => _remindMe(row, anchor: at)
          : null,
      onReply: _inSent ? null : _reply,
      onReplyAll: _inSent ? null : _replyAll,
      onReplyList: _inSent ? null : _replyList,
      onForward: _canForward(_selected) ? _forward : null,
      onForwardAttachment: _canForward(_selected)
          ? (row) => _actions.forwardAsAttachment(row)
          : null,
      onRedirect: _canForward(_selected)
          ? (row) => _actions.redirect(row)
          : null,
      onEditAsNew: _canForward(_selected)
          ? (row) => _actions.editAsNew(row)
          : null,
      onViewSource: (row) => _actions.viewSource(row),
      onSaveEml: (row) => _actions.saveEml(row),
      onMute: (row, muted, done) => _actions.setMuted(row, muted, done: done),
      zoom: _zoom,
      onTextSize: _textSize,
      onQuickReply: _inSent
          ? null
          : (row, body, text, all, envelope) =>
                _quickReply(row, body, text, all: all, envelope: envelope),
      replyFrom: _replyFromOf,
      onSender: (row, at) => _senderCard(row, anchor: at),
      onLabel: (row, at) => _label([row], anchor: at),
      // The open row may say read still: it is the opposite until now.
      onSeen: (row, seen) => _markSeen([row.withSeen(!seen)], seen),
      onSide: _canSide(_selected) ? _side : null,
      onReportSpam: _canReportSpam(_selected)
          ? (row) => _act([row], MessageAction.junk)
          : null,
      onNotSpam: _inJunk(_selected)
          ? (row) => _act([row], MessageAction.notJunk)
          : null,
      onUnsubscribe: (row) =>
          unsubscribeFrom(context, widget.source, row, onToast: _toast),
      onStar: (row, on) => _star([row], on),
      onCopy: _canMove ? (row, at) => _copy([row], anchor: at) : null,
    ),
  };
}
