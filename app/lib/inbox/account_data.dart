import 'dart:async';

import 'package:flutter/widgets.dart';

import '../mail/mail_source.dart';

/// Keeps what a page shows of one account, or of all, loaded and fresh as
/// the mail changes: the Vault's cards, the files, the newsletters.
///
/// Picking another account while the page is open starts over: what the
/// first one still had to answer is never shown, nor kept, as the second's.
mixin AccountData<W extends StatefulWidget, D> on State<W> {
  MailSource get source;
  int? get account;

  /// What was last read, per source and account: shown at once when the
  /// page opens again, while it's read afresh.
  Expando<Map<int?, D>> get kept;

  Future<D> read(MailSource source, int? account);

  /// Null until something was read.
  D? data;

  /// Another account, or another source, is shown now: what the page kept
  /// about the rows of the one before goes.
  void startOver() {}

  /// What [data] is of.
  late MailSource _source;
  int? _account;
  StreamSubscription<void>? _changes;

  /// Reads are numbered: an answer counts only when nothing asked after it
  /// was shown already, and only since the account last changed.
  int _asked = 0, _shown = 0;

  /// The latest read that failed.
  int _failedAt = 0;

  /// The latest answer was a failure: a page with nothing to show says so
  /// (`LoadFailed`), never that there is nothing. What was read before
  /// stays shown.
  bool get failed => _failedAt > _shown;

  /// Reads again. A failure stays said until something answers, so the
  /// page never passes through its empty state on the way.
  void retry() => _load();

  @override
  void initState() {
    super.initState();
    _open();
  }

  @override
  void didUpdateWidget(W oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (identical(source, _source) && account == _account) return;
    startOver();
    _open();
  }

  @override
  void dispose() {
    _changes?.cancel();
    super.dispose();
  }

  void _open() {
    _source = source;
    _account = account;
    _shown = _asked;
    data = kept[_source]?[_account];
    _changes?.cancel();
    _changes = _source.changes.listen((_) => _load());
    _load();
  }

  Future<void> _load() async {
    final (source, account) = (_source, _account);
    final asked = ++_asked;
    final D all;
    try {
      all = await read(source, account);
    } catch (_) {
      if (mounted && asked > _shown && asked > _failedAt) {
        setState(() => _failedAt = asked);
      }
      return;
    }
    // Closed meanwhile: a page opened since may have kept something newer.
    if (!mounted || asked <= _shown) return;
    _shown = asked;
    (kept[source] ??= {})[account] = all;
    setState(() => data = all);
  }
}
