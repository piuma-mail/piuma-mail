part of '../inbox_screen.dart';

/// The desktop layout of the `Main` mockup: sidebar, inbox, reading pane.
class InboxScreen extends StatefulWidget {
  const InboxScreen({
    super.key,
    required this.source,
    required this.onAddAccount,
    this.now = DateTime.now,
    this.initialSelection,
    this.onOpenWindow,
    this.replies,
    this.arrivals,
  });

  final MailSource source;
  final VoidCallback onAddAccount;

  /// What other apps and the system ask for (`mailto:` links, email
  /// files, shares, files dropped on the window); null in tests that
  /// don't need it.
  final Arrivals? arrivals;
  final DateTime Function() now;

  /// Opens this row at start (used by screenshots).
  final MailRow? initialSelection;

  /// Opens a message in a window of its own (⌘↵ in search), on the
  /// desktop.
  final ValueChanged<MailRow>? onOpenWindow;

  /// Replies asked for from a message's own window: compose is here.
  final Stream<MailRow>? replies;

  @override
  State<InboxScreen> createState() => _InboxScreenState();
}

class _InboxScreenState extends State<InboxScreen> {
  late MailRow? _selected = widget.initialSelection;
  MailFolder _folder = MailFolder.inbox;

  /// The one account whose mail the lists show; every account's when null.
  int? _account;

  /// One of [_account]'s own folders, shown in place of [_folder].
  String? _mailbox;

  /// Each account's own folders, for the sidebar and Move to.
  Map<int, List<AccountFolder>> _ownFolders = const {};

  /// Every label, for the pills, the sidebar and the picker.
  List<MailLabel> _labels = const [];

  /// Saved searches, for the sidebar.
  List<SavedSearch> _saved = const [];

  /// The label whose mail [MailFolder.label] shows, by keyword.
  String? _labelKeyword;

  MailLabel? get _shownLabel =>
      _labels.where((l) => l.keyword == _labelKeyword).firstOrNull;

  /// What the lists are given as their mailbox: the label's keyword in
  /// [MailFolder.label].
  String? get _listMailbox =>
      _folder == MailFolder.label ? _labelKeyword : _mailbox;

  /// How many accounts the shown label's emails come from.
  int _labelAccounts = 0;

  /// The phone reader's More menu.
  final _more = MenuController();

  /// Accounts whose "can't connect" card was put off with Later.
  final _later = <int>{};

  /// The first account that can't sign in and wasn't put off.
  MailAccount? _failedAccount(SyncStatus s) {
    for (final id in s.failed) {
      if (!_later.contains(id)) return _accountOf(id);
    }
    return null;
  }

  /// In a narrow desktop window the open message covers the list; this is
  /// whether it does now. Set by a click, cleared by Back.
  bool _readerUp = false;

  /// The window is narrow enough for one pane at a time.
  bool _stacked = false;

  /// A tablet held sideways: the `Tablet` layout.
  bool _tablet = false;

  /// A tablet held upright: `TabletPortrait`, with the message in a
  /// panel over the list.
  bool _tabletTall = false;
  int _unread = 0;

  /// How many drafts there are, for the sidebar.
  int _drafts = 0;

  /// How many conversations are snoozed, for the sidebar.
  int _snoozed = 0;

  /// Starred emails, for the sidebar's Starred.
  int _starred = 0;

  /// How many sent emails are in Waiting, and how many have waited 3
  /// days or more: the sidebar's count and the phone's line.
  ({int all, int long}) _waiting = (all: 0, long: 0);

  /// Away messages answering now, by account.
  List<AwayLine> _awayLines = const [];

  /// Newsletters: how many, how many unread, and the minutes those take.
  (int, int, int) _letters = (0, 0, 0);

  /// The Vault's cards, for its sidebar count and phone tile.
  List<VaultCard> _vaultCards = const [];

  /// The Vault category open over Now, on the phone.
  VaultCategory? _vaultPage;

  bool get _hasVault => _vaultCards.isNotEmpty;

  /// Every file received, for the Attachments count and phone tile.
  List<AttachedFile> _files = const [];
  StreamSubscription<void>? _changes;
  StreamSubscription<List<MailNotice>>? _notices;
  StreamSubscription<int>? _dropped;
  StreamSubscription<MailRow>? _replies;

  /// How many devices share the sync space; null while sync is off.
  late int? _synced = _syncedDevices();

  int? _syncedDevices() {
    try {
      final s = widget.source.syncState();
      return s.on ? s.devices.length : null;
    } catch (_) {
      return null;
    }
  }

  void _refreshSync() {
    final n = _syncedDevices();
    if (mounted && n != _synced) setState(() => _synced = n);
  }

  bool _notifierStarted = false;

  /// The open compose pane's starting point, or null when reading.
  Draft? _composing;
  String? _composeError;
  bool _composeUnsaved = false;

  /// Bumped so a reopened pane starts from its new draft, and so what a
  /// pane closed since still has to say doesn't close the one open now.
  int _composeRound = 0;

  /// The open pane's, one per round: it carries what is being written, with
  /// the selection, the files and the save to come, wherever the layouts
  /// put compose as the window is resized or the tablet turned.
  GlobalKey _composeKey = GlobalKey();

  /// Bumped by each message asked for that takes a while to open (a draft,
  /// a reply): only the last one asked for opens.
  int _composeAsked = 0;

  /// The search panel is open over the inbox.
  bool _searching = false;

  /// Keeps the phone's search, what is typed and found, while a message
  /// opened from it is read over it.
  GlobalKey _searchKey = GlobalKey();

  /// What search starts with when the palette opens it.
  String _searchQuery = '';

  /// The ⌘K palette is open over the inbox (desktop).
  bool _palette = false;

  /// The last run crashed: offer once to report it.
  late bool _crashed = widget.source.crashWaiting;

  /// Shake to report, while it is on and the app is in front.
  late final ShakeWatch _shake;

  /// What the attachments board starts filtered by, from the palette.
  String _filesQuery = '';

  /// Archive, Delete and Move waiting out the Undo window, one entry per
  /// action, with what tells the servers. For a conversation, every
  /// message of it in the list goes together.
  final _pendingActions =
      <Object, (Timer, List<MailRow>, Future<void> Function(List<MailRow>))>{};

  /// Rows picked to act on several at once, in the order they were picked.
  final _picked = <Object, MailRow>{};

  /// How many rows the open list has.
  int _total = 0;

  final _list = GlobalKey<MessageListState>();

  /// Counts the times Select all was asked for or taken back.
  int _pickRound = 0;

  /// For the compose pane.
  List<MailSignature> _signatures = const [];

  /// Groups and every account's aliases, for From.
  List<MailGroup> _groups = const [];

  /// Settings › Writing › Replies: where a reply is written, and what it
  /// quotes.
  ComposeSettings _composeSettings = const ComposeSettings();
  Map<int, List<String>> _aliases = const {};

  /// The group, or one address of it, whose mail the inbox shows in place
  /// of every account's (`GroupsSidebar`, `GroupsPhone`).
  GroupScope? _group;

  /// What is unread in each group and its addresses, by group id.
  Map<int, GroupUnread> _groupUnread = const {};

  /// The groups with their own Inbox.
  List<MailGroup> get _separate => [
    for (final g in _groups)
      if (g.separateInbox && g.addresses.isNotEmpty) g,
  ];

  MailGroup? _groupOf(GroupScope? scope) =>
      _groups.where((g) => g.id == scope?.group).firstOrNull;

  /// The inbox's group, while the inbox shows.
  GroupScope? get _listGroup =>
      _folder == MailFolder.inbox && _mailbox == null ? _group : null;

  @override
  void initState() {
    super.initState();
    _stopArrivals = widget.arrivals?.listen(_arrive);
    _refreshUnread();
    _loadSignatures();
    _shake = ShakeWatch(
      enabled: widget.source.shakeToReport,
      onShake: () => _report(ReportKind.problem),
    );
    _changes = widget.source.changes.listen((_) {
      _accountsChanged();
      _refreshUnread();
      _refreshSync();
    });
    _notices = widget.source.notices.listen(_notify);
    _dropped = widget.source.changesDropped.listen(_changesDropped);
    _replies = widget.replies?.listen((row) async {
      final body = await widget.source.body(row).catchError((_) => '');
      if (mounted) _reply(row, body);
    });
    widget.source.status.addListener(_signInNotice);
    widget.source.pairAsks.addListener(_pairAsk);
    widget.source.features.addListener(_refreshUnread);
    // The Vault's notices come with the day, not with new mail.
    _reminders = Timer.periodic(const Duration(minutes: 10), (_) => _remind());
    WidgetsBinding.instance.addPostFrameCallback((_) => _remind());
    WidgetsBinding.instance.addPostFrameCallback((_) => _updated());
  }

  Timer? _reminders;

  /// An account removed in Settings takes its mail out of view.
  void _accountsChanged() {
    final ids = {for (final a in widget.source.accounts) a.id};
    final gone =
        (_account != null && !ids.contains(_account)) ||
        (_selected != null && !ids.contains(_selected!.accountId));
    if (!gone || !mounted) return;
    setState(() {
      if (!ids.contains(_account)) {
        _account = null;
        _mailbox = null;
      }
      if (_selected != null && !ids.contains(_selected!.accountId)) {
        _selected = null;
      }
    });
  }

  /// Pairing requests already shown, so each asks once.
  final _asked = <String>{};

  /// A new device asks to be linked: "New phone wants to connect".
  void _pairAsk() {
    final ask = widget.source.pairAsks.value
        .where((a) => !_asked.contains(a.id))
        .firstOrNull;
    if (ask == null || !mounted) return;
    _asked.add(ask.id);
    // Away from the app, the system tells; the sheet waits inside.
    final away = switch (WidgetsBinding.instance.lifecycleState) {
      AppLifecycleState.inactive ||
      AppLifecycleState.hidden ||
      AppLifecycleState.paused => true,
      _ => false,
    };
    if (away) {
      final l = AppLocalizations.of(context);
      notifier.show(
        SystemNotice(
          id: Object.hash('pair', ask.id) & 0x7fffffff,
          title: l.syncAskTitle(ask.kind.name),
          subject: safeBidi(ask.name),
          preview: l.syncAskCode(ask.kind.name),
          payload: 'pair',
        ),
      );
    }
    showPairAsk(
      context,
      source: widget.source,
      ask: ask,
      phone: phoneLayout(MediaQuery.sizeOf(context)),
      now: widget.now,
    );
  }

  /// Accounts already told they can't sign in, until they can again.
  final _signInTold = <int>{};

  /// "Tell me when it can't sign in": one notice the first time an
  /// account's password is refused. A click opens its details.
  Future<void> _signInNotice() async {
    // Android's background service gives it, even with the app closed.
    if (widget.source.nativeNotices) return;
    final failed = widget.source.status.value.failed.toSet();
    _signInTold.retainAll(failed);
    for (final id in failed.difference(_signInTold)) {
      _signInTold.add(id);
      final account = widget.source.accounts
          .where((a) => a.id == id)
          .firstOrNull;
      if (account == null || !await widget.source.signInAlert(id)) continue;
      if (!mounted) return;
      final l = AppLocalizations.of(context);
      notifier.show(
        SystemNotice(
          id: Object.hash('sign-in', id) & 0x7fffffff,
          title: l.noticeSignInTitle(bidiArg(context, account.name)),
          subject: widget.source.accountHealth(id).certificate
              ? l.accountCertificateRefused
              : l.accountPasswordRefused,
          preview: '',
          payload: 'account\n$id',
          silent: false,
        ),
      );
    }
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    _applyShell();
    if (_notifierStarted) return;
    _notifierStarted = true;
    final l = AppLocalizations.of(context);
    notifier.init(
      _openNotice,
      openLabel: l.noticeOpen,
      channelLabel: l.noticeChannel,
      buttons: NoticeButtons(
        reply: l.actionReply,
        archive: l.archive,
        snooze: l.actionSnooze,
        delete: l.actionDelete,
        markRead: l.markRead,
        send: l.actionSend,
        replyHint: l.noticeReplyHint,
        onAction: _noticeAction,
      ),
    );
    AndroidBackground.listen(_openNotice);
    WidgetsBinding.instance.addPostFrameCallback((_) => _askBackground());
  }

  @override
  void dispose() {
    _shake.dispose();
    _stopArrivals?.call();
    _changes?.cancel();
    _notices?.cancel();
    _dropped?.cancel();
    _replies?.cancel();
    _reminders?.cancel();
    widget.source.status.removeListener(_signInNotice);
    widget.source.pairAsks.removeListener(_pairAsk);
    widget.source.features.removeListener(_refreshUnread);
    // A message in its Undo window is in the outbox, on disk: it goes
    // without this screen (see _send).
    for (final (timer, rows, run) in _pendingActions.values) {
      timer.cancel();
      run(rows).ignore();
    }
    super.dispose();
  }

  VoidCallback? _stopArrivals;

  /// Messages asked for while another was being written, from outside or
  /// here (a send that failed, a draft slow to open): each opens when the
  /// one before is closed, so nothing written is replaced.
  final _arrived = <FutureOr<void> Function()>[];

  /// [_drainArrived] is opening one, which may take a while.
  bool _drainingArrived = false;

  bool _shellSet = false;

  Object? _toastId;
  bool _toastUp = false;

  /// The open email's text size, from Ctrl/⌘ + and − (and 0 for the
  /// size the app sets) and from Text size in More, on the phone too;
  /// kept while the app runs.
  double _zoom = 1;

  /// What the inbox's first chips keep: People unless All or
  /// Notifications is picked, and with [_onlyUnread] only unread mail.
  InboxTab _tab = InboxTab.people;
  bool _onlyUnread = false;
  TabCounts _tabs = const TabCounts();

  /// One count at a time, as the message list reads: changes that come
  /// meanwhile fold into one more after it.
  bool _counting = false, _countAgain = false;

  Future<void> _refreshUnread() async {
    if (_counting) {
      _countAgain = true;
      return;
    }
    _counting = true;
    try {
      await _countUnread();
    } finally {
      _counting = false;
      if (_countAgain && mounted) {
        _countAgain = false;
        _refreshUnread();
      }
    }
  }

  @override
  Widget build(BuildContext context) => ReportScreen(
    name: 'Inbox',
    child: Builder(builder: _screen),
  );
}
