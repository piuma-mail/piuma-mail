part of '../inbox_screen.dart';

// The extension is part of the state it calls `setState` on.
// ignore_for_file: invalid_use_of_protected_member

/// The open and the picked rows, the keys that act on them and the text
/// size.
extension _InboxSelection on _InboxScreenState {
  /// A row opened by a click or a key: it is read now.
  void _open(MailRow row) {
    if (row.folder == MailFolder.drafts) {
      _openDraft(row);
      return;
    }
    setState(() {
      // Read from now on: More offers Mark as unread.
      _selected = row.withSeen(true);
      _readerUp = true;
    });
    _markSeen([row], true);
    // With a sender's face in front of them, once: the contacts' photos.
    unawaited(askContactPhotos(context, widget.source));
  }

  void _pick(List<MailRow> rows, bool on) => setState(() {
    for (final r in rows) {
      on ? _picked[r.key] = r : _picked.remove(r.key);
    }
  });

  /// Cmd/Ctrl+A, or the header checkbox: all of them, or none when all
  /// are already picked.
  Future<void> _pickAll() async {
    if (_total > 0 && _picked.length >= _total) {
      _unpickAll();
      return;
    }
    final (round, scope) = (++_pickRound, _listScope);
    final rows = await _list.currentState?.allRows();
    // Another folder or account meanwhile, or picked again: these rows
    // are not the ones on screen, and what is picked can be deleted.
    if (!mounted ||
        rows == null ||
        round != _pickRound ||
        scope != _listScope) {
      return;
    }
    setState(() => _picked.addAll({for (final r in rows) r.key: r}));
  }

  /// What the list shows: its rows are of this and nothing else.
  Object get _listScope => (
    widget.source,
    _folder,
    _account,
    _listMailbox,
    _listTab,
    _listUnread,
    _listGroup,
  );

  /// Lets go of every row, and of those Select all is still reading.
  void _unpickAll() {
    _pickRound++;
    if (_picked.isNotEmpty) setState(_picked.clear);
  }

  /// J and K, ↓ and ↑: the email after [row] in the list, or the one
  /// before, as a swipe does on the phone.
  void _step(MailRow row, int step) {
    final next = _list.currentState?.near(row, step);
    if (next != null) _open(next);
  }

  void _zoomBy(int step) => _zoomTo(textSizeStep(_zoom, step));

  /// [toast] says the new size; Text size shows it itself.
  void _zoomTo(double zoom, {bool toast = true}) {
    if (_selected == null || _zoom == zoom) return;
    setState(() => _zoom = zoom);
    if (toast) {
      _toast(AppLocalizations.of(context).zoomLevel((zoom * 100).round()));
    }
  }

  /// More's Text size: smaller, larger, actual size.
  void _textSize() => showTextSize(
    context,
    size: () => _zoom,
    onSize: (z) => _zoomTo(z, toast: false),
    phone: phoneLayout(MediaQuery.sizeOf(context)),
  );

  /// Ctrl + and − (⌘ on Apple), with or without Shift for "+", on the main
  /// keys and the keypad; Ctrl 0 for the size the app sets.
  Map<ShortcutActivator, VoidCallback> get _zoomKeys => {
    for (final apple in [true, false]) ...{
      for (final shift in [true, false]) ...{
        for (final key in [
          LogicalKeyboardKey.equal,
          LogicalKeyboardKey.add,
          LogicalKeyboardKey.numpadAdd,
        ])
          SingleActivator(
            key,
            meta: apple,
            control: !apple,
            shift: shift,
          ): () =>
              _zoomBy(1),
      },
      for (final key in [
        LogicalKeyboardKey.minus,
        LogicalKeyboardKey.numpadSubtract,
      ])
        SingleActivator(key, meta: apple, control: !apple): () => _zoomBy(-1),
      for (final key in [LogicalKeyboardKey.digit0, LogicalKeyboardKey.numpad0])
        SingleActivator(key, meta: apple, control: !apple): () => _zoomTo(1),
    },
  };

  /// Single keys, as listed in Settings › Shortcuts: C writes a new
  /// email; Delete, E, H, M and R work on the picked rows or the open message
  /// (R, A for Reply all and F for Forward, on the open message only);
  /// J and ↓ open the next email in the list, K and ↑ the one before;
  /// Shift+U and Esc on the picked rows.
  /// A text field keeps them for itself, and compose or search stops
  /// them.
  KeyEventResult _pickedKeys(FocusNode node, KeyEvent event) {
    // With the palette up, keys on its lines are not for the emails.
    if (event is! KeyDownEvent || _palette) return KeyEventResult.ignored;
    final focus = FocusManager.instance.primaryFocus?.context;
    if (focus != null &&
        (focus.widget is EditableText ||
            focus.findAncestorWidgetOfExactType<EditableText>() != null)) {
      return KeyEventResult.ignored;
    }
    final keys = HardwareKeyboard.instance;
    if (keys.isMetaPressed || keys.isControlPressed || keys.isAltPressed) {
      return KeyEventResult.ignored;
    }
    final open = _composing != null || _searching ? null : _selected;
    final rows = _picked.values.toList();
    final shift = keys.isShiftPressed;
    if (rows.isEmpty) {
      switch (event.logicalKey) {
        case LogicalKeyboardKey.keyC
            when !shift && _composing == null && !_searching:
          _openCompose();
        case LogicalKeyboardKey.delete || LogicalKeyboardKey.backspace
            when !shift && open != null:
          _act([open], MessageAction.delete);
        case LogicalKeyboardKey.keyE when !shift && open != null:
          if (_inArchive || open.folder == MailFolder.drafts) {
            return KeyEventResult.ignored;
          }
          _act([open], MessageAction.archive);
        case LogicalKeyboardKey.keyF when !shift && _canForward(open):
          _forward(open!);
        case LogicalKeyboardKey.keyH when !shift && _canSnooze(open):
          _snooze([open!]);
        case LogicalKeyboardKey.keyM when !shift && open != null:
          if (open.folder == MailFolder.drafts) return KeyEventResult.ignored;
          _move([open]);
        case LogicalKeyboardKey.keyL when !shift && open != null:
          if (open.folder == MailFolder.drafts) return KeyEventResult.ignored;
          _label([open]);
        case LogicalKeyboardKey.keyS when !shift && open != null:
          if (open.folder == MailFolder.drafts) return KeyEventResult.ignored;
          _star([open], !open.starred);
        case LogicalKeyboardKey.keyR when !shift && open != null && !_inSent:
          widget.source
              .body(open)
              .catchError((_) => '')
              .then((body) => mounted ? _reply(open, body) : null);
        case LogicalKeyboardKey.keyA when !shift && open != null && !_inSent:
          widget.source
              .body(open)
              .catchError((_) => '')
              .then((body) => mounted ? _replyAll(open, body) : null);
        case LogicalKeyboardKey.keyJ || LogicalKeyboardKey.arrowDown
            when !shift && open != null:
          _step(open, 1);
        case LogicalKeyboardKey.keyK || LogicalKeyboardKey.arrowUp
            when !shift && open != null:
          _step(open, -1);
        default:
          return KeyEventResult.ignored;
      }
      return KeyEventResult.handled;
    }
    switch (event.logicalKey) {
      case LogicalKeyboardKey.escape:
        _unpickAll();
      case LogicalKeyboardKey.delete || LogicalKeyboardKey.backspace
          when !shift:
        _act(rows, MessageAction.delete);
      case LogicalKeyboardKey.keyE when !shift:
        if (_folder == MailFolder.archive) return KeyEventResult.ignored;
        _act(rows, MessageAction.archive);
      case LogicalKeyboardKey.keyH when !shift && _snoozable:
        _snooze(rows);
      case LogicalKeyboardKey.keyM when !shift:
        _move(rows);
      case LogicalKeyboardKey.keyL when !shift:
        _label(rows);
      case LogicalKeyboardKey.keyS when !shift:
        _star(rows, !rows.every((r) => r.starred));
      case LogicalKeyboardKey.keyU when shift:
        _markSeen(rows, false);
        _refreshPicked(false);
      default:
        return KeyEventResult.ignored;
    }
    return KeyEventResult.handled;
  }

  /// Keeps the picked rows' read state in step with what was just set,
  /// so the panel offers the opposite next.
  void _refreshPicked(bool seen) => setState(() {
    _picked.updateAll((_, r) => r.withSeen(seen));
  });

  /// The phone's More while rows are picked: Star (or Remove star), Copy
  /// to… and Export as .mbox…, as the desktop's selection panel has them.
  Future<void> _phoneSelectMore(List<MailRow> picked) async {
    final l = AppLocalizations.of(context);
    final allStarred = picked.every((r) => r.starred);
    final copy = _oneAccount(picked);
    final choice = await showPiumaSheet<int>(
      context,
      label: l.moreActions,
      builder: (sheet) => PhoneActionList(
        items: [
          (PiumaIcon.star, allStarred ? l.unstar : l.star),
          if (copy) (PiumaIcon.copy, l.copyTo),
          (PiumaIcon.download, l.transferSelectionExport),
        ],
        onPick: (i) => Navigator.of(sheet).pop(i),
      ),
    );
    if (!mounted || choice == null) return;
    if (choice == 0) {
      await _star(picked, !allStarred);
    } else if (copy && choice == 1) {
      await _copy(picked, phone: true);
    } else {
      await _export(picked, phone: true);
    }
  }
}
