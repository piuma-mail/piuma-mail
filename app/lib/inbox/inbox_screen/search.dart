part of '../inbox_screen.dart';

// The extension is part of the state it calls `setState` on.
// ignore_for_file: invalid_use_of_protected_member

/// Search, the command palette and reports.
extension _InboxSearch on _InboxScreenState {
  void _openSearch([String query = '']) => setState(() {
    _palette = false;
    _searchQuery = query;
    _searchKey = GlobalKey();
    _searching = true;
  });

  void _closeSearch() => setState(() => _searching = false);

  /// ⌘K: the palette on the desktop, search on the phone.
  void _openPalette() {
    if (MediaQuery.sizeOf(context).width < phoneWidth) {
      _openSearch();
      return;
    }
    setState(() {
      _searching = false;
      _palette = true;
    });
  }

  void _closePalette() => setState(() => _palette = false);

  /// Closes the palette, then does [run].
  VoidCallback _fromPalette(VoidCallback run) => () {
    _closePalette();
    run();
  };

  List<PaletteCommand> _paletteCommands(AppLocalizations l) {
    PaletteCommand go(PiumaIcon icon, String place, MailFolder folder) =>
        PaletteCommand(
          icon,
          l.paletteGoTo(bidiArg(context, place)),
          _fromPalette(() => _showFolder(folder)),
        );
    return [
      PaletteCommand(
        PiumaIcon.compose,
        l.newMessage,
        _fromPalette(_openCompose),
      ),
      if (_picked.isEmpty && _canForward(_selected))
        PaletteCommand(
          PiumaIcon.forward,
          l.actionForward,
          _fromPalette(() => _forward(_selected!)),
          meta: 'F',
        ),
      ..._readerCommands(l),
      go(PiumaIcon.inbox, l.unifiedInbox, MailFolder.inbox),
      if (_waiting.all > 0)
        go(PiumaIcon.hourglass, l.folderWaiting, MailFolder.waiting),
      if (_snoozed > 0)
        go(PiumaIcon.clock, l.folderSnoozed, MailFolder.snoozed),
      if (_drafts > 0) go(PiumaIcon.pen, l.folderDrafts, MailFolder.drafts),
      go(PiumaIcon.send, l.folderSent, MailFolder.sent),
      go(PiumaIcon.archive, l.folderArchive, MailFolder.archive),
      if (_letters.$1 > 0)
        go(PiumaIcon.newsletter, l.folderNewsletters, MailFolder.newsletters),
      if (_hasVault) go(PiumaIcon.vault, l.folderVault, MailFolder.vault),
      if (_files.isNotEmpty)
        go(PiumaIcon.paperclip, l.folderAttachments, MailFolder.attachments),
      PaletteCommand(
        PiumaIcon.settings,
        l.settings,
        _fromPalette(() => _openSettings()),
      ),
      PaletteCommand(
        PiumaIcon.warning,
        l.reportProblem,
        _fromPalette(() => _report(ReportKind.problem)),
        keywords: 'bug report',
        meta: l.paletteHelp,
      ),
      PaletteCommand(
        PiumaIcon.spark,
        l.suggestIdea,
        _fromPalette(() => _report(ReportKind.idea)),
        keywords: 'report feedback',
        meta: l.paletteHelp,
      ),
    ];
  }

  /// ⌘K's commands for the open email: Reply all and the rest of the
  /// reader's More, the next and previous email, and the text size.
  List<PaletteCommand> _readerCommands(AppLocalizations l) {
    final open = _selected;
    if (_picked.isNotEmpty || open == null) return const [];
    final apple =
        defaultTargetPlatform == TargetPlatform.macOS ||
        defaultTargetPlatform == TargetPlatform.iOS;
    final mod = apple ? '⌘' : 'Ctrl ';
    void withBody(void Function(MailRow, String, [String]) answer) => widget
        .source
        .body(open)
        .catchError((Object _) => '')
        .then((body) => mounted ? answer(open, body) : null);
    return [
      if (!_inSent)
        PaletteCommand(
          PiumaIcon.replyAll,
          l.actionReplyAll,
          _fromPalette(() => withBody(_replyAll)),
          meta: 'A',
        ),
      if (_canForward(open)) ...[
        PaletteCommand(
          PiumaIcon.paperclip,
          l.actionForwardAttachment,
          _fromPalette(() => _actions.forwardAsAttachment(open)),
        ),
        PaletteCommand(
          PiumaIcon.arrowRight,
          l.actionRedirect,
          _fromPalette(() => _actions.redirect(open)),
        ),
        PaletteCommand(
          PiumaIcon.pen,
          l.actionEditAsNew,
          _fromPalette(() => _actions.editAsNew(open)),
        ),
      ],
      PaletteCommand(
        PiumaIcon.document,
        l.actionViewSource,
        _fromPalette(() => _actions.viewSource(open)),
        keywords: 'headers raw',
      ),
      PaletteCommand(
        PiumaIcon.download,
        l.actionSaveEml,
        _fromPalette(() => _actions.saveEml(open)),
        keywords: 'export',
      ),
      PaletteCommand(
        PiumaIcon.arrowRight,
        l.shortcutNextEmail,
        _fromPalette(() => _step(open, 1)),
        meta: 'J',
      ),
      PaletteCommand(
        PiumaIcon.chevronLeft,
        l.shortcutPreviousEmail,
        _fromPalette(() => _step(open, -1)),
        meta: 'K',
      ),
      PaletteCommand(
        PiumaIcon.plus,
        l.zoomIn,
        _fromPalette(() => _zoomBy(1)),
        meta: '$mod+',
      ),
      PaletteCommand(
        PiumaIcon.search,
        l.zoomOut,
        _fromPalette(() => _zoomBy(-1)),
        meta: '$mod−',
      ),
      PaletteCommand(
        PiumaIcon.search,
        l.zoomReset,
        _fromPalette(() => _zoomTo(1)),
        meta: '${mod}0',
      ),
      PaletteCommand(PiumaIcon.sliders, l.textSize, _fromPalette(_textSize)),
    ];
  }

  /// The report sheet, as from ⌘K, Settings › Help & feedback or a shake.
  Future<void> _report(ReportKind kind) =>
      openReport(context, source: widget.source, kind: kind);

  /// The crash line's Report: the sheet with Problem picked; the crash
  /// goes in its log.
  Future<void> _reportCrash() async {
    await _report(ReportKind.problem);
    if (!mounted) return;
    _dismissCrash();
  }

  void _dismissCrash() {
    widget.source.dismissCrash();
    setState(() => _crashed = false);
  }

  Widget _crashLine(EdgeInsets padding) => Padding(
    padding: padding,
    child: PiumaEnter(
      child: CrashLine(onReport: _reportCrash, onDismiss: _dismissCrash),
    ),
  );

  Widget _commandPalette(BuildContext context) {
    final l = AppLocalizations.of(context);
    String address(Contact p) =>
        p.name.isEmpty ? p.email : '${p.name} <${p.email}>';
    return CommandPalette(
      source: widget.source,
      now: widget.now,
      commands: _paletteCommands(l),
      onWrite: (p) {
        _closePalette();
        final accounts = widget.source.accounts;
        if (accounts.isEmpty) return;
        _openCompose(
          Draft(accountId: _account ?? accounts.first.id, to: [address(p)]),
        );
      },
      onFrom: (p) => _openSearch('from:${p.email}'),
      onFilesFrom: (p) => setState(() {
        _palette = false;
        _folder = MailFolder.attachments;
        _mailbox = null;
        _selected = null;
        _picked.clear();
        _filesQuery = p.email;
      }),
      filesFrom: (p) => _files
          .where((f) => f.row.fromEmail.toLowerCase() == p.email.toLowerCase())
          .length,
      onSearch: _openSearch,
      onOpen: (row) {
        _closePalette();
        _openFound(row);
      },
      onClose: _closePalette,
    );
  }

  /// Opens a search result in the reading pane.
  void _openFound(MailRow row) {
    final phone = MediaQuery.sizeOf(context).width < phoneWidth;
    setState(() {
      _searching = phone && row.folder != MailFolder.drafts;
      _composing = null;
      _picked.clear();
    });
    _open(row);
  }
}
