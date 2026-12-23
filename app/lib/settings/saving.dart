import 'dart:async';

import 'package:flutter/material.dart';

import '../l10n/app_localizations.dart';

/// Says something at the foot of the page, for a few seconds.
void settingsNotice(ScaffoldMessengerState? messenger, String text) {
  if (messenger == null || !messenger.mounted) return;
  messenger
    ..clearSnackBars()
    ..showSnackBar(
      SnackBar(
        content: Text(text),
        behavior: SnackBarBehavior.floating,
        width: 360,
      ),
    );
}

/// Runs [save]. When it fails, says that the change wasn't kept and
/// answers false: whoever asked puts things back as they were. Nothing is
/// said when [tell] answers false by then.
Future<bool> trySaving(
  BuildContext context,
  FutureOr<void> Function() save, {
  bool Function()? tell,
}) async {
  final messenger = ScaffoldMessenger.maybeOf(context);
  final text = AppLocalizations.of(context).settingNotSaved;
  try {
    await save();
    return true;
  } catch (_) {
    if (tell?.call() ?? true) settingsNotice(messenger, text);
    return false;
  }
}

/// A setting that changes on screen at once and is saved right after. If
/// saving fails it goes back to the last value that was kept, and the
/// person is told.
class SavedSetting<T> {
  SavedSetting(this._value) : _kept = _value;

  /// What the page shows.
  T get value => _value;
  T _value;

  /// What is stored, as far as we know.
  T _kept;
  int _keptAt = 0;
  int _last = 0;

  /// How many changes were made: the same number later means that nothing
  /// was changed since.
  int get changes => _last;

  /// A change is still being saved.
  bool get saving => _saving > 0;
  int _saving = 0;

  /// The last change couldn't be saved and the page shows [_kept].
  bool _back = false;

  Future<void> change(
    BuildContext context,
    T next, {
    required void Function(VoidCallback) setState,
    required FutureOr<void> Function(T) save,
  }) async {
    final turn = ++_last;
    _back = false;
    setState(() => _value = next);
    _saving++;
    // Only the last change can go back: one that fails under a later one
    // changes nothing on the page, and is not said.
    final saved = await trySaving(
      context,
      () => save(next),
      tell: () => turn == _last,
    );
    _saving--;
    if (saved) {
      if (turn > _keptAt) {
        _kept = next;
        _keptAt = turn;
        // Saved after a later change had already failed.
        if (_back && context.mounted) setState(() => _value = _kept);
      }
      return;
    }
    // A later change is on its way: it says how this ends.
    if (turn != _last || !context.mounted) return;
    _back = true;
    setState(() => _value = _kept);
  }
}
