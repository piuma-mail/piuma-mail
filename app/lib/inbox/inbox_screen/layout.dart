part of '../inbox_screen.dart';

// The extension is part of the state it calls `setState` on.
// ignore_for_file: invalid_use_of_protected_member

/// Narrower than this, the app takes the phone layout.
const double phoneWidth = 600;

/// Narrower than this, the desktop sidebar becomes a rail of icons.
const double railBelow = 1100;

/// Narrower than this, a message or compose covers the list instead of
/// sitting beside it.
const double stackBelow = 900;

/// Whether a window of [size] takes the phone layout: a narrow one, or a
/// phone on its side, whose short side is a phone's (too low for the
/// sidebar). The one place that decides: everything that opens in one
/// layout or the other asks here.
bool phoneLayout(Size size) =>
    size.width < phoneWidth || (touchDevice && size.shortestSide < phoneWidth);

/// What the phone and the desktop layouts share.
extension _InboxLayout on _InboxScreenState {
  void _toast(
    String text, {
    String? action,
    VoidCallback? onAction,
    Duration? duration,
  }) {
    final phone = phoneLayout(MediaQuery.sizeOf(context));
    final messenger = ScaffoldMessenger.of(context)..clearSnackBars();
    final shown = messenger.showSnackBar(
      SnackBar(
        content: Text(text),
        behavior: SnackBarBehavior.floating,
        width: phone ? null : 360,
        // Above the quick reply bar while a message is open.
        margin: phone
            ? EdgeInsets.fromLTRB(16, 0, 16, _selected == null ? 34 : 82)
            : null,
        // One with an action stays longer, so there is time to reach it.
        duration:
            duration ??
            (action == null ? PiumaMotion.toast : PiumaMotion.toastAction),
        // A toast with an action would stay until replaced; Undo is
        // only true for its window.
        persist: false,
        action: action == null
            ? null
            : SnackBarAction(label: action, onPressed: onAction!),
      ),
    );
    // On the phone the compose button steps up out of its way.
    final id = Object();
    _toastId = id;
    setState(() => _toastUp = true);
    shown.closed.then((_) {
      if (mounted && _toastId == id) setState(() => _toastUp = false);
    });
  }

  Widget _screen(BuildContext context) {
    // A message asked for while another was being written.
    if (_composing == null && _arrived.isNotEmpty && !_drainingArrived) {
      WidgetsBinding.instance.addPostFrameCallback((_) => _drainArrived());
    }
    return CallbackShortcuts(
      bindings: {
        const SingleActivator(LogicalKeyboardKey.keyK, meta: true):
            _openPalette,
        const SingleActivator(LogicalKeyboardKey.keyK, control: true):
            _openPalette,
        const SingleActivator(LogicalKeyboardKey.comma, meta: true):
            _openSettings,
        const SingleActivator(LogicalKeyboardKey.comma, control: true):
            _openSettings,
        const SingleActivator(LogicalKeyboardKey.keyA, meta: true): _pickAll,
        const SingleActivator(LogicalKeyboardKey.keyA, control: true): _pickAll,
        const SingleActivator(LogicalKeyboardKey.escape): _closeStacked,
        ..._zoomKeys,
      },
      child: Focus(
        autofocus: true,
        onKeyEvent: _pickedKeys,
        child: PictureScope(
          pictures: widget.source.pictures,
          child: LabelScope(
            labels: _labels,
            child: _dropFiles(_layout(context)),
          ),
        ),
      ),
    );
  }

  Widget _layout(BuildContext context) => LayoutBuilder(
    builder: (context, box) {
      if (box.maxWidth < phoneWidth ||
          phoneLayout(MediaQuery.sizeOf(context))) {
        return _phone(context);
      }
      final tablet = touchDevice;
      _tablet = tablet && box.maxWidth > box.maxHeight;
      _tabletTall = tablet && !_tablet;
      return _desktop(context, box.maxWidth);
    },
  );

  /// Back from a message that covers the list in a narrow window.
  void _closeStacked() {
    if (!_stacked || _composing != null || _searching || !_readerUp) return;
    setState(() => _readerUp = false);
  }

  /// "Away message on for Work until Sun 2 Nov", at the top of the inbox:
  /// every account's in the unified inbox, one account's in its own.
  List<Widget> _awayTop(EdgeInsets padding) {
    if (_folder != MailFolder.inbox || _mailbox != null) return const [];
    return [
      for (final line in _awayLines)
        if (_account == null || _account == line.accountId)
          if (_accountOf(line.accountId) case final a?)
            Padding(
              key: ValueKey(('away', a.id)),
              padding: padding,
              child: PiumaEnter(
                child: AwayLineView(
                  account: a,
                  end: line.end,
                  onTurnOff: () => _turnOffAway(a.id),
                ),
              ),
            ),
    ];
  }

  Future<void> _turnOffAway(int accountId) async {
    setState(() {
      _awayLines = [
        for (final l in _awayLines)
          if (l.accountId != accountId) l,
      ];
    });
    try {
      await widget.source.turnOffAwayMessage(accountId);
    } catch (_) {
      // Still on: the line comes back with the next count.
    }
    _refreshUnread();
  }

  /// Newsletters, the Vault or Attachments fill the pane, not a list.
  bool get _boardShown =>
      (_folder == MailFolder.newsletters &&
          _mailbox == null &&
          _composing == null) ||
      _folder == MailFolder.vault ||
      _folder == MailFolder.attachments;

  /// `TabletPortrait`: the accounts' dots and Compose beside the title.
  Widget _tallActions() => TabletTitleActions(
    accounts: widget.source.accounts,
    account: _account,
    onAccounts: _openAccounts,
    onCompose: _openCompose,
  );

  /// `TabletPortrait`: the sections as pills under the search field.
  Widget _tallSections() => TabletSections(
    folder: _mailbox == null ? _folder : null,
    newsletters: _letters.$1 > 0 ? _letters.$2 : 0,
    vault: _hasVault ? VaultView(_vaultCards, widget.now()).waiting : 0,
    snoozed: _snoozed,
    onFolder: _showFolder,
  );
}
