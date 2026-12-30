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

  // Devices & sync: a quiet round every 10 minutes to take in other
  // devices' changes (local edits still push within 3 seconds via
  // `_dirtyTimer`), pairing requests polled every 15 seconds ONLY while
  // the Devices & sync page is open, and every 3 seconds while "Link a
  // new device" is showing. Opening that page runs a round at once, and
  // one a minute follows while it stays open: a device linked or unlinked
  // elsewhere shows there soon.
  static const _roundEvery = Duration(minutes: 10);
  static const _pairEvery = Duration(seconds: 3);
  static const _askEvery = Duration(seconds: 15);
  static const _asksPerRound = 4;
  static const _retryIdentityEvery = Duration(seconds: 30);
  final _pairAsks = ValueNotifier<List<PairAsk>>(const []);
  Timer? _roundTimer,
      _pairTimer,
      _askTimer,
      _dirtyTimer,
      _retryIdentityTimer,
      _inviteRoundTimer;
  StreamSubscription<void>? _dirtyWatch;
  bool _spaceStarting = false;
  bool _spaceStarted = false;
  bool _syncPageOpen = false;
  bool _rounding = false;
  bool _roundAgain = false;
  bool _asking = false;

  /// Newly generated Android device identity secret awaiting durable
  /// Android Keystore confirmation. Retained across retries if `saveKey`
  /// fails so sync never starts or runs without a persisted device key.
  String? _pendingIdentitySecret;

  Future<void> _flushPendingIdentitySecret() async {
    final pending = _pendingIdentitySecret;
    if (pending == null) return;
    await AndroidPasswords.saveKey(AndroidPasswords.spaceKey, pending);
    _pendingIdentitySecret = null;
  }

  Future<void> _startSpace() async {
    if (_disposed || _spaceStarting || _spaceStarted) return;
    _spaceStarting = true;
    try {
      if (_pendingIdentitySecret != null) {
        await _flushPendingIdentitySecret();
        if (_disposed) return;
      } else {
        final deviceName = await AndroidPasswords.deviceName();
        if (_disposed) return;
        final secret = await sync.syncIdentity(
          name: deviceName,
          kind: deviceKind(),
        );
        if (_disposed) return;
        if (secret != null) {
          _pendingIdentitySecret = secret;
          await _flushPendingIdentitySecret();
          if (_disposed) return;
        }
      }
      _retryIdentityTimer?.cancel();
      _retryIdentityTimer = null;
      _spaceStarted = true;
      _roundTimer = Timer.periodic(_roundEvery, (_) => _round().ignore());
      if (_syncPageOpen && _pairTimer == null) {
        _startAskTimer();
      }
      _dirtyWatch = changes.listen((_) {
        if (_disposed) return;
        _dirtyTimer?.cancel();
        _dirtyTimer = Timer(const Duration(seconds: 3), () async {
          if (_disposed) return;
          try {
            if (await sync.syncDirty() && !_disposed) {
              _round().ignore();
            }
          } catch (_) {}
        });
      });
      _changes.add(null);
      _round().ignore();
    } catch (_) {
      // Keychain unavailable at start: tell the UI and retry later rather
      // than silently leaving sync dead for the entire session.
      if (_disposed) return;
      _changes.add(null);
      _retryIdentityTimer ??= Timer.periodic(_retryIdentityEvery, (_) {
        if (_disposed || _spaceStarted) {
          _retryIdentityTimer?.cancel();
          _retryIdentityTimer = null;
          return;
        }
        _startSpace().ignore();
      });
    } finally {
      _spaceStarting = false;
    }
  }

  void _startAskTimer() {
    _askTimer?.cancel();
    _askTimer = Timer.periodic(_askEvery, (timer) {
      if (_disposed) return;
      final inFront =
          SchedulerBinding.instance.lifecycleState == AppLifecycleState.resumed;
      if (inFront &&
          _syncPageOpen &&
          _pairTimer == null &&
          !_rounding &&
          !_asking &&
          syncState().on) {
        // A round brings the requests too.
        if (_spaceStarted && timer.tick % _asksPerRound == 0) {
          _round().ignore();
        } else {
          _lookForAsks().ignore();
        }
      }
    });
  }

  /// What the last round had to say on Devices & sync.
  (String, bool, bool, bool, bool, bool, bool, bool, SyncProblem?) _syncNotice =
      ('', false, false, false, false, false, false, false, null);

  Future<void> _confirmKept(List<sync.KeptSecret> keep) async {
    if (keep.isEmpty) return;
    final confirmed = <sync.ConfirmedSecret>[];
    for (final k in keep) {
      try {
        await AndroidPasswords.saveKey(k.key, k.value);
        confirmed.add(sync.ConfirmedSecret(gid: k.gid, digest: k.digest));
      } catch (_) {
        // Unconfirmed secrets stay pending in the engine and are re-offered
        // on the next round.
      }
    }
    if (confirmed.isNotEmpty && !_disposed) {
      await sync.syncConfirmSecrets(confirmed: confirmed);
    }
  }

  Future<void> _round() async {
    if (_disposed) return;
    if (_rounding) {
      _roundAgain = true;
      return;
    }
    _rounding = true;
    try {
      await _flushPendingIdentitySecret();
      if (_disposed) return;
      final r = await sync.syncNow();
      if (_disposed) return;
      await _confirmKept(r.keep);
      if (_disposed) return;
      _pairAsks.value = [for (final a in r.requests) _ask(a)];
      // Removed on another device: the engine dropped them already.
      for (final id in r.removed.map((i) => i.toInt())) {
        await AndroidPasswords.forget(id);
        if (_disposed) return;
        _forgetStatus(id);
      }
      if (r.removed.isNotEmpty) _updateStatus();
      // Removals waiting for the person, an old copy refused, a newer
      // version's space, clock skew, lost identity, or cleared error:
      // Devices & sync says so.
      final notice = (
        [for (final h in r.held) h.accountId.toInt()].join(','),
        r.rollback,
        r.outdated,
        r.unverified,
        r.conflict,
        r.unlinked,
        r.identityLost,
        r.clockSkew,
        null as SyncProblem?,
      );
      final changed = notice != _syncNotice;
      _syncNotice = notice;
      if (r.took || r.unlinked || r.identityLost || changed) {
        _reloadAccounts();
        _changes.add(null);
      } else if (_syncPageOpen) {
        // `took` leaves out the devices and the time of the last sync,
        // which Devices & sync shows.
        _changes.add(null);
      }
    } catch (_) {
      // Offline, wrong password, or keychain failure: the engine persisted
      // `last_error` — notify listeners so "All synced" immediately turns
      // into a truthful warning instead of staying green.
      if (!_disposed) {
        final err = syncState().lastError ?? SyncProblem.other;
        if (_syncNotice.$9 != err) {
          _syncNotice = (
            _syncNotice.$1,
            _syncNotice.$2,
            _syncNotice.$3,
            _syncNotice.$4,
            _syncNotice.$5,
            _syncNotice.$6,
            _syncNotice.$7,
            _syncNotice.$8,
            err,
          );
          _changes.add(null);
        }
      }
    } finally {
      _rounding = false;
      if (_roundAgain && !_disposed) {
        _roundAgain = false;
        _round().ignore();
      }
    }
  }

  static PairAsk _ask(sync.PairAsk a) =>
      PairAsk(id: a.id, name: a.name, kind: _kind(a.kind), at: _at(a.at));

  @override
  void watchSyncPage(bool open) {
    _syncPageOpen = open;
    _askTimer?.cancel();
    _askTimer = null;
    if (!open || _disposed) return;
    if (_pairTimer == null) {
      _startAskTimer();
      if (!_rounding && !_asking && syncState().on) {
        if (_spaceStarted) {
          _round().ignore();
        } else {
          _lookForAsks().ignore();
        }
      }
    }
  }

  @override
  void watchPairing(bool on) {
    _pairTimer?.cancel();
    _pairTimer = null;
    if (!on) {
      if (_syncPageOpen && !_disposed) _startAskTimer();
      return;
    }
    _askTimer?.cancel();
    _askTimer = null;
    _pairTimer = Timer.periodic(_pairEvery, (_) {
      if (_disposed || _asking) return;
      _pollPairing().ignore();
    });
  }

  Future<void> _pollPairing() async {
    if (_disposed || _asking) return;
    _asking = true;
    try {
      await _lookForAsks();
      await _answerInvite();
    } finally {
      _asking = false;
    }
  }

  /// While a QR code shows: links the phones that scanned it, then a
  /// round soon shows them among the devices.
  Future<void> _answerInvite() async {
    if (_disposed) return;
    try {
      final linked = await sync.syncAnswerInvite();
      if (_disposed) return;
      if (linked.isNotEmpty) {
        _inviteRoundTimer?.cancel();
        _inviteRoundTimer = Timer(const Duration(seconds: 6), () {
          _inviteRoundTimer = null;
          if (!_disposed) _round().ignore();
        });
      }
    } catch (_) {}
  }

  Future<void> _lookForAsks() async {
    if (_disposed) return;
    try {
      final asks = await sync.syncRequests();
      if (_disposed) return;
      _pairAsks.value = [for (final a in asks) _ask(a)];
    } catch (_) {}
  }

  String _awaySnapshot = '';

  String _currentAwaySnapshot() => awayLines()
      .map((l) => '${l.accountId}:${l.end?.toIso8601String() ?? ''}')
      .join(',');

  void _onEvent(engine.SyncEvent e) {
    if (_disposed) return;
    final id = e.accountId;
    switch (e.kind) {
      case engine.SyncEventKind.progress:
        _progress[id] = (e.done, e.total);
        _progressChanged();
      case engine.SyncEventKind.synced:
        refreshAndroidNotices(e);
        _progress.remove(id);
        final awayNow = _currentAwaySnapshot();
        final awayChanged = awayNow != _awaySnapshot;
        _awaySnapshot = awayNow;
        if (e.added > 0 || e.removed > 0 || awayChanged) _changes.add(null);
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
