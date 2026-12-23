part of '../inbox_screen.dart';

/// What the phone's swipes do, as set.
extension _InboxSwipes on _InboxScreenState {
  /// A swipe to the right (`PhoneSwipe`): as the person set it (Archive
  /// until changed); in Waiting stop waiting, in spam Not spam.
  void _swipeArchive(MailRow row) => _folder == MailFolder.waiting
      ? _stopWaiting([row], reopen: false)
      : _inJunk(row)
      ? _act([row], MessageAction.notJunk, reopen: false)
      : _swipeDo(widget.source.listPrefs.value.swipeRight, row);

  /// What the swipe to the right says, when not Archive.
  ({PiumaIcon icon, String label})? get _swipeAs =>
      _folder == MailFolder.waiting
      ? (
          icon: PiumaIcon.hourglass,
          label: AppLocalizations.of(context).stopWaiting,
        )
      : _showingJunk
      ? (icon: PiumaIcon.inbox, label: AppLocalizations.of(context).notSpam)
      : null;

  /// What the swipe to the left says, when not Snooze: in Waiting,
  /// Remind me.
  ({PiumaIcon icon, String label})? get _leftSwipeAs =>
      _folder == MailFolder.waiting
      ? (
          icon: PiumaIcon.hourglass,
          label: AppLocalizations.of(context).remindMe,
        )
      : null;

  /// A swipe to the left: as the person set it (Snooze until tomorrow
  /// morning until changed); in Waiting it asks when to remind you.
  ValueChanged<MailRow>? get _swipeSnooze {
    if (_folder == MailFolder.waiting) {
      return (row) => _remindMe(row, phone: true);
    }
    final left = widget.source.listPrefs.value.swipeLeft;
    return switch (left) {
      SwipeChoice.nothing => null,
      SwipeChoice.snooze when !_snoozable => null,
      _ => (row) => _swipeDo(left, row),
    };
  }

  /// The swipes as the person set them, outside Waiting and spam, where
  /// they keep their own meaning.
  SwipeSide? get _rightSwipe => _folder == MailFolder.waiting || _showingJunk
      ? null
      : _swipeSide(widget.source.listPrefs.value.swipeRight);

  SwipeSide? get _leftSwipe => _folder == MailFolder.waiting
      ? null
      : _swipeSide(widget.source.listPrefs.value.swipeLeft);

  SwipeSide _swipeSide(SwipeChoice choice) {
    final l = AppLocalizations.of(context);
    return switch (choice) {
      SwipeChoice.archive => SwipeSide(
        icon: PiumaIcon.archive,
        label: l.archive,
      ),
      SwipeChoice.snooze => SwipeSide(
        icon: PiumaIcon.clock,
        label: l.actionSnooze,
        tone: SwipeTone.warn,
      ),
      SwipeChoice.delete => SwipeSide(
        icon: PiumaIcon.trash,
        label: l.actionDelete,
        tone: SwipeTone.danger,
      ),
      SwipeChoice.read => SwipeSide(
        icon: PiumaIcon.mailOpen,
        label: l.swipeRead,
        tone: SwipeTone.accent,
        stays: true,
      ),
      SwipeChoice.star => SwipeSide(
        icon: PiumaIcon.star,
        label: l.swipeStar,
        tone: SwipeTone.warn,
        stays: true,
      ),
      SwipeChoice.move => SwipeSide(
        icon: PiumaIcon.folder,
        label: l.swipeMove,
        tone: SwipeTone.accent,
        stays: true,
      ),
      SwipeChoice.nothing => SwipeSide(
        icon: PiumaIcon.close,
        label: l.swipeNothing,
        off: true,
      ),
    };
  }

  /// What a swipe set to [choice] does to [row].
  void _swipeDo(SwipeChoice choice, MailRow row) {
    switch (choice) {
      case SwipeChoice.archive:
        if (_inArchive) return;
        _act([row], MessageAction.archive, reopen: false);
      case SwipeChoice.snooze:
        if (!_snoozable) return;
        _snooze(
          [row],
          until: snoozeTime(SnoozeChoice.tomorrow, widget.now()),
          reopen: false,
        );
      case SwipeChoice.delete:
        _act([row], MessageAction.delete, reopen: false);
      case SwipeChoice.read:
        _markSeen([row], !row.seen);
      case SwipeChoice.star:
        _star([row], !row.starred);
      case SwipeChoice.move:
        _move([row], phone: true, reopen: false);
      case SwipeChoice.nothing:
        break;
    }
  }
}
