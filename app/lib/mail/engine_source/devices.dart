part of '../engine_source.dart';

/// Devices & sync: the space, its devices, and linking a new one.
mixin _EngineDevices on _EngineState, _EngineSync, _EngineAccounts {
  static SyncFailure _syncError(Object e) => SyncFailure(switch (e) {
    engine.EngineError(:final kind) => switch (kind) {
      engine.ErrorKind.wrongPhrase => SyncProblem.wrongPhrase,
      engine.ErrorKind.oldPhrase => SyncProblem.oldPhrase,
      engine.ErrorKind.wrongCode => SyncProblem.wrongCode,
      engine.ErrorKind.expired => SyncProblem.expired,
      engine.ErrorKind.refused => SyncProblem.refused,
      engine.ErrorKind.noSpace => SyncProblem.noSpace,
      engine.ErrorKind.taken => SyncProblem.taken,
      engine.ErrorKind.rollback => SyncProblem.rollback,
      engine.ErrorKind.outdated => SyncProblem.outdated,
      engine.ErrorKind.conflict => SyncProblem.conflict,
      engine.ErrorKind.unreachable => SyncProblem.offline,
      _ => SyncProblem.other,
    },
    _ => SyncProblem.other,
  });

  Future<T> _syncing<T>(Future<T> Function() f) async {
    try {
      return await f();
    } on engine.EngineError catch (e) {
      throw _syncError(e);
    }
  }

  @override
  SyncState syncState() {
    final s = sync.syncInfo();
    return SyncState(
      rollback: s.rollback,
      outdated: s.outdated,
      recoveryChanged: s.recoveryChanged,
      unverified: s.unverified,
      conflict: s.conflict,
      unlinked: s.unlinked,
      exposed: s.exposed,
      exposedDevice: s.exposedDevice,
      held: [
        for (final h in s.held)
          HeldRemoval(
            accountId: h.accountId.toInt(),
            email: h.email,
            outbox: h.outbox,
            drafts: h.drafts,
            pending: h.pending,
            home: h.home,
          ),
      ],
      home: s.home,
      syncedAt: switch (s.syncedAt) {
        final t? => _at(t),
        null => null,
      },
      devices: [
        for (final d in s.devices)
          SyncDevice(
            id: d.id,
            name: d.name,
            kind: _kind(d.kind),
            lastSeen: _at(d.lastSeen),
            thisDevice: d.thisDevice,
          ),
      ],
    );
  }

  @override
  List<int> syncHomes() => [for (final id in sync.syncHomes()) id.toInt()];

  @override
  Future<String> turnOnSync(int accountId) =>
      _syncing(() => sync.syncTurnOn(accountId: accountId));

  @override
  Future<void> moveSync(int accountId) =>
      _syncing(() => sync.syncMove(accountId: accountId));

  @override
  Future<String> recoveryPhrase() => _syncing(sync.syncPhrase);

  @override
  Future<Unlinked> unlinkDevice(String id) async {
    final r = await _syncing(() => sync.syncUnlink(deviceId: id));
    return Unlinked(phrase: r.phrase, exposed: r.exposed);
  }

  @override
  Future<void> exposedChanged() async {
    await _syncing(sync.syncExposedDone);
    _changes.add(null);
  }

  @override
  Future<void> confirmRemoval(int accountId) async {
    await _syncing(() => sync.syncConfirmRemoval(accountId: accountId));
    await AndroidPasswords.forget(accountId);
    // Its contacts went with it: their photos too.
    pictures.clear();
    _forgetStatus(accountId);
    _updateStatus();
    _reloadAccounts();
    _changes.add(null);
  }

  @override
  Future<void> keepAccount(int accountId) async {
    await _syncing(() => sync.syncKeepAccount(accountId: accountId));
    _changes.add(null);
    _round().ignore();
  }

  @override
  Future<void> turnOffSync() => _syncing(sync.syncTurnOff);

  @override
  ValueListenable<List<PairAsk>> get pairAsks => _pairAsks;

  @override
  Future<void> approveDevice(String id, String code) async {
    await _syncing(() => sync.syncApprove(requestId: id, code: code));
    _pairAsks.value = [
      for (final a in _pairAsks.value)
        if (a.id != id) a,
    ];
  }

  @override
  Future<void> refuseDevice(String id) async {
    _pairAsks.value = [
      for (final a in _pairAsks.value)
        if (a.id != id) a,
    ];
    await _syncing(() => sync.syncRefuse(requestId: id));
  }

  @override
  Future<SpaceFound?> findSpace(int accountId) async {
    final f = await _syncing(() => sync.syncFound(accountId: accountId));
    if (f == null) return null;
    final devices = [
      for (final d in f.devices)
        SyncDevice(
          id: d.id,
          name: d.name,
          kind: _kind(d.kind),
          lastSeen: _at(d.lastSeen),
        ),
    ]..sort((a, b) => b.lastSeen.compareTo(a.lastSeen));
    return SpaceFound(
      accounts: f.accounts,
      groups: f.groups,
      signatures: f.signatures,
      updatedAt: _at(f.updatedAt),
      devices: devices,
    );
  }

  @override
  String pairCode() => sync.syncPairCode();

  @override
  Future<void> joinSpace(int accountId, String code) async => _joined(
    await _syncing(() => sync.syncJoin(accountId: accountId, code: code)),
  );

  @override
  void cancelJoin() => sync.syncJoinCancel();

  @override
  Future<void> recoverSpace(int accountId, String phrase) async => _joined(
    await _syncing(
      () => sync.syncRecover(accountId: accountId, phrase: phrase),
    ),
  );

  @override
  bool phraseValid(String phrase) => sync.syncPhraseValid(phrase: phrase);

  /// This device is in: keeps the passwords that came over and shows the
  /// accounts.
  Future<void> _joined(sync.Joined j) async {
    for (final k in j.keep) {
      await AndroidPasswords.saveKey(k.key, k.value);
    }
    _reloadAccounts();
    startSync();
    _changes.add(null);
  }

  @override
  bool get canScan => Platform.isAndroid || Platform.isIOS;

  @override
  PairInvite? pairInvite() {
    try {
      final i = sync.syncInvite();
      return PairInvite(
        width: i.width,
        modules: i.modules,
        expiresAt: _at(i.expiresAt),
      );
    } catch (_) {
      return null;
    }
  }

  @override
  void endPairInvite() => sync.syncInviteEnd();

  @override
  ScannedPair? readPairCode(Uint8List gray, int width, int height, int stride) {
    final s = sync.syncReadCode(
      gray: gray,
      width: width,
      height: height,
      stride: stride,
    );
    return s == null ? null : ScannedPair(link: s.link, email: s.email);
  }

  @override
  Future<InviteServer?> inviteServer(ScannedPair code) async {
    try {
      final s = await sync.syncInviteServer(link: code.link);
      return InviteServer(host: s.host, fromCode: s.fromInvite);
    } catch (_) {
      return null;
    }
  }

  @override
  Future<MailAccount> addInviteAccount(
    ScannedPair code,
    String password,
  ) async {
    try {
      final a = await sync.syncAddInviteAccount(
        link: code.link,
        name: code.email.split('@').last,
        color: _hex(const Color(0xFF3451D1)),
        password: password,
      );
      return await _added(a, password);
    } on engine.EngineError catch (e) {
      throw _signInError(e);
    }
  }

  @override
  Future<void> joinWithInvite(int accountId, ScannedPair code) async => _joined(
    await _syncing(
      () => sync.syncJoinInvite(accountId: accountId, link: code.link),
    ),
  );
}
