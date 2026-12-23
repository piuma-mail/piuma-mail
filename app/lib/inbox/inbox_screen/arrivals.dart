part of '../inbox_screen.dart';

/// What comes from outside the app (`lib/outside/`).
extension _InboxArrivals on _InboxScreenState {
  // From outside the app (lib/outside/): links, files, shares.

  static const _maxArrived = 16;

  /// Keeping running with the window closed, as set, with the tray's
  /// words in the person's language.
  void _applyShell() {
    if (widget.arrivals == null || !Shell.canKeepRunning) return;
    final l = AppLocalizations.of(context);
    final d = widget.source.desktopSettings;
    Shell.keepRunning(
      d.keepRunning,
      open: l.trayOpen,
      compose: l.compose,
      quit: l.trayQuit,
    ).ignore();
    if (!_shellSet) {
      _shellSet = true;
      // What sign-in starts follows the setting (both enabling and
      // unregistering when turned off), wherever the app moved.
      Shell.startAtLogin(d.startAtLogin).ignore();
    }
  }

  void _arrive(Arrival arrival) {
    if (!mounted) return;
    switch (arrival) {
      case EmlArrival(:final path):
        _openEml(path).ignore();
      case NetworkFileArrival():
        _toast(AppLocalizations.of(context).arrivalNetworkFile);
      case final ComposeArrival a:
        if (_composing != null) {
          // Kept like the arrivals before the inbox: never unbounded. One
          // past the limit is dropped, so nothing says it waits.
          if (_arrived.length >= _maxArrived) return;
          _composeLater(() => _write(a));
          return;
        }
        _write(a).ignore();
    }
  }

  Future<void> _write(ComposeArrival a) async {
    final l = AppLocalizations.of(context);
    if (widget.source.accounts.isEmpty) return;
    final account = await pickAccount(
      context,
      widget.source.accounts,
      title: l.arrivalWhichAccount,
    );
    if (account == null || !mounted) return;
    final (draft, left) = await draftFor(a, account);
    if (!mounted) return;
    if (_composing != null) {
      if (_arrived.length < _maxArrived) _arrived.add(() => _write(a));
      return;
    }
    _openCompose(draft);
    if (left > 0) _toast(l.arrivalFilesLeft(left));
  }

  Future<void> _openEml(String path) async {
    final l = AppLocalizations.of(context);
    final EmlMessage message;
    try {
      message = await widget.source.openEml(path);
    } on EmlException catch (e) {
      if (mounted) {
        _toast(e.problem == EmlProblem.tooLarge ? l.emlTooLarge : l.emlNotMail);
      }
      return;
    } catch (_) {
      if (mounted) _toast(l.emlNotMail);
      return;
    }
    if (!mounted) return;
    await Navigator.of(context).push(
      MaterialPageRoute<void>(
        builder: (route) => EmlReader(
          source: widget.source,
          message: message,
          onClose: () => Navigator.of(route).pop(),
        ),
      ),
    );
  }

  /// Files dropped on the window, while nothing is being written (compose
  /// takes its own): an email file opens, others go in a new message.
  Widget _dropFiles(Widget child) {
    final arrivals = widget.arrivals;
    if (arrivals == null || touchDevice) return child;
    return DropTarget(
      enable: _composing == null,
      onDragDone: (detail) =>
          arrivals.addArgs([for (final f in detail.files) f.path]),
      child: child,
    );
  }
}
