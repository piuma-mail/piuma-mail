part of '../engine_source.dart';

/// The contacts of each account.
mixin _EngineContacts on _EngineSync {
  static ContactsStatus _contacts(ab.ContactsStatus s) => ContactsStatus(
    state: switch (s.state) {
      ab.ContactsState.unknown => ContactsState.unknown,
      ab.ContactsState.looking => ContactsState.looking,
      ab.ContactsState.notFound => ContactsState.notFound,
      ab.ContactsState.off => ContactsState.off,
      ab.ContactsState.on_ => ContactsState.on,
      ab.ContactsState.syncing => ContactsState.syncing,
      ab.ContactsState.failed => ContactsState.failed,
      ab.ContactsState.unavailable => ContactsState.unavailable,
      ab.ContactsState.needsConsent => ContactsState.needsConsent,
      ab.ContactsState.consentDeclined => ContactsState.consentDeclined,
      ab.ContactsState.oAuthRequired => ContactsState.oauthRequired,
    },
    count: s.count,
    syncedAt: s.syncedAt == null ? null : _at(s.syncedAt!.toInt()),
    done: s.done,
    total: s.total,
    server: s.server,
    domain: s.domain,
    via: switch (s.via) {
      ab.ContactsVia.account => ContactsVia.account,
      ab.ContactsVia.address => ContactsVia.address,
      ab.ContactsVia.otherSignIn => ContactsVia.otherSignIn,
      ab.ContactsVia.provider => ContactsVia.provider,
    },
    username: s.username,
    problem: switch (s.problem) {
      null => null,
      ab.ContactsProblem.signIn => ContactsProblem.signIn,
      ab.ContactsProblem.untrusted => ContactsProblem.untrusted,
      ab.ContactsProblem.unreachable => ContactsProblem.unreachable,
      ab.ContactsProblem.other => ContactsProblem.other,
    },
    provider: s.provider,
  );

  /// Accounts signed in with a provider's page that has no contacts yet
  /// (Microsoft): the card isn't shown. Google's come from the engine.
  bool _noContacts(int accountId) {
    final provider = accountOAuth(accountId);
    return provider != null && provider != 'google';
  }

  @override
  Future<ContactsStatus> contactsStatus(int accountId) async {
    // Microsoft comes in a later version.
    if (_noContacts(accountId)) return ContactsStatus.unavailable;
    return _contacts(ab.contactsStatus(accountId: accountId));
  }

  @override
  Future<ContactsStatus> lookForContacts(int accountId) async {
    if (_noContacts(accountId)) return ContactsStatus.unavailable;
    final s = _contacts(await ab.lookForContacts(accountId: accountId));
    _picturesAfterSync(accountId);
    return s;
  }

  @override
  Future<ContactsStatus> setContactsOn(int accountId, bool on) async {
    final s = _contacts(
      await ab.setContactsOn(accountId: accountId, enabled: on),
    );
    if (on) {
      _picturesAfterSync(accountId);
    } else {
      await AndroidPasswords.forgetKey('contacts-$accountId');
      pictures.clear();
    }
    return s;
  }

  @override
  Future<ContactsStatus> syncContacts(int accountId) async {
    final s = _contacts(await ab.syncContacts(accountId: accountId));
    pictures.clear();
    return s;
  }

  @override
  Future<ContactsStatus> allowContacts(int accountId) async {
    try {
      final url = await oauth.beginContactsConsent(accountId: accountId);
      await _openSignInPage(url);
      try {
        await oauth.signInAgainOauth(accountId: accountId);
      } finally {
        // The new sign-in lands in the Keystore before anything else
        // runs, also when reading the contacts fails or takes long.
        await _keepNewSecrets();
      }
      final s = await ab.syncContacts(accountId: accountId);
      pictures.clear();
      _picturesAfterSync(accountId);
      return _contacts(s);
    } on engine.EngineError catch (e) {
      throw _signInError(e);
    }
  }

  @override
  Future<ContactsStatus> connectContacts(
    int accountId,
    String url, {
    ContactsSignIn? other,
  }) async {
    try {
      final s = await ab.connectContacts(
        accountId: accountId,
        url: url,
        other: other == null
            ? null
            : ab.ContactsSignIn(
                username: other.username,
                password: other.password,
              ),
      );
      if (other != null) {
        await AndroidPasswords.saveKey('contacts-$accountId', other.password);
      } else {
        await AndroidPasswords.forgetKey('contacts-$accountId');
      }
      pictures.clear();
      _picturesAfterSync(accountId);
      return _contacts(s);
    } on engine.EngineError catch (e) {
      throw _signInError(e);
    }
  }

  /// The contacts of a new address are read in the background: their
  /// photos are asked for again once that is done.
  Future<void> _picturesAfterSync(int accountId) async {
    for (var i = 0; i < 600; i++) {
      await Future<void>.delayed(const Duration(seconds: 1));
      final ab.ContactsStatus s;
      try {
        s = ab.contactsStatus(accountId: accountId);
      } catch (_) {
        return;
      }
      if (s.state != ab.ContactsState.syncing &&
          s.state != ab.ContactsState.looking) {
        pictures.clear();
        return;
      }
    }
  }
}
