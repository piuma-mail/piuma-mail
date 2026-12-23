part of '../engine_source.dart';

/// A sync event's part for Android's background side: in touch again, an
/// account's sign-in notice is withdrawn even with no service running.
@visibleForTesting
void refreshAndroidNotices(engine.SyncEvent e) {
  if (e.kind == engine.SyncEventKind.synced) {
    unawaited(AndroidBackground.refreshSignInNotices());
  }
}

/// Following the accounts: the engine's sync events, and the rounds that
/// take in other devices' changes.
mixin _EngineSync on _EngineState {
  /// The engine's sync events; opened again if they ever stop.
  late final _sync = Resubscriber<engine.SyncEvent>(engine.startSync, _onEvent);

  /// Starts following every account. Call again after adding one.
  void startSync() {
    _sync.start();
    _startSpace().ignore();
  }

  // Devices & sync: a round every few minutes to take in other devices'
  // changes, one soon after this device changes something, and a quick
  // look for pairing requests while "Link a new device" is open. While
  // the app is in front, requests are looked for often too, so a new
  // device that asks doesn't wait for the next round.
  static const _roundEvery = Duration(minutes: 2);
  static const _pairEvery = Duration(seconds: 3);
  static const _askEvery = Duration(seconds: 15);
  final _pairAsks = ValueNotifier<List<PairAsk>>(const []);
  Timer? _roundTimer, _pairTimer, _askTimer, _dirtyTimer;
  StreamSubscription<void>? _dirtyWatch;
  bool _rounding = false;

  Future<void> _startSpace() async {
    if (_roundTimer != null) return;
    try {
      final secret = sync.syncIdentity(
        name: await AndroidPasswords.deviceName(),
        kind: Platform.isAndroid || Platform.isIOS ? 'phone' : 'laptop',
      );
      if (secret != null) {
        await AndroidPasswords.saveKey(AndroidPasswords.spaceKey, secret);
      }
    } catch (_) {
      return; // No keychain: sync stays off on this device.
    }
    _roundTimer = Timer.periodic(_roundEvery, (_) => _round().ignore());
    _askTimer = Timer.periodic(_askEvery, (_) {
      final inFront =
          SchedulerBinding.instance.lifecycleState == AppLifecycleState.resumed;
      if (inFront && _pairTimer == null && !_rounding && syncState().on) {
        _lookForAsks().ignore();
      }
    });
    _dirtyWatch = changes.listen((_) {
      _dirtyTimer?.cancel();
      _dirtyTimer = Timer(const Duration(seconds: 3), () {
        try {
          if (sync.syncDirty()) _round().ignore();
        } catch (_) {}
      });
    });
    _round().ignore();
  }

  /// What the last round had to say on Devices & sync.
  (String, bool, bool, bool, bool, bool) _syncNotice = (
    '',
    false,
    false,
    false,
    false,
    false,
  );

  Future<void> _round() async {
    if (_rounding) return;
    _rounding = true;
    try {
      final r = await sync.syncNow();
      for (final k in r.keep) {
        await AndroidPasswords.saveKey(k.key, k.value);
      }
      _pairAsks.value = [for (final a in r.requests) _ask(a)];
      // Removed on another device: the engine dropped them already.
      for (final id in r.removed.map((i) => i.toInt())) {
        await AndroidPasswords.forget(id);
        _forgetStatus(id);
      }
      if (r.removed.isNotEmpty) _updateStatus();
      // Removals waiting for the person, an old copy refused, a newer
      // version's space: Devices & sync says so.
      final notice = (
        [for (final h in r.held) h.accountId.toInt()].join(','),
        r.rollback,
        r.outdated,
        r.unverified,
        r.conflict,
        r.unlinked,
      );
      final changed = notice != _syncNotice;
      _syncNotice = notice;
      if (r.took || r.unlinked || changed) {
        _reloadAccounts();
        _changes.add(null);
      }
    } catch (_) {
      // Offline or signed out: the next round tries again.
    } finally {
      _rounding = false;
    }
  }

  static PairAsk _ask(sync.PairAsk a) =>
      PairAsk(id: a.id, name: a.name, kind: _kind(a.kind), at: _at(a.at));

  @override
  void watchPairing(bool on) {
    _pairTimer?.cancel();
    _pairTimer = null;
    if (!on) return;
    _pairTimer = Timer.periodic(_pairEvery, (_) {
      _lookForAsks().ignore();
      _answerInvite().ignore();
    });
  }

  /// While a QR code shows: links the phones that scanned it, then a
  /// round soon shows them among the devices.
  Future<void> _answerInvite() async {
    try {
      final linked = await sync.syncAnswerInvite();
      if (linked.isNotEmpty) {
        Timer(const Duration(seconds: 6), () => _round().ignore());
      }
    } catch (_) {}
  }

  Future<void> _lookForAsks() async {
    try {
      final asks = await sync.syncRequests();
      _pairAsks.value = [for (final a in asks) _ask(a)];
    } catch (_) {}
  }

  void _onEvent(engine.SyncEvent e) {
    final id = e.accountId;
    switch (e.kind) {
      case engine.SyncEventKind.progress:
        _progress[id] = (e.done, e.total);
        _progressChanged();
      case engine.SyncEventKind.synced:
        refreshAndroidNotices(e);
        _progress.remove(id);
        if (e.added > 0 || e.removed > 0) _changes.add(null);
        if (e.notices.isNotEmpty) {
          _notices.add([for (final n in e.notices) _notice(n)]);
        }
      case engine.SyncEventKind.offline:
        _progress.remove(id);
        _offline.add(id);
      case engine.SyncEventKind.outboxSent:
        _changes.add(null);
      case engine.SyncEventKind.changesDropped:
        // Their messages are back: the lists show them, and the person
        // is told.
        _changes.add(null);
        _dropped.add(e.removed);
      case engine.SyncEventKind.signInFailed:
        // An account a removal gave back, because mail written in it
        // hadn't gone: listed again, to sign in to it.
        if (!_accounts.any((a) => a.id == id)) {
          _reloadAccounts();
          _changes.add(null);
        }
        _progress.remove(id);
        _offline.remove(id);
        _failed.add(id);
        _failedSince.putIfAbsent(id, DateTime.now);
        if (e.reason == 'certificate') {
          _certificateFailed.add(id);
        } else {
          _certificateFailed.remove(id);
        }
      case engine.SyncEventKind.secretsChanged:
        // A refresh token the provider replaced: into the Keystore now.
        _keepNewSecrets().ignore();
        return;
    }
    // Anything missed (the app started after the change).
    if (e.kind == engine.SyncEventKind.synced) _keepNewSecrets().ignore();
    if (e.kind == engine.SyncEventKind.progress ||
        e.kind == engine.SyncEventKind.synced) {
      _offline.remove(id);
      _failed.remove(id);
      _failedSince.remove(id);
      _certificateFailed.remove(id);
      _checkedAt[id] = DateTime.now();
    }
    _updateStatus();
  }

  /// Secrets the engine got itself, for the Android Keystore. The engine
  /// hands them to one writer at a time (this or the background service)
  /// and drops each only once it is written, so a failed write is tried
  /// again and the newest secret of an account always lands last.
  Future<void> _keepNewSecrets() async {
    final claim = oauth.claimNewSecrets();
    if (claim == null) return;
    final written = <oauth.NewSecret>[];
    try {
      for (final k in claim.secrets) {
        try {
          await AndroidPasswords.saveKey(k.key, k.value);
          written.add(k);
        } catch (_) {
          // Stays in the engine for the next try.
        }
      }
    } finally {
      oauth.newSecretsWritten(claim: claim.claim, written: written);
    }
  }
}
