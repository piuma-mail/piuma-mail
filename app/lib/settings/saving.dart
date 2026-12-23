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
/// answers false: whoever asked puts things back as they were.
Future<bool> trySaving(
  BuildContext context,
  FutureOr<void> Function() save,
) async {
  final messenger = ScaffoldMessenger.maybeOf(context);
  final text = AppLocalizations.of(context).settingNotSaved;
  try {
    await save();
    return true;
  } catch (_) {
    settingsNotice(messenger, text);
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
    final saved = await trySaving(context, () => save(next));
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
