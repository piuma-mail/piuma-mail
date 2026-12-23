part of '../engine_source.dart';

/// What every part of [EngineMailSource] shares: the accounts, how their
/// sync is going, and the streams that tell the lists to read again.
mixin _EngineState on MailSource {
  final _changes = StreamController<void>.broadcast();
  final _notices = StreamController<List<MailNotice>>.broadcast();
  final _status = ValueNotifier(SyncStatus.idle);
  bool _disposed = false;

  final _dropped = StreamController<int>.broadcast();
  List<MailAccount> _accounts = const [];

  /// Download progress per account, so the header can sum them.
  final _progress = <int, (int, int)>{};

  /// Accounts that can't reach their server, and those whose password
  /// stopped working.
  final _offline = <int>{};
  final _failed = <int>{};

  /// When each account's server last answered, and since when its
  /// password is refused.
  final _checkedAt = <int, DateTime>{};
  final _failedSince = <int, DateTime>{};

  /// Of [_failed], the accounts whose server's certificate was refused.
  final _certificateFailed = <int>{};

  @override
  List<MailAccount> get accounts => _accounts;

  @override
  Stream<void> get changes => _changes.stream;

  /// Another window of the app changed mail: lists read it again.
  void changedElsewhere() {
    if (!_disposed) _changes.add(null);
  }

  @override
  Stream<List<MailNotice>> get notices => _notices.stream;

  @override
  Stream<int> get changesDropped => _dropped.stream;

  @override
  ValueListenable<SyncStatus> get status => _status;

  void _reloadAccounts() {
    _accounts = [
      for (final a in engine.accounts())
        MailAccount(
          id: a.id,
          name: a.name,
          email: a.email,
          color: _parseColor(a.color),
          senderName: a.senderName,
        ),
    ];
  }

  /// While mail downloads, rounds report many times a second: the lists
  /// read the new rows at most once a second, each read being a whole
  /// screen of work. The header's count follows [status] as it comes.
  Timer? _progressTimer;
  void _progressChanged() {
    if (_disposed || _progressTimer != null) return;
    _progressTimer = Timer(const Duration(seconds: 1), () {
      _progressTimer = null;
      if (_disposed) return;
      _changes.add(null);
    });
  }

  void _updateStatus() {
    final done = _progress.values.fold(0, (s, p) => s + p.$1);
    final total = _progress.values.fold(0, (s, p) => s + p.$2);
    final offline = _offline.isNotEmpty;
    _status.value = SyncStatus(
      _failed.isNotEmpty
          ? SyncPhase.signInFailed
          : offline
          ? SyncPhase.offline
          : _progress.isNotEmpty
          ? SyncPhase.downloading
          : SyncPhase.idle,
      done: done,
      total: total,
      downloading: _progress.keys.firstOrNull,
      offline: offline,
      failed: _failed.toList(),
    );
  }

  void _forgetStatus(int accountId) {
    _progress.remove(accountId);
    _offline.remove(accountId);
    _failed.remove(accountId);
    _failedSince.remove(accountId);
    _certificateFailed.remove(accountId);
    _checkedAt.remove(accountId);
  }

  @override
  AccountHealth accountHealth(int accountId) => AccountHealth(
    checkedAt: _checkedAt[accountId],
    failedSince: _failedSince[accountId],
    certificate: _certificateFailed.contains(accountId),
  );
}
