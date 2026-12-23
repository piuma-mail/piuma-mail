part of '../engine_source.dart';

/// Adding, changing, signing in to and removing accounts.
mixin _EngineAccounts on _EngineState, _EngineSync {
  @override
  Future<MailAccount> addImapAccount({
    required String name,
    required String email,
    String senderName = '',
    required Color color,
    required String host,
    required int port,
    required ServerSecurity security,
    required String username,
    required String password,
    MailServer? smtp,
    List<TrustedCertificate> trusted = const [],
  }) async {
    try {
      final a = await engine.addImapAccount(
        name: name,
        email: email,
        senderName: senderName,
        color: _hex(color),
        host: host,
        port: port,
        security: _security(security),
        username: username,
        password: password,
        smtp: smtp == null
            ? null
            : engine.OutgoingServer(
                host: smtp.host,
                port: smtp.port,
                security: _security(smtp.security),
              ),
        trusted: [
          for (final t in trusted)
            engine.TrustedCertificate(host: t.host, fingerprint: t.fingerprint),
        ],
      );
      return await _added(a, password);
    } on engine.EngineError catch (e) {
      throw _signInError(e);
    }
  }

  @override
  Future<MailAccount> addJmapAccount({
    required String name,
    required String email,
    String senderName = '',
    required Color color,
    required String sessionUrl,
    required String password,
    bool apiToken = false,
    List<TrustedCertificate> trusted = const [],
  }) async {
    try {
      final a = await engine.addJmapAccount(
        name: name,
        email: email,
        senderName: senderName,
        color: _hex(color),
        sessionUrl: sessionUrl,
        password: password,
        apiToken: apiToken,
        trusted: [
          for (final t in trusted)
            engine.TrustedCertificate(host: t.host, fingerprint: t.fingerprint),
        ],
      );
      return await _added(a, password);
    } on engine.EngineError catch (e) {
      throw _signInError(e);
    }
  }

  Future<MailAccount> _added(engine.AccountInfo a, String password) async {
    await AndroidPasswords.save(a.id, password);
    _reloadAccounts();
    startSync();
    return MailAccount(
      id: a.id,
      name: a.name,
      email: a.email,
      color: _parseColor(a.color),
      senderName: a.senderName,
    );
  }

  @override
  Future<AccountServers> accountServers(int accountId) async {
    final s = acc.accountServers(accountId: accountId);
    MailServer server(engine.OutgoingServer o) => MailServer(
      o.host,
      o.port,
      ServerSecurity.values.byName(o.security.name),
    );
    return AccountServers(
      imap: server(s.imap),
      smtp: server(s.smtp),
      username: s.username,
      jmapUrl: s.jmapUrl,
    );
  }

  @override
  Future<MailAccount> updateAccount(MailAccount account) async {
    final a = acc.updateAccount(
      accountId: account.id,
      name: account.name,
      senderName: account.senderName,
      color: _hex(account.color),
    );
    _reloadAccounts();
    _changes.add(null);
    return MailAccount(
      id: a.id,
      name: a.name,
      email: a.email,
      color: _parseColor(a.color),
      senderName: a.senderName,
    );
  }

  @override
  Future<void> setAccountServers(
    int accountId,
    AccountServers servers, {
    List<TrustedCertificate> trusted = const [],
  }) async {
    engine.OutgoingServer server(MailServer m) => engine.OutgoingServer(
      host: m.host,
      port: m.port,
      security: engine.ConnectionSecurity.values.byName(m.security.name),
    );
    try {
      await acc.setAccountServers(
        accountId: accountId,
        servers: acc.AccountServers(
          imap: server(servers.imap),
          smtp: server(servers.smtp),
          username: servers.username,
        ),
        trusted: [
          for (final t in trusted)
            engine.TrustedCertificate(host: t.host, fingerprint: t.fingerprint),
        ],
      );
    } on engine.EngineError catch (e) {
      throw _signInError(e);
    }
    _failed.remove(accountId);
    _failedSince.remove(accountId);
    _certificateFailed.remove(accountId);
    _updateStatus();
  }

  @override
  Future<void> removeAccount(int accountId) async {
    // Leaves the lists at once; its mail goes in the background. Never
    // with mail written in it that hasn't gone.
    try {
      await acc.removeAccount(accountId: accountId);
    } on engine.EngineError catch (e) {
      if (e.kind == engine.ErrorKind.unsent) throw const UnsentMailLeft();
      if (e.kind == engine.ErrorKind.syncHome) throw const SyncHomeLeft();
      rethrow;
    }
    await AndroidPasswords.forget(accountId);
    // Its contacts went with it: their photos too.
    pictures.clear();
    _forgetStatus(accountId);
    _reloadAccounts();
    _updateStatus();
    _changes.add(null);
  }

  @override
  Future<bool> signInAlert(int accountId) async =>
      acc.signInAlert(accountId: accountId);

  @override
  Future<void> setSignInAlert(int accountId, bool on) async =>
      acc.setSignInAlert(accountId: accountId, enabled: on);

  @override
  Future<void> signInAgain(
    int accountId,
    String password, {
    List<TrustedCertificate> trusted = const [],
  }) async {
    try {
      await engine.signInAgain(
        accountId: accountId,
        password: password,
        trusted: [
          for (final t in trusted)
            engine.TrustedCertificate(host: t.host, fingerprint: t.fingerprint),
        ],
      );
    } on engine.EngineError catch (e) {
      throw _signInError(e);
    }
    await AndroidPasswords.save(accountId, password);
    _failed.remove(accountId);
    _failedSince.remove(accountId);
    _certificateFailed.remove(accountId);
    _updateStatus();
  }

  @override
  Future<FoundSettings?> discoverSettings(String email) async {
    final s = await engine.discoverSettings(email: email);
    if (s == null) return null;
    return FoundSettings(
      imap: MailServer(s.imapHost, s.imapPort, _fromEngine(s.imapSecurity)),
      smtp: MailServer(s.smtpHost, s.smtpPort, _fromEngine(s.smtpSecurity)),
      username: s.username,
      source: switch (s.source) {
        engine.SettingsSource.known => SettingsSource.known,
        engine.SettingsSource.published => SettingsSource.published,
        engine.SettingsSource.guessed => SettingsSource.guessed,
      },
      jmapUrl: s.jmapUrl,
      oauth: s.oauth,
    );
  }
}

AddAccountException _signInError(engine.EngineError e) => AddAccountException(
  switch (e.kind) {
    engine.ErrorKind.wrongPassword => AddAccountError.wrongPassword,
    engine.ErrorKind.unreachable => AddAccountError.unreachable,
    engine.ErrorKind.insecureConnection => AddAccountError.insecure,
    engine.ErrorKind.keychain => AddAccountError.keychain,
    engine.ErrorKind.noKeyring => AddAccountError.noKeyring,
    engine.ErrorKind.certificate => AddAccountError.certificate,
    engine.ErrorKind.signInUnavailable => AddAccountError.signInUnavailable,
    engine.ErrorKind.signInCancelled => AddAccountError.signInCancelled,
    engine.ErrorKind.signInDenied => AddAccountError.signInDenied,
    engine.ErrorKind.oAuthServers => AddAccountError.oauthServers,
    engine.ErrorKind.untrusted => AddAccountError.untrusted,
    _ => AddAccountError.other,
  },
  e.detail,
  e.kind == engine.ErrorKind.certificate
      ? CertificateProblem.fromJson(e.detail)
      : null,
);

engine.ConnectionSecurity _security(ServerSecurity s) => switch (s) {
  ServerSecurity.tls => engine.ConnectionSecurity.tls,
  ServerSecurity.startTls => engine.ConnectionSecurity.startTls,
  ServerSecurity.none => engine.ConnectionSecurity.none,
};

ServerSecurity _fromEngine(engine.ConnectionSecurity s) => switch (s) {
  engine.ConnectionSecurity.tls => ServerSecurity.tls,
  engine.ConnectionSecurity.startTls => ServerSecurity.startTls,
  engine.ConnectionSecurity.none => ServerSecurity.none,
};
