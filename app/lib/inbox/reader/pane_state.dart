part of '../reader.dart';

class _ReaderState extends State<Reader> {
  late final _images = RemoteImages(widget.source);
  final _replyText = TextEditingController();

  /// The conversation's messages, when the row is one.
  Future<List<MailRow>>? _thread;
  ThreadBrief? _brief;
  StreamSubscription<ThreadBrief?>? _briefs;
  StreamSubscription<void>? _changes;

  /// Messages opened or closed by hand, by key.
  final _opened = <Object, bool>{};

  /// "6 read messages" was pressed.
  bool _showAll = false;

  /// "In short" on the phone, shown by the Summary button.
  bool _briefShown = false;

  /// The subject translated, while a message shows translated.
  String? _subject;

  /// The messages showing translated, by key: they print as they show.
  final _translations = <Object, Readable>{};

  /// Read or unread as set from More or its key since it opened; until
  /// then, as the row says.
  bool? _seenNow;

  /// "Original layout" for each message shown that has one and shows
  /// its reading view, by key.
  final _layouts = <Object, VoidCallback>{};

  /// Whether the open email's list can be left, once known: More's
  /// Unsubscribe shows only then.
  bool _leavable = false;

  /// Who each message went to and who answers go to, by key, once the
  /// engine says (null: it can't say). Asked once per message.
  final _envelopes = <Object, MailEnvelope?>{};

  /// The quick reply box goes to everyone: its Reply all, off for each
  /// email opened.
  bool _replyAll = false;

  /// [row]'s envelope when known; the first call asks for it.
  MailEnvelope? _envelope(MailRow row) {
    final key = row.key;
    if (_envelopes.containsKey(key)) return _envelopes[key];
    _envelopes[key] = null;
    widget.source.envelope(row).catchError((Object _) => null).then((e) {
      if (!mounted || e == null) return;
      setState(() => _envelopes[key] = e);
    });
    return null;
  }

  @override
  void initState() {
    super.initState();
    HardwareKeyboard.instance.addHandler(_printKey);
    HardwareKeyboard.instance.addHandler(_seenKey);
    _changes = widget.source.changes.listen((_) => unawaited(_readAgain()));
    _load();
  }

  @override
  void dispose() {
    HardwareKeyboard.instance.removeHandler(_printKey);
    HardwareKeyboard.instance.removeHandler(_seenKey);
    _briefs?.cancel();
    _changes?.cancel();
    _replyText.dispose();
    super.dispose();
  }

  /// ⇧⌘U on Apple, Ctrl+Shift+U elsewhere: unread, or read again, while
  /// a message is shown and nothing covers it.
  bool _seenKey(KeyEvent event) {
    if (AppLock.lockedNow) return false;
    if (event is! KeyDownEvent || event.logicalKey != LogicalKeyboardKey.keyU) {
      return false;
    }
    final keys = HardwareKeyboard.instance;
    final mod = _apple ? keys.isMetaPressed : keys.isControlPressed;
    if (!mod || !keys.isShiftPressed || keys.isAltPressed) return false;
    // A text field keeps it (Ctrl+Shift+U types a character on Linux).
    final focus = FocusManager.instance.primaryFocus?.context;
    if (focus != null &&
        (focus.widget is EditableText ||
            focus.findAncestorWidgetOfExactType<EditableText>() != null)) {
      return false;
    }
    final row = widget.row;
    if (!mounted || row == null || _seen(row) == null) return false;
    if (!(ModalRoute.of(context)?.isCurrent ?? true)) return false;
    _seen(row)!();
    return true;
  }

  /// Mark as unread, or as read once it was marked unread.
  VoidCallback? _seen(MailRow row) {
    final onSeen = widget.onSeen;
    if (onSeen == null || row.folder == MailFolder.drafts) return null;
    return () {
      final seen = !(_seenNow ?? row.seen);
      setState(() => _seenNow = seen);
      onSeen(row, seen);
    };
  }

  /// A message view says whether it can show its original layout now.
  void _layout(Object key, VoidCallback? show) {
    if (show == null) {
      if (_layouts.remove(key) == null) return;
    } else {
      if (_layouts[key] == show) return;
      _layouts[key] = show;
    }
    if (!mounted) return;
    // Told while the tree is being built: draw the toolbar again after.
    if (SchedulerBinding.instance.schedulerPhase ==
        SchedulerPhase.persistentCallbacks) {
      SchedulerBinding.instance.addPostFrameCallback((_) {
        if (mounted) setState(() {});
      });
    } else {
      setState(() {});
    }
  }

  /// "Original layout" for the message opened, else the last one shown
  /// that has one.
  VoidCallback? _original(MailRow row) =>
      _layouts[row.key] ?? _layouts.values.lastOrNull;

  /// ⌘P on Apple, Ctrl+P elsewhere, while a message is shown and nothing
  /// covers it.
  bool _printKey(KeyEvent event) {
    if (AppLock.lockedNow) return false;
    if (event is! KeyDownEvent || event.logicalKey != LogicalKeyboardKey.keyP) {
      return false;
    }
    final keys = HardwareKeyboard.instance;
    final mod = _apple ? keys.isMetaPressed : keys.isControlPressed;
    if (!mod || keys.isShiftPressed || keys.isAltPressed) return false;
    final row = widget.row;
    if (!mounted || row == null) return false;
    if (!(ModalRoute.of(context)?.isCurrent ?? true)) return false;
    _print(row);
    return true;
  }

  static bool get _apple =>
      defaultTargetPlatform == TargetPlatform.macOS ||
      defaultTargetPlatform == TargetPlatform.iOS;

  @override
  void didUpdateWidget(Reader old) {
    super.didUpdateWidget(old);
    if (old.row?.key != widget.row?.key) {
      _replyText.clear();
    }
    if (old.row?.key != widget.row?.key ||
        old.row?.messages != widget.row?.messages) {
      _load();
    }
  }

  /// The conversation last drawn, and whose.
  (Object, List<MailRow>)? _threadShown;

  void _load() {
    final row = widget.row;
    _opened.clear();
    _showAll = false;
    _briefShown = false;
    _subject = null;
    _translations.clear();
    _seenNow = null;
    _layouts.clear();
    _leavable = false;
    _replyAll = false;
    _envelopes.clear();
    if (row != null && widget.onUnsubscribe != null) {
      widget.source
          .unsubscribeInfo(row)
          .then((info) {
            if (!mounted || widget.row?.key != row.key) return;
            setState(() => _leavable = info.kind != UnsubscribeKind.none);
          })
          .catchError((Object _) {});
    }
    _thread = row != null && row.isConversation
        ? widget.source.conversation(row)
        : null;
    _brief = null;
    _readBrief(row);
  }

  void _readBrief(MailRow? row) {
    _briefs?.cancel();
    _briefs = row != null && widget.source.features.value.inShort
        ? _briefOf(row).listen((b) {
            if (mounted) setState(() => _brief = b);
          })
        : null;
  }

  /// The conversation is being read again, and the mail changed since.
  bool _reading = false, _changedSince = false;

  /// The mail changed: replies that came join the open conversation. One
  /// read at a time, however often the mail changes during a sync.
  Future<void> _readAgain() async {
    _changedSince = true;
    if (_reading) return;
    _reading = true;
    while (_changedSince && mounted) {
      _changedSince = false;
      await _addArrived();
    }
    _reading = false;
  }

  Future<void> _addArrived() async {
    final row = widget.row;
    if (row == null || row.thread.isEmpty || row.folder == MailFolder.drafts) {
      return;
    }
    final thread = _thread;
    final List<MailRow> shown, now;
    try {
      // An email on its own may have become a conversation.
      shown = await (thread?.catchError((Object _) => [row]) ?? [row]);
      now = await widget.source.conversation(row);
    } catch (_) {
      return;
    }
    if (!mounted || widget.row?.key != row.key || _thread != thread) return;
    final before = {for (final m in shown) m.key: m};
    final after = {for (final m in now) m.key};
    // The same messages; or the one opened left, and the list says so.
    if (setEquals(before.keys.toSet(), after) || !after.contains(row.key)) {
      return;
    }
    setState(() {
      // What was on screen stays as it was, open or closed, and read or
      // not as when it opened.
      for (final e in _plan(shown)) {
        if (e is _Shown) _opened[e.row.key] = e.open;
      }
      _thread = Future.value([for (final m in now) before[m.key] ?? m]);
    });
    _readBrief(row);
  }

  /// The rules' brief at once, then the device model's words when it has
  /// a model and they hold up.
  Stream<ThreadBrief?> _briefOf(MailRow row) async* {
    final source = widget.source;
    final rules = await source.threadBrief(row).catchError((Object _) => null);
    yield rules;
    if (rules == null) return;
    final better = await source
        .rewriteBrief(rules)
        .catchError((Object _) => null);
    if (better != null) yield better;
  }

  @override
  Widget build(BuildContext context) => ReportScreen(
    name: 'Message',
    child: Builder(builder: _screen),
  );

  Widget _screen(BuildContext context) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final row = widget.row;
    if (row == null) return _NoneSelected(touch: widget.tablet);
    MailAccount? account;
    for (final a in widget.source.accounts) {
      if (a.id == row.accountId) account = a;
    }
    final locale = Localizations.localeOf(context).toLanguageTag();

    final phone = widget.phone;
    final tablet = widget.tablet && !phone;
    final onArchive = widget.onArchive == null
        ? null
        : () => widget.onArchive!(row);
    final onDelete = widget.onDelete == null
        ? null
        : () => widget.onDelete!(row);
    final onMove = widget.onMove == null
        ? null
        : (Rect? at) => widget.onMove!(row, at);
    final onSnooze = widget.onSnooze == null
        ? null
        : (Rect? at) => widget.onSnooze!(row, at);
    final onWake = widget.onWake == null ? null : () => widget.onWake!(row);
    final onStar = widget.onStar == null || row.folder == MailFolder.drafts
        ? null
        : () => widget.onStar!(row, !row.starred);
    final onCopy = widget.onCopy == null || row.folder == MailFolder.drafts
        ? null
        : (Rect? at) => widget.onCopy!(row, at);
    final onReply = widget.onReply == null
        ? null
        : () async {
            final text = _replyText.text.trim();
            _replyText.clear();
            FocusManager.instance.primaryFocus?.unfocus();
            final body = await widget.source.body(row).catchError((_) => '');
            widget.onReply!(row, body, text);
          };
    final onForward = widget.onForward == null
        ? null
        : () => widget.onForward!(row);
    final envelope = _envelope(row);
    // Answers that take the text already typed in the reply box.
    VoidCallback? answer(
      void Function(MailRow row, String body, [String text])? to,
    ) => to == null
        ? null
        : () async {
            final text = _replyText.text.trim();
            _replyText.clear();
            FocusManager.instance.primaryFocus?.unfocus();
            final body = await widget.source.body(row).catchError((_) => '');
            to(row, body, text);
          };
    // `others` is 0 for a blind copy: answering everyone would tell them.
    final onReplyAll = (envelope?.others ?? 0) > 0
        ? answer(widget.onReplyAll)
        : null;
    final muted = envelope?.muted ?? false;
    VoidCallback? one(ValueChanged<MailRow>? f) =>
        f == null ? null : () => f(row);
    final early = <_Extra>[
      if (envelope?.listPost != null)
        if (answer(widget.onReplyList) case final f?)
          _Extra(l.actionReplyList, PiumaIcon.reply, f),
      if (one(widget.onForwardAttachment) case final f?)
        _Extra(l.actionForwardAttachment, PiumaIcon.paperclip, f),
      if (one(widget.onRedirect) case final f?)
        _Extra(l.actionRedirect, PiumaIcon.arrowRight, f),
      if (one(widget.onEditAsNew) case final f?)
        _Extra(l.actionEditAsNew, PiumaIcon.pen, f),
    ];
    final late = <_Extra>[
      if (widget.onMute case final mute? when row.folder != MailFolder.drafts)
        _Extra(
          muted ? l.unmuteConversation : l.muteConversation,
          PiumaIcon.bell,
          () => mute(row, !muted, () {
            if (!mounted) return;
            final key = row.key;
            setState(() {
              if (_envelopes[key] case final e?) {
                _envelopes[key] = e.withMuted(!muted);
              }
            });
          }),
        ),
      if (one(widget.onViewSource) case final f?)
        _Extra(l.actionViewSource, PiumaIcon.document, f),
      if (one(widget.onSaveEml) case final f?)
        _Extra(l.actionSaveEml, PiumaIcon.download, f),
      if (widget.onTextSize case final f?)
        _Extra(l.textSize, PiumaIcon.sliders, f),
    ];
    final onWriteAgain = widget.onWriteAgain == null
        ? null
        : () async {
            final body = await widget.source.body(row).catchError((_) => '');
            widget.onWriteAgain!(row, body);
          };
    final onStopWaiting = widget.onStopWaiting == null
        ? null
        : () => widget.onStopWaiting!(row);
    final onRemind = widget.onRemind == null
        ? null
        : (Rect? at) => widget.onRemind!(row, at);
    final remindLabel = remindChipLabel(
      row.remindAt,
      widget.now(),
      AppLocalizations.of(context),
      Localizations.localeOf(context).toLanguageTag(),
    );
    void onPrint() => _print(row);
    final onReportSpam = widget.onReportSpam == null
        ? null
        : () => widget.onReportSpam!(row);
    final onNotSpam = widget.onNotSpam == null
        ? null
        : () => widget.onNotSpam!(row);
    final onSide = widget.onSide == null ? null : () => widget.onSide!(row);
    final onUnsubscribe = widget.onUnsubscribe == null || !_leavable
        ? null
        : () => widget.onUnsubscribe!(row);
    final sideLabel = onSide == null
        ? ''
        : widget.source.byPerson(row)
        ? AppLocalizations.of(context).moveToNotifications
        : AppLocalizations.of(context).moveToPeople;
    final page = Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (phone)
          _PhoneBar(
            menu: widget.moreMenu,
            onBack: widget.onBack,
            onArchive: onArchive,
            onDelete: onDelete,
            onReply: onReply,
            onReplyAll: onReplyAll,
            onForward: onForward,
            early: early,
            late: late,
            onMove: onMove == null ? null : () => onMove(null),
            onLabel: widget.onLabel == null || row.folder == MailFolder.drafts
                ? null
                : () => widget.onLabel!(row, null),
            onSnooze: onSnooze == null ? null : () => onSnooze(null),
            onWake: onWake,
            onWriteAgain: onWriteAgain,
            onStopWaiting: onStopWaiting,
            onRemind: onRemind == null ? null : () => onRemind(null),
            remindLabel: remindLabel,
            backLabel: widget.backLabel,
            onUnsubscribe: onUnsubscribe,
            onPrint: onPrint,
            onReportSpam: onReportSpam,
            onNotSpam: onNotSpam,
            onSide: onSide,
            sideLabel: sideLabel,
            onStar: onStar,
            starred: row.starred,
            onCopy: onCopy == null ? null : () => onCopy(null),
          )
        else if (tablet && widget.onBack != null)
          _PanelTop(onClose: widget.onBack!)
        else if (!tablet)
          _Toolbar(
            onBack: widget.onBack,
            backLabel: widget.backLabel,
            onArchive: onArchive,
            onDelete: onDelete,
            onReply: onReply,
            onReplyAll: onReplyAll,
            onForward: onForward,
            early: early,
            late: late,
            onMove: onMove,
            onSnooze: onSnooze,
            onWake: onWake,
            onWriteAgain: onWriteAgain,
            onStopWaiting: onStopWaiting,
            onRemind: onRemind,
            remindLabel: remindLabel,
            remindOn: row.remindAt != null,
            onPrint: onPrint,
            printKeys: _apple ? '⌘P' : 'Ctrl+P',
            onSeen: _seen(row),
            unread: !(_seenNow ?? row.seen),
            seenKeys: _apple ? '⇧⌘U' : 'Ctrl Shift U',
            onLabel: widget.onLabel == null || row.folder == MailFolder.drafts
                ? null
                : (at) => widget.onLabel!(row, at),
            onOriginal: _original(row),
            onReportSpam: onReportSpam,
            onNotSpam: onNotSpam,
            onSide: onSide,
            sideLabel: sideLabel,
            onUnsubscribe: onUnsubscribe,
            onStar: onStar,
            starred: row.starred,
            onCopy: onCopy,
          ),
        Expanded(
          // The real address of the link under the pointer, at the foot.
          child: LinkTarget(
            child: LayoutBuilder(
              builder: (context, constraints) {
                final wide = !phone && !tablet && constraints.maxWidth >= 1300;
                return _zoomed(
                  context,
                  SingleChildScrollView(
                    key: ValueKey(row.key),
                    child: Align(
                      alignment: wide
                          ? Alignment.topCenter
                          : AlignmentDirectional.topStart,
                      child: ConstrainedBox(
                        constraints: BoxConstraints(
                          maxWidth: wide
                              ? 920
                              : tablet
                              ? 680
                              : 780,
                        ),
                        child: Padding(
                          padding: phone
                              ? const EdgeInsets.fromLTRB(20, 4, 20, 24)
                              // Room under the text for the floating bar; in the
                              // upright panel, the panel's own margins.
                              : tablet && widget.onBack != null
                              ? const EdgeInsets.fromLTRB(32, 18, 32, 110)
                              : tablet
                              ? const EdgeInsets.fromLTRB(48, 36, 48, 120)
                              : const EdgeInsets.fromLTRB(48, 32, 48, 28),
                          child: PiumaEnter(
                            child: Column(
                              crossAxisAlignment: CrossAxisAlignment.start,
                              children: [
                                SelectableText(
                                  // Shown cleaned; replies keep the raw subject.
                                  safeBidi(
                                    _subject ??
                                        (row.subject.isEmpty
                                            ? l.noSubject
                                            : row.subject),
                                  ),
                                  style: TextStyle(
                                    fontSize: phone ? 26 : 30,
                                    height: 1.15,
                                    fontWeight: FontWeight.w600,
                                    letterSpacing: phone ? -0.65 : -0.9,
                                    color: c.fg,
                                  ),
                                ),
                                // The email's labels and "+ Label", as on
                                // `LabelsToApprove`; the phone has Label… in More.
                                if (!phone && row.folder != MailFolder.drafts)
                                  Padding(
                                    padding: const EdgeInsets.only(top: 14),
                                    child: ReaderLabels(
                                      source: widget.source,
                                      row: row,
                                    ),
                                  ),
                                if (_thread case final thread?)
                                  FutureBuilder<List<MailRow>>(
                                    future: thread,
                                    builder: (context, snap) {
                                      if (snap.hasError) {
                                        return _single(row, account, locale);
                                      }
                                      // Read again as mail comes: the one shown
                                      // stays until the new one is here.
                                      final messages =
                                          snap.data ??
                                          (_threadShown?.$1 == row.key
                                              ? _threadShown!.$2
                                              : null);
                                      if (messages == null) {
                                        return const SizedBox.shrink();
                                      }
                                      _threadShown = (row.key, messages);
                                      return _conversation(
                                        messages,
                                        account,
                                        locale,
                                      );
                                    },
                                  )
                                else
                                  _single(row, account, locale),
                                if (!phone && !tablet && _replies(row))
                                  Padding(
                                    padding: const EdgeInsets.only(top: 28),
                                    child: _QuickReply(
                                      key: ValueKey(row.key),
                                      controller: _replyText,
                                      to: _firstName(row),
                                      from: widget.replyFrom?.call(row),
                                      machine: widget.source.noReplySender(row),
                                      onSend: (text) => _quickReply(row, text),
                                      onExpand: _replyAll && onReplyAll != null
                                          ? onReplyAll
                                          : onReply,
                                      others: onReplyAll == null
                                          ? 0
                                          : envelope?.others ?? 0,
                                      all: _replyAll,
                                      onAll: () => setState(
                                        () => _replyAll = !_replyAll,
                                      ),
                                    ),
                                  ),
                              ],
                            ),
                          ),
                        ),
                      ),
                    ),
                  ),
                );
              },
            ),
          ),
        ),
        if (phone && _replies(row))
          _QuickReply(
            key: ValueKey(row.key),
            controller: _replyText,
            phone: true,
            to: _firstName(row),
            from: widget.replyFrom?.call(row),
            machine: widget.source.noReplySender(row),
            onSend: (text) => _quickReply(row, text),
            onExpand: _replyAll && onReplyAll != null ? onReplyAll : onReply,
            others: onReplyAll == null ? 0 : envelope?.others ?? 0,
            all: _replyAll,
            onAll: () => setState(() => _replyAll = !_replyAll),
          ),
      ],
    );
    if (!tablet) return page;
    return Stack(
      children: [
        Positioned.fill(child: page),
        Positioned(
          left: 16,
          right: 16,
          bottom: 22,
          child: Center(
            child: _TabletBar(
              onReply: onReply,
              onReplyAll: onReplyAll,
              early: early,
              late: late,
              onArchive: onArchive,
              onSnooze: onSnooze == null ? null : () => onSnooze(null),
              onWake: onWake,
              onWriteAgain: onWriteAgain,
              onStopWaiting: onStopWaiting,
              onRemind: onRemind == null ? null : () => onRemind(null),
              remindLabel: remindLabel,
              onForward: onForward,
              onMove: onMove == null ? null : () => onMove(null),
              onLabel: widget.onLabel == null || row.folder == MailFolder.drafts
                  ? null
                  : () => widget.onLabel!(row, null),
              onPrint: onPrint,
              onReportSpam: onReportSpam,
              onNotSpam: onNotSpam,
              onSide: onSide,
              sideLabel: sideLabel,
              onUnsubscribe: onUnsubscribe,
              onDelete: onDelete,
              onStar: onStar,
              starred: row.starred,
              onCopy: onCopy == null ? null : () => onCopy(null),
            ),
          ),
        ),
      ],
    );
  }

  /// Whether [row] has the reply box: not your own sent mail.
  bool _replies(MailRow row) =>
      widget.onQuickReply != null && row.folder != MailFolder.sent;

  String _firstName(MailRow row) =>
      row.fromName.isNotEmpty ? row.fromName.split(' ').first : row.fromEmail;

  Future<void> _quickReply(MailRow row, String text) async {
    final envelope = _envelopes[row.key];
    final all = _replyAll && (envelope?.others ?? 0) > 0;
    final body = await widget.source.body(row).catchError((_) => '');
    widget.onQuickReply!(row, body, text, all, envelope);
  }

  /// The message at the text size Ctrl/⌘ + and − set, on top of the
  /// system's.
  Widget _zoomed(BuildContext context, Widget child) {
    if (widget.zoom == 1) return child;
    final system = MediaQuery.textScalerOf(context).scale(100) / 100;
    return MediaQuery(
      data: MediaQuery.of(context)
          .copyWith(textScaler: TextScaler.linear(system * widget.zoom)),
      child: child,
    );
  }

  void _translated(MailRow row, Readable? t) {
    if (t == null) {
      _translations.remove(row.key);
    } else {
      _translations[row.key] = t;
    }
  }

  /// Opens the card of [row]'s sender; none for your own messages.
  ValueChanged<Rect>? _onSender(MailRow row) {
    final open = widget.onSender;
    if (open == null || _mine(row)) return null;
    return (anchor) => open(row, anchor);
  }

  /// Messages whose sender isn't who they say.
  final _warned = <Object>{};

  void _warn(MailRow row) {
    if (_warned.add(row.key)) setState(() {});
  }

  /// Report spam for [row], for its warning band.
  VoidCallback? _reportSpam(MailRow row) {
    final spam = widget.onReportSpam;
    return spam == null ? null : () => spam(row);
  }

  /// Avatar and gap before a message's text, as the sender line has it.
  double get _indent => widget.phone ? 52 : 54;

  Widget _single(MailRow row, MailAccount? account, String locale) {
    final l = AppLocalizations.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        SizedBox(height: widget.phone ? 18 : 22),
        _SenderLine(
          row: row,
          account: account,
          when: _when(l, row, widget.now(), locale),
          envelope: _envelope(row),
          line: (who) => _when(l, row, widget.now(), locale, who: who),
          avatar: widget.phone ? 40 : 42,
          email: !widget.phone,
          // A sender who isn't who they say shows the address on the
          // phone too, in place of when.
          address: widget.phone && _warned.contains(row.key),
          onSender: _onSender(row),
        ),
        if (_brief case final b?) ...[
          if (widget.phone)
            _Pill(
              label: l.threadSummary,
              on: _briefShown,
              onTap: () => setState(() => _briefShown = !_briefShown),
            ),
          if (!widget.phone || _briefShown)
            Padding(
              padding: const EdgeInsets.only(top: PiumaSpace.s16),
              child: InShort(brief: b),
            ),
        ],
        MessageView(
          key: ValueKey(row.key),
          source: widget.source,
          row: row,
          images: _images,
          chipIndent: _indent,
          now: widget.now,
          onSubject: (s) => setState(() => _subject = s),
          onTranslation: (t) => _translated(row, t),
          onLayout: (show) => _layout(row.key, show),
          onReportSpam: _reportSpam(row),
          onWarned: () => _warn(row),
        ),
      ],
    );
  }

  Widget _conversation(
    List<MailRow> messages,
    MailAccount? account,
    String locale,
  ) {
    final c = PiumaTheme.of(context);
    final l = AppLocalizations.of(context);
    final phone = widget.phone;
    final files = messages.fold(0, (n, m) => n + m.files);
    final entries = _plan(messages);
    final children = <Widget>[];
    for (final e in entries) {
      if (children.isNotEmpty && e is! _NewDivider) {
        children.add(Container(height: 1, color: c.line));
      }
      // Keyed, so a message keeps its drawn text when the ones above
      // change (the "new" line goes once the conversation is read).
      children.add(
        KeyedSubtree(
          key: switch (e) {
            _NewDivider() => const ValueKey('new'),
            _Folded() => const ValueKey('folded'),
            _Shown(:final row) => ValueKey(row.key),
          },
          child: switch (e) {
            _NewDivider(:final count) => _NewLine(l.newMessages(count)),
            _Folded(:final rows) => _FoldedMessages(
              rows: rows,
              mine: {
                for (final r in rows)
                  if (_mine(r)) r.sender,
              },
              label: l.readMessages(rows.length),
              onTap: () => setState(() => _showAll = true),
            ),
            _Shown(:final row, :final open) =>
              open
                  ? _OpenMessage(
                      row: row,
                      indent: widget.phone ? 0 : 54,
                      avatar: widget.phone ? 40 : 42,
                      name: _name(row, l),
                      when: _when(l, row, widget.now(), locale),
                      envelope: _envelope(row),
                      line: (who) =>
                          _when(l, row, widget.now(), locale, who: who),
                      onSender: _onSender(row),
                      warned: _warned.contains(row.key),
                      onToggle: row == messages.last
                          ? null
                          : () => setState(() => _opened[row.key] = false),
                      child: MessageView(
                        key: ValueKey(row.key),
                        source: widget.source,
                        row: row,
                        images: _images,
                        hideQuotes: true,
                        now: widget.now,
                        onSubject: (s) => setState(() => _subject = s),
                        onTranslation: (t) => _translated(row, t),
                        onLayout: (show) => _layout(row.key, show),
                        onReportSpam: _reportSpam(row),
                        onWarned: () => _warn(row),
                      ),
                    )
                  : _ClosedMessage(
                      row: row,
                      name: _name(row, l),
                      time: _shortWhen(l, row.receivedAt, locale),
                      avatar: widget.phone ? 40 : 42,
                      onTap: () => setState(() => _opened[row.key] = true),
                    ),
          },
        ),
      );
    }
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        const SizedBox(height: 10),
        if (phone)
          // As in `FeatureThread`: who wrote, then Summary and the files.
          Row(
            children: [
              Expanded(
                child: Text(
                  l.conversationSummary(
                    messages.length,
                    bidiArg(context, _people(messages, l)),
                  ),
                  style: TextStyle(fontSize: 13, color: c.muted),
                ),
              ),
              if (_brief != null) ...[
                const SizedBox(width: 8),
                _Pill(
                  label: l.threadSummary,
                  on: _briefShown,
                  onTap: () => setState(() => _briefShown = !_briefShown),
                ),
              ],
              if (files > 0) ...[
                const SizedBox(width: 8),
                _Pill(
                  label: l.rowAttachments(files),
                  onTap: () => setState(() {
                    _showAll = true;
                    for (final m in messages.where((m) => m.files > 0)) {
                      _opened[m.key] = true;
                    }
                  }),
                ),
              ],
            ],
          )
        else
          Row(
            children: [
              Expanded(
                child: Text(
                  l.conversationSummary(
                    messages.length,
                    bidiArg(context, _people(messages, l)),
                  ),
                  style: TextStyle(fontSize: 13, color: c.muted),
                ),
              ),
              if (account != null) _AccountChip(account),
            ],
          ),
        if (_brief case final b? when !phone || _briefShown)
          Padding(
            padding: const EdgeInsets.only(top: 16),
            child: InShort(brief: b),
          ),
        const SizedBox(height: 18),
        Container(height: 1, color: c.line),
        ...children,
      ],
    );
  }

  /// "to you · today at 09:42" and friends; sent mail names who it went
  /// to, and so does [who] once the recipients are known ("you, Carla and
  /// 2 others").
  static String _when(
    AppLocalizations l,
    MailRow row,
    DateTime now,
    String locale, {
    String? who,
  }) {
    final t = row.receivedAt;
    final time = DateFormat.Hm(locale).format(t);
    final date = DateFormat.yMMMEd(locale).format(t);
    final days = civilDaysBetween(t, now);
    final people =
        who ??
        (row.folder == MailFolder.sent && row.to.isNotEmpty ? row.to : null);
    if (people != null) {
      if (days == 0) return l.toPeopleToday(people, time);
      if (days == 1) return l.toPeopleYesterday(people, time);
      return l.toPeopleOn(people, date, time);
    }
    if (days == 0) return l.toYouToday(time);
    if (days == 1) return l.toYouYesterday(time);
    return l.toYouOn(date, time);
  }
}
