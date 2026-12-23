part of '../inbox_screen.dart';

// The extension is part of the state it calls `setState` on.
// ignore_for_file: invalid_use_of_protected_member

/// The phone layout.
extension _InboxPhone on _InboxScreenState {
  /// Above the phone list, never folding: the offline strip, and the way
  /// back from Waiting.
  Widget _phoneAbove(SyncStatus status) => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      if (status.offline) const PiumaEnter(child: OfflineBanner()),
      if (_folder == MailFolder.waiting && _mailbox == null)
        WaitingBack(onBack: () => _showPhoneFolder(MailFolder.inbox)),
    ],
  );

  /// The zones in a strip at the top of the phone list
  /// (`ZonesToApprove`, variant 2). They wait for a first download to
  /// end, as on `StatesSync`.
  List<(Widget, int)> _phoneZones(SyncStatus status) =>
      _accountOf(status.downloading) == null &&
          _folder == MailFolder.inbox &&
          _mailbox == null &&
          _everyAccount &&
          _group == null
      ? [
          if (_letters.$1 > 0)
            (
              NewslettersTile(
                unread: _letters.$2,
                onTap: () => _showPhoneFolder(MailFolder.newsletters),
              ),
              4,
            ),
          if (_hasVault) (_vaultTile(context), 3),
          if (_files.isNotEmpty)
            (
              AttachmentsTile(
                fresh: newFiles(_files, widget.now()),
                onTap: () => _showPhoneFolder(MailFolder.attachments),
              ),
              4,
            ),
        ]
      : const <(Widget, int)>[];

  /// The top of the phone list, folding as it scrolls (`HomeToApprove`,
  /// variant 2): the title, search, and one row of chips with the filters
  /// (`FiltersToApprove`, variant 2).
  Widget _phoneHeader(SyncStatus status) {
    final downloading = _accountOf(status.downloading);
    return PhoneFoldingHeader(
      title: (fold) => PhoneInboxHeader(
        accounts: widget.source.accounts,
        account: _account,
        folder: _folder,
        title: _folder == MailFolder.label ? _shownLabel?.name : _mailboxName,
        onAccounts: _openAccounts,
        dimmed: status.failed,
        group: _groupOf(_listGroup),
        onGroups:
            _separate.isNotEmpty &&
                _folder == MailFolder.inbox &&
                _mailbox == null
            ? _openGroups
            : null,
        fold: fold,
        onSearch: _openSearch,
      ),
      search: PhoneSearchField(
        accounts: widget.source.accounts.length,
        account: _groupOf(_listGroup)?.name ?? _accountOf(_account)?.name,
        syncing: downloading?.name,
        onTap: _openSearch,
      ),
      chips: _hasTabs
          ? PhoneChipRow(
              tabs: InboxTabs(
                tab: _tab,
                counts: _tabs,
                onTab: _pickTab,
                unread: _onlyUnread,
                onUnread: _pickUnread,
                phone: true,
              ),
            )
          : null,
    );
  }

  /// Under the phone header, scrolling away with the list: the zones,
  /// first-sync progress, the away line, emails waiting long, and the
  /// card of an account that can't sign in.
  Widget _phoneUnder(SyncStatus status) {
    final downloading = _accountOf(status.downloading);
    final failed = _failedAccount(status);
    final zones = _phoneZones(status);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (zones.isNotEmpty) ZoneStrip(zones: zones),
        if (_crashed) _crashLine(const EdgeInsets.fromLTRB(20, 4, 20, 8)),
        if (downloading != null && status.total > 0)
          Padding(
            padding: const EdgeInsets.fromLTRB(20, 4, 20, 8),
            child: SyncProgress(
              account: downloading,
              done: status.done,
              total: status.total,
              now: widget.now,
            ),
          ),
        ..._awayTop(const EdgeInsets.fromLTRB(20, 4, 20, 8)),
        // Trash and spam: Empty, as at the head of the desktop's list.
        if (_emptyButton() case final empty?)
          Padding(
            padding: const EdgeInsetsDirectional.fromSTEB(20, 0, 12, 4),
            child: Align(
              alignment: AlignmentDirectional.centerEnd,
              child: empty,
            ),
          ),
        // Only when something has waited 3 days or more.
        if (_waiting.long > 0 &&
            downloading == null &&
            _folder == MailFolder.inbox &&
            _mailbox == null &&
            _everyAccount &&
            _group == null)
          Padding(
            padding: const EdgeInsets.fromLTRB(20, 4, 20, 4),
            child: PiumaEnter(
              child: WaitingLine(
                count: _waiting.long,
                onTap: () => _showPhoneFolder(MailFolder.waiting),
              ),
            ),
          ),
        if (failed != null)
          Padding(
            padding: const EdgeInsets.fromLTRB(20, 6, 20, 8),
            child: PiumaEnter(
              child: SignInCard(
                account: failed,
                onSignIn: () => showSignInAgain(
                  context,
                  source: widget.source,
                  account: failed,
                  phone: true,
                ),
                onLater: () => setState(() => _later.add(failed.id)),
              ),
            ),
          ),
      ],
    );
  }

  /// Search on the phone. A message opened from it reads over it, and
  /// Back returns to the search as it was left.
  Widget _phoneSearch() => SearchPanel(
    key: _searchKey,
    source: widget.source,
    now: widget.now,
    initialQuery: _searchQuery,
    phone: true,
    initialAccount: _account,
    initialGroup: _groupOf(_listGroup),
    onClose: _closeSearch,
    onOpen: _openFound,
    onReply: (row, body) {
      _closeSearch();
      _reply(row, body);
    },
    onArchive: (row) => _act([row], MessageAction.archive),
  );

  /// The open email on the phone. Opened from the list, a sideways swipe
  /// turns to the next or the one before ([MailPager]).
  Widget _phoneReader(MailRow reading) {
    if (_searching) return _phoneEmail(reading, true);
    return MailPager(
      row: reading,
      near: (row, step) => _list.currentState?.near(row, step),
      build: _phoneEmail,
      onTurn: _turn,
    );
  }

  /// Swiped to [row] in an open email: it is read now, as on a tap.
  void _turn(MailRow row) {
    setState(() => _selected = row.withSeen(true));
    if (!row.seen) _markSeen([row], true);
  }

  Widget _phoneEmail(MailRow reading, bool showing) {
    final reader = Reader(
      source: widget.source,
      row: reading,
      now: widget.now,
      phone: true,
      onBack: () => setState(() => _selected = null),
      onArchive: _inArchive
          ? null
          : (row) => _act([row], MessageAction.archive),
      onDelete: (row) => _act([row], MessageAction.delete),
      onMove: _canMove ? (row, _) => _move([row], phone: true) : null,
      onLabel: (row, _) => _label([row]),
      onSnooze: _canSnooze(reading)
          ? (row, _) => _snooze([row], phone: true)
          : null,
      onWake: reading.folder == MailFolder.snoozed
          ? (row) => _wake([row])
          : null,
      onWriteAgain: _waits(reading) ? _writeAgain : null,
      onStopWaiting: _waits(reading)
          ? (row) => _stopWaiting([row], reopen: false)
          : null,
      onRemind: _waits(reading)
          ? (row, _) => _remindMe(row, phone: true)
          : null,
      onReply: _inSent ? null : _reply,
      onReplyAll: _inSent ? null : _replyAll,
      onReplyList: _inSent ? null : _replyList,
      onForward: _canForward(reading) ? _forward : null,
      onForwardAttachment: _canForward(reading)
          ? (row) => _actions.forwardAsAttachment(row)
          : null,
      onRedirect: _canForward(reading) ? (row) => _actions.redirect(row) : null,
      onEditAsNew: _canForward(reading)
          ? (row) => _actions.editAsNew(row)
          : null,
      onViewSource: (row) => _actions.viewSource(row),
      onSaveEml: (row) => _actions.saveEml(row),
      onMute: (row, muted, done) => _actions.setMuted(row, muted, done: done),
      zoom: _zoom,
      onTextSize: _textSize,
      onReportSpam: _canReportSpam(reading)
          ? (row) => _act([row], MessageAction.junk)
          : null,
      onNotSpam: _inJunk(reading)
          ? (row) => _act([row], MessageAction.notJunk)
          : null,
      onQuickReply: (row, body, text, all, envelope) =>
          _quickReply(row, body, text, all: all, envelope: envelope),
      replyFrom: _replyFromOf,
      moreMenu: showing ? _more : null,
      backLabel: switch (_folder) {
        MailFolder.newsletters => AppLocalizations.of(
          context,
        ).folderNewsletters,
        MailFolder.snoozed => AppLocalizations.of(context).folderSnoozed,
        MailFolder.waiting => AppLocalizations.of(context).folderWaiting,
        MailFolder.vault => AppLocalizations.of(context).folderVault,
        MailFolder.attachments => AppLocalizations.of(
          context,
        ).folderAttachments,
        _ => null,
      },
      onUnsubscribe: (row) =>
          unsubscribeFrom(context, widget.source, row, onToast: _toast),
      onSender: (row, _) => _senderCard(row, phone: true),
      onSide: _canSide(reading) ? _side : null,
      onStar: (row, on) => _star([row], on),
      onCopy: _canMove ? (row, _) => _copy([row], phone: true) : null,
    );
    return reader;
  }

  /// The `Phone` layout: the inbox fills the screen, and reading, writing
  /// and searching each take it over, with Back to return.
  Widget _phone(BuildContext context) {
    final c = PiumaTheme.of(context);
    final composing = _composing;
    final reading = _selected;
    final picking = _picked.isNotEmpty;
    final Widget page;
    Widget? compose;
    if (composing != null) {
      compose = ComposePane(
        key: ValueKey(_composeRound),
        accounts: widget.source.accounts,
        initial: composing,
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
        phone: true,
      );
    }
    if (_folder == MailFolder.attachments) {
      page = PhoneAttachments(
        source: widget.source,
        now: widget.now,
        account: _account,
        onBack: () => _showPhoneFolder(MailFolder.inbox),
        onOpen: _open,
        onToast: _toast,
      );
    } else if (_folder == MailFolder.vault) {
      page = PhoneVault(
        source: widget.source,
        now: widget.now,
        account: _account,
        onBack: () => _showPhoneFolder(MailFolder.inbox),
        onOpen: _open,
        onToast: _toast,
        onCategory: (c) => setState(() => _vaultPage = c),
      );
    } else if (_folder == MailFolder.newsletters && _mailbox == null) {
      page = PhoneNewsletters(
        source: widget.source,
        now: widget.now,
        account: _account,
        onBack: () => _showPhoneFolder(MailFolder.inbox),
        onOpen: _open,
      );
    } else {
      page = Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (picking)
            PhoneSelectHeader(
              count: _picked.length,
              total: _total,
              onCancel: _unpickAll,
              onAll: _pickAll,
            )
          else
            ValueListenableBuilder<SyncStatus>(
              valueListenable: widget.source.status,
              builder: (context, status, _) => _phoneAbove(status),
            ),
          Expanded(
            child: DecoratedBox(
              decoration: BoxDecoration(
                border: Border(
                  top: picking ? BorderSide(color: c.line) : BorderSide.none,
                ),
              ),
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
                selected: null,
                onSelect: _open,
                onOutbox: _openOutgoing,
                phone: true,
                picked: _picked.keys.toSet(),
                onPick: _pick,
                onTotal: (n) {
                  if (n != _total) setState(() => _total = n);
                },
                onNoticeArchive: (rows) => _act(rows, MessageAction.archive),
                onSwipe: picking ? null : _swipeArchive,
                swipeAs: _swipeAs,
                leftSwipeAs: _leftSwipeAs,
                onSnoozeSwipe: picking ? null : _swipeSnooze,
                rightSwipe: _rightSwipe,
                leftSwipe: _leftSwipe,
                top: picking
                    ? const []
                    : [
                        ValueListenableBuilder<SyncStatus>(
                          valueListenable: widget.source.status,
                          builder: (context, status, _) => _phoneHeader(status),
                        ),
                        SliverToBoxAdapter(
                          child: ValueListenableBuilder<SyncStatus>(
                            valueListenable: widget.source.status,
                            builder: (context, status, _) =>
                                _phoneUnder(status),
                          ),
                        ),
                      ],
              ),
            ),
          ),
        ],
      );
    }
    final home = composing == null && reading == null && !_searching;
    final picked = _picked.values.toList();
    return PopScope(
      // Back from Sent or Archive returns to the inbox first.
      canPop:
          home && !picking && _folder == MailFolder.inbox && _mailbox == null,
      onPopInvokedWithResult: (didPop, _) {
        if (didPop || composing != null) return;
        // Back with the More menu open closes just the menu.
        if (_more.isOpen) {
          _more.close();
          return;
        }
        if (home && !picking && _vaultPage != null) {
          setState(() => _vaultPage = null);
          return;
        }
        if (home && !picking) {
          _showPhoneFolder(MailFolder.inbox);
          return;
        }
        setState(() {
          if (!(_searching && reading != null)) _searching = false;
          _selected = null;
          _picked.clear();
        });
      },
      child: Scaffold(
        backgroundColor: c.surface,
        body: Stack(
          children: [
            Positioned.fill(
              child: SafeArea(
                child: PhoneLayers(
                  layers: [
                    // PhoneLayers moves them: a screen that comes up grows
                    // out of what was touched; a folder switch is instant.
                    KeyedSubtree(
                      key: ValueKey(('list', _folder)),
                      // The compose button lives on the list, so a draft
                      // shrinking back into it is drawn over it.
                      child: Stack(
                        children: [
                          Positioned.fill(child: page),
                          if (home &&
                              !picking &&
                              _folder != MailFolder.newsletters &&
                              _folder != MailFolder.vault &&
                              _folder != MailFolder.attachments)
                            PositionedDirectional(
                              end: ComposeFab.right,
                              bottom: ComposeFab.bottom,
                              child: ComposeFab(
                                onTap: _openCompose,
                                raised: _toastUp,
                              ),
                            ),
                        ],
                      ),
                    ),
                    if (_folder == MailFolder.vault && _vaultPage != null)
                      KeyedSubtree(
                        key: ValueKey(('vault', _vaultPage)),
                        child: PhoneVaultPage(
                          source: widget.source,
                          now: widget.now,
                          account: _account,
                          category: _vaultPage!,
                          onBack: () => setState(() => _vaultPage = null),
                          onOpen: _open,
                          onToast: _toast,
                          onCategory: (c) => setState(() => _vaultPage = c),
                        ),
                      ),
                    if (_searching)
                      KeyedSubtree(
                        key: const ValueKey('search'),
                        child: _phoneSearch(),
                      ),
                    if (reading != null)
                      KeyedSubtree(
                        key: const ValueKey('reader'),
                        child: _phoneReader(reading),
                      ),
                    if (compose != null)
                      KeyedSubtree(
                        key: ValueKey(('compose', _composeRound)),
                        child: compose,
                      ),
                  ],
                  canFollow: () => !_more.isOpen,
                  onBack: () => Navigator.maybePop(context),
                ),
              ),
            ),
            if (home && picking)
              Positioned(
                left: 12,
                right: 12,
                bottom: 28 + MediaQuery.paddingOf(context).bottom,
                child: PiumaEnter(
                  child: PhoneSelectBar(
                    allRead: picked.every((r) => r.seen),
                    onArchive: _folder == MailFolder.archive || _showingJunk
                        ? null
                        : () => _act(picked, MessageAction.archive),
                    onNotSpam: _showingJunk
                        ? () => _act(picked, MessageAction.notJunk)
                        : null,
                    onSeen: (seen) {
                      _markSeen(picked, seen);
                      _refreshPicked(seen);
                    },
                    onDelete: () => _act(picked, MessageAction.delete),
                    onMove: _oneAccount(picked)
                        ? () => _move(picked, phone: true)
                        : null,
                    onSnooze: _snoozable
                        ? () => _snooze(picked, phone: true)
                        : null,
                    onMore: _folder == MailFolder.drafts
                        ? null
                        : () => _phoneSelectMore(picked),
                  ),
                ),
              ),
          ],
        ),
      ),
    );
  }
}
